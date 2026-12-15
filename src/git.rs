use crate::model::{short_sha, CheckState, Project, Settings};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub struct GitOut {
    pub ok: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl GitOut {
    pub fn combined(&self) -> String {
        let mut s = String::new();
        s.push_str(self.stdout.trim_end());
        if !self.stderr.trim().is_empty() {
            if !s.is_empty() {
                s.push('\n');
            }
            s.push_str(self.stderr.trim_end());
        }
        s
    }
}

pub fn run_git(cwd: Option<&Path>, args: &[String], timeout: Duration) -> GitOut {
    run_cmd("git", cwd, args, timeout)
}

pub fn run_cmd(prog: &str, cwd: Option<&Path>, args: &[String], timeout: Duration) -> GitOut {
    let mut cmd = Command::new(prog);
    cmd.args(args);
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C.UTF-8");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return GitOut {
                ok: false,
                code: None,
                stdout: String::new(),
                stderr: format!("无法启动 {prog} 命令: {e}（请确认 {prog} 已安装并在 PATH 中）"),
            }
        }
    };
    let pid = child.id();
    // 用通道收输出：万一孙进程还占着管道，也不会把调用线程永久卡住
    let (pipe_tx, pipe_rx) = std::sync::mpsc::channel::<(bool, Vec<u8>)>();
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let tx_out = pipe_tx.clone();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = out_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf);
        }
        let _ = tx_out.send((false, buf));
    });
    let tx_err = pipe_tx.clone();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = err_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf);
        }
        let _ = tx_err.send((true, buf));
    });
    drop(pipe_tx);

    let start = Instant::now();
    let mut status = None;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                status = Some(st);
                break;
            }
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    if let Ok(st) = child.wait() {
                        status = Some(st);
                    }
                    timed_out = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(_) => break,
        }
    }

    // kill 只杀直接子进程，孙进程（git-remote-https 等）可能还占着管道；
    // 超时后连带杀掉整棵进程树，收输出最多等 2 秒就放弃。
    // shortcut: 万一管道仍被占住，那几个读取线程会被丢下（无害的空转），下次进程启动即回收
    if timed_out {
        #[cfg(windows)]
        kill_tree(pid);
    }
    let mut out_buf: Vec<u8> = Vec::new();
    let mut err_buf: Vec<u8> = Vec::new();
    let mut got_out = false;
    let mut got_err = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    for _ in 0..2 {
        let left = deadline.saturating_duration_since(Instant::now());
        match pipe_rx.recv_timeout(left) {
            Ok((false, buf)) => {
                out_buf = buf;
                got_out = true;
            }
            Ok((true, buf)) => {
                err_buf = buf;
                got_err = true;
            }
            Err(_) => break,
        }
    }
    // 没收到完整输出就等于命令结果不可信，别让调用方拿空 stdout 当「什么都没变」
    let complete = got_out && got_err;
    let so = String::from_utf8_lossy(&out_buf).to_string();
    let se = String::from_utf8_lossy(&err_buf).to_string();
    let code = status.and_then(|s| s.code());
    let mut stderr = se;
    if timed_out {
        stderr.push_str(&format!("\n命令超时（>{}s）已终止", timeout.as_secs()));
    } else if !complete {
        stderr.push_str("\n命令输出读取超时，结果不可信");
    }
    GitOut {
        ok: !timed_out && complete && code == Some(0),
        code,
        stdout: so,
        stderr,
    }
}

#[cfg(windows)]
fn kill_tree(pid: u32) {
    use std::os::windows::process::CommandExt;
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .creation_flags(0x0800_0000)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn base_args(s: &Settings) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    if s.bypass_proxy {
        v.push("-c".into());
        v.push("http.proxy=".into());
        v.push("-c".into());
        v.push("https.proxy=".into());
    }
    v.push("-c".into());
    v.push("core.quotepath=false".into());
    v
}

pub fn effective_url(url: &str, s: &Settings) -> String {
    let u = url.trim();
    if u.is_empty() {
        return u.to_string();
    }
    let prefix = s.mirror_prefix.trim();
    if prefix.is_empty() {
        return u.to_string();
    }
    if u.starts_with("https://") || u.starts_with("http://") {
        let p = if prefix.ends_with('/') {
            prefix.to_string()
        } else {
            format!("{prefix}/")
        };
        format!("{p}{u}")
    } else {
        u.to_string()
    }
}

pub fn git_args(s: &Settings, rest: &[&str]) -> Vec<String> {
    let mut v = base_args(s);
    for r in rest {
        v.push((*r).to_string());
    }
    v
}

fn timeout_of(s: &Settings) -> Duration {
    Duration::from_secs(s.git_timeout_secs.clamp(10, 3600))
}

fn split_args(s: &str) -> Vec<String> {
    s.split_whitespace().map(|x| x.to_string()).collect()
}

pub struct CheckResult {
    pub state: CheckState,
    pub behind: i64,
    pub ahead: i64,
    pub local_head: String,
    pub remote_head: String,
    pub branch: String,
    pub url: String,
    pub note: String,
    pub remote_time: String,
    pub log_lines: Vec<String>,
    /// 未提交改动的文件数（只在落后 / 领先时才去查，避免每个仓库都跑一遍 status）
    pub dirty: usize,
}

/// 读取最近提交；range 形如 "HEAD..origin/main"，为空则取当前分支最新几条
pub fn recent_commits(path: &Path, range: Option<&str>, limit: usize, s: &Settings) -> Vec<String> {
    let n = format!("-{limit}");
    let mut args: Vec<&str> = vec!["log", "--oneline", "--no-decorate", "-n", &n];
    if let Some(r) = range {
        args.push(r);
    }
    let out = run_git(Some(path), &git_args(s, &args), timeout_of(s));
    if !out.ok {
        return vec![format!("读取提交记录失败: {}", first_line(&out.combined()))];
    }
    out.stdout
        .lines()
        .map(|l| l.trim_end().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

pub fn commit_time(path: &Path, rev: &str, s: &Settings) -> String {
    let out = run_git(
        Some(path),
        &git_args(
            s,
            &[
                "log",
                "-1",
                "--format=%cd",
                "--date=format:%Y-%m-%d %H:%M",
                rev,
            ],
        ),
        timeout_of(s),
    );
    if out.ok {
        out.stdout.trim().to_string()
    } else {
        String::new()
    }
}

pub fn current_branch(path: &Path, s: &Settings) -> Option<String> {
    let out = run_git(
        Some(path),
        &git_args(s, &["rev-parse", "--abbrev-ref", "HEAD"]),
        timeout_of(s),
    );
    if !out.ok {
        return None;
    }
    let b = out.stdout.trim().to_string();
    if b.is_empty() || b == "HEAD" {
        None
    } else {
        Some(b)
    }
}

fn remote_name(path: &Path, s: &Settings) -> String {
    let out = run_git(Some(path), &git_args(s, &["remote"]), timeout_of(s));
    if out.ok {
        for line in out.stdout.lines() {
            if line.trim() == "origin" {
                return "origin".to_string();
            }
        }
        if let Some(first) = out.stdout.lines().next() {
            if !first.trim().is_empty() {
                return first.trim().to_string();
            }
        }
    }
    "origin".to_string()
}

fn normalize_remote_url(u: &str) -> String {
    let mut v = u.trim().trim_end_matches('/').to_lowercase();
    if let Some(stripped) = v.strip_suffix(".git") {
        v = stripped.to_string();
    }
    v
}

/// 一次 `git remote -v` 同时拿到 remote 名和 fetch 地址，避免为了校验再起一个进程。
fn remote_name_and_url(path: &Path, s: &Settings) -> (String, String) {
    let out = run_git(Some(path), &git_args(s, &["remote", "-v"]), timeout_of(s));
    if !out.ok {
        return ("origin".to_string(), String::new());
    }
    let mut first = (String::new(), String::new());
    let mut origin = (String::new(), String::new());
    for line in out.stdout.lines() {
        let mut it = line.split_whitespace();
        let (Some(name), Some(url)) = (it.next(), it.next()) else {
            continue;
        };
        if first.0.is_empty() {
            first = (name.to_string(), url.to_string());
        }
        if name == "origin" && origin.0.is_empty() {
            origin = (name.to_string(), url.to_string());
        }
    }
    if !origin.0.is_empty() {
        origin
    } else if !first.0.is_empty() {
        first
    } else {
        ("origin".to_string(), String::new())
    }
}

/// fetch 只抓当前监控分支，不拉全部分支和 tag；否则像 rustdesk 这种 40 个远程
/// refs 的仓库每次检查都要更新所有分支，容易吃满超时。
fn fetch_args_for(s: &Settings, remote: &str, branch: &str) -> Vec<String> {
    let mut v = base_args(s);
    v.push("fetch".into());
    v.push("--no-tags".into());
    for a in split_args(&s.fetch_extra_args) {
        v.push(a);
    }
    v.push(remote.to_string());
    v.push(format!(
        "+refs/heads/{branch}:refs/remotes/{remote}/{branch}"
    ));
    v
}

pub fn check_local(project: &Project, s: &Settings) -> CheckResult {
    let path = std::path::PathBuf::from(&project.path);
    let mut res = CheckResult {
        state: CheckState::Error,
        behind: 0,
        ahead: 0,
        local_head: project.local_head.clone(),
        remote_head: project.remote_head.clone(),
        branch: project.branch.clone(),
        url: project.url.clone(),
        note: String::new(),
        remote_time: String::new(),
        log_lines: Vec::new(),
        dirty: 0,
    };
    if !path.join(".git").exists() {
        res.state = CheckState::Error;
        res.note = "本地目录不是 git 仓库".into();
        return res;
    }

    let (remote, actual_url) = remote_name_and_url(&path, s);
    if res.url.is_empty() {
        res.url = actual_url;
    }
    if res.branch.is_empty() {
        res.branch = current_branch(&path, s).unwrap_or_default();
    }
    if res.branch.is_empty() {
        res.state = CheckState::Error;
        res.note = "无法确定当前分支（可能处于 detached HEAD）".into();
        return res;
    }

    // fetch：只更新当前监控分支，避免拉取全部远程分支/tag
    let fetch_args = fetch_args_for(s, &remote, &res.branch);
    let fetch = run_git(Some(&path), &fetch_args, timeout_of(s));
    if !fetch.ok {
        res.state = CheckState::Error;
        res.note = format!("fetch 失败: {}", first_line(&fetch.combined()));
        res.log_lines.push(fetch.combined());
        return res;
    }
    if !fetch.combined().trim().is_empty() {
        res.log_lines
            .push(format!("fetch: {}", first_line(&fetch.combined())));
    }

    let upstream = format!("{remote}/{}", res.branch);
    // 正常路径一次 rev-parse 拿本地 HEAD 和远程跟踪 ref；失败才回退旧的两条命令，
    // 保证异常仓库（缺 ref、detached 等）的提示与行为不变。
    let pair = run_git(
        Some(&path),
        &git_args(
            s,
            &[
                "rev-parse",
                "HEAD",
                &format!("refs/remotes/{upstream}"),
            ],
        ),
        timeout_of(s),
    );
    let pair_ok = if pair.ok {
        let mut it = pair
            .stdout
            .lines()
            .map(str::trim)
            .filter(|x| !x.is_empty());
        match (it.next(), it.next()) {
            (Some(h), Some(u)) => Some((h.to_string(), u.to_string())),
            _ => None,
        }
    } else {
        None
    };
    if let Some((h, u)) = pair_ok {
        res.local_head = h;
        res.remote_head = u;
    } else {
        let head = run_git(
            Some(&path),
            &git_args(s, &["rev-parse", "HEAD"]),
            timeout_of(s),
        );
        if head.ok {
            res.local_head = head.stdout.trim().to_string();
        }
        let up_head = run_git(
            Some(&path),
            &git_args(s, &["rev-parse", &format!("refs/remotes/{upstream}")]),
            timeout_of(s),
        );
        if up_head.ok {
            res.remote_head = up_head.stdout.trim().to_string();
        } else {
            res.state = CheckState::Error;
            res.note = format!("远程跟踪分支 {upstream} 不存在");
            return res;
        }
    }

    // 远程 head 没变就直接复用上次的提交时间，不必每次都跑 git log
    res.remote_time = if project.remote_head.trim() == res.remote_head
        && !project.remote_time.is_empty()
    {
        project.remote_time.clone()
    } else {
        commit_time(&path, &format!("refs/remotes/{upstream}"), s)
    };

    // 本地 HEAD == 远程跟踪 head：一定是最新，不需要再跑 rev-list 和 status
    if res.local_head == res.remote_head {
        res.behind = 0;
        res.ahead = 0;
        res.state = CheckState::UpToDate;
        res.note = "已是最新".into();
        res.dirty = 0;
        return res;
    }

    // 一条 rev-list --left-right --count 同时算 behind/ahead
    let (b, a) = match run_git(
        Some(&path),
        &git_args(
            s,
            &[
                "rev-list",
                "--left-right",
                "--count",
                &format!("{upstream}...HEAD"),
            ],
        ),
        timeout_of(s),
    ) {
        out if out.ok => {
            let mut it = out.stdout.split_whitespace();
            match (it.next(), it.next()) {
                (Some(l), Some(r)) => match (l.parse::<i64>(), r.parse::<i64>()) {
                    (Ok(b), Ok(a)) => (b, a),
                    _ => (-1, -1),
                },
                _ => (-1, -1),
            }
        }
        _ => (-1, -1),
    };
    let (b, a) = if b >= 0 && a >= 0 {
        (b, a)
    } else {
        // 极罕见：成对命令异常，回退原来的两次独立统计，保持错误信息一致
        let behind = run_git(
            Some(&path),
            &git_args(s, &["rev-list", "--count", &format!("HEAD..{upstream}")]),
            timeout_of(s),
        );
        let ahead = run_git(
            Some(&path),
            &git_args(s, &["rev-list", "--count", &format!("{upstream}..HEAD")]),
            timeout_of(s),
        );
        if !behind.ok || !ahead.ok {
            res.state = CheckState::Error;
            let why = if behind.ok {
                ahead.combined()
            } else {
                behind.combined()
            };
            res.note = format!("统计提交数失败: {}", first_line(&why));
            return res;
        }
        (
            behind.stdout.trim().parse().unwrap_or(0),
            ahead.stdout.trim().parse().unwrap_or(0),
        )
    };
    res.behind = b;
    res.ahead = a;
    res.state = match (b > 0, a > 0) {
        (false, false) => CheckState::UpToDate,
        (true, false) => CheckState::Behind,
        (false, true) => CheckState::Ahead,
        (true, true) => CheckState::Diverged,
    };
    if b > 0 || a > 0 {
        res.dirty = dirty_files(&path, s).len();
    }
    res.note = match res.state {
        CheckState::Behind => format!("落后 {b} 个提交"),
        CheckState::Diverged => format!("落后 {b} / 领先 {a} 个提交"),
        CheckState::Ahead => format!("领先 {a} 个提交"),
        _ => "已是最新".into(),
    };
    res
}

/// 轻量本地核对：远程探测已经给出最新 SHA，且本地缓存也完全一致时，
/// 直接复用 UpToDate 状态，不 fetch、不 status。任何不一致都返回 None，
/// 由调用方走完整 `check_local`（会 fetch 并把所有字段刷新到最新）。
pub fn check_local_unchanged(
    project: &Project,
    s: &Settings,
    probed_head: &str,
) -> Option<CheckResult> {
    if !matches!(
        project.state,
        CheckState::UpToDate | CheckState::Behind | CheckState::Diverged | CheckState::Ahead
    ) || project.local_head.trim().is_empty()
        || project.remote_head.trim().is_empty()
        || project.remote_head.trim() != probed_head
        || project.remote_time.is_empty()
        || project.branch.trim().is_empty()
    {
        return None;
    }
    let path = std::path::PathBuf::from(&project.path);
    if !path.join(".git").exists() {
        return None;
    }
    let (remote, actual_url) = remote_name_and_url(&path, s);
    if normalize_remote_url(&actual_url) != normalize_remote_url(&project.url) {
        return None;
    }
    let upstream = format!("{remote}/{}", project.branch);
    let out = run_git(
        Some(&path),
        &git_args(
            s,
            &[
                "rev-parse",
                "HEAD",
                &format!("refs/remotes/{upstream}"),
            ],
        ),
        timeout_of(s),
    );
    if !out.ok {
        return None;
    }
    let mut it = out
        .stdout
        .lines()
        .map(str::trim)
        .filter(|x| !x.is_empty());
    let (local, upstream_head) = (it.next()?, it.next()?);
    if local != project.local_head.trim() || upstream_head != probed_head {
        return None;
    }
    let dirty = if project.state == CheckState::UpToDate {
        0
    } else {
        dirty_files(&path, s).len()
    };
    let note = match project.state {
        CheckState::Behind => format!("落后 {} 个提交", project.behind),
        CheckState::Diverged => format!(
            "落后 {} / 领先 {} 个提交",
            project.behind, project.ahead
        ),
        CheckState::Ahead => format!("领先 {} 个提交", project.ahead),
        _ => "已是最新".to_string(),
    };
    Some(CheckResult {
        state: project.state,
        behind: project.behind,
        ahead: project.ahead,
        local_head: local.to_string(),
        remote_head: probed_head.to_string(),
        branch: project.branch.clone(),
        url: project.url.clone(),
        note,
        remote_time: project.remote_time.clone(),
        log_lines: Vec::new(),
        dirty,
    })
}

pub fn check_remote(project: &Project, s: &Settings) -> CheckResult {
    let mut res = CheckResult {
        state: CheckState::Error,
        behind: 0,
        ahead: 0,
        local_head: project.local_head.clone(),
        remote_head: project.remote_head.clone(),
        branch: project.branch.clone(),
        url: project.url.clone(),
        note: String::new(),
        remote_time: String::new(),
        log_lines: Vec::new(),
        dirty: 0,
    };
    if res.url.trim().is_empty() {
        res.note = "缺少仓库地址".into();
        return res;
    }
    let url = effective_url(&res.url, s);
    let q: Vec<String> = git_args(s, &["ls-remote", "--symref", &url, "HEAD"]);

    if res.branch.is_empty() {
        let out = run_git(None, &q, timeout_of(s));
        if !out.ok {
            res.note = format!("ls-remote 失败: {}", first_line(&out.combined()));
            res.log_lines.push(out.combined());
            return res;
        }
        for line in out.stdout.lines() {
            let l = line.trim();
            if let Some(rest) = l.strip_prefix("ref: ") {
                if let Some(b) = rest.split_whitespace().next() {
                    if let Some(name) = b.strip_prefix("refs/heads/") {
                        res.branch = name.to_string();
                    }
                }
            } else if l.ends_with("\tHEAD") {
                res.remote_head = l.split_whitespace().next().unwrap_or("").to_string();
            }
        }
        if res.branch.is_empty() || res.remote_head.is_empty() {
            res.note = "无法解析远程默认分支".into();
            return res;
        }
    } else {
        let spec = format!("refs/heads/{}", res.branch);
        let out = run_git(
            None,
            &git_args(s, &["ls-remote", &url, &spec]),
            timeout_of(s),
        );
        if !out.ok || out.stdout.trim().is_empty() {
            res.note = format!("找不到分支 {}: {}", res.branch, first_line(&out.combined()));
            return res;
        }
        res.remote_head = out
            .stdout
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string();
    }

    apply_remote_head(project, &mut res);
    res
}

fn apply_remote_head(project: &Project, res: &mut CheckResult) {
    let prev = project.remote_head.trim().to_string();
    if prev.is_empty() {
        res.state = CheckState::UpToDate;
        res.note = format!("已记录基线 {}", short_sha(&res.remote_head));
    } else if prev == res.remote_head {
        res.state = CheckState::UpToDate;
        res.note = "已是最新".into();
    } else {
        res.state = CheckState::Behind;
        res.behind = 1;
        res.note = format!(
            "远程有新提交 {} -> {}",
            short_sha(&prev),
            short_sha(&res.remote_head)
        );
    }
}

/// 探测阶段已经拿到远程分支 SHA 时，直接生成与原 `git ls-remote`
/// 完全相同的检查结果（只适用于没有本地工作副本的 URL 项目）。
pub fn check_remote_with_head(project: &Project, remote_head: &str) -> CheckResult {
    let mut res = CheckResult {
        state: CheckState::Error,
        behind: 0,
        ahead: 0,
        local_head: project.local_head.clone(),
        remote_head: remote_head.to_string(),
        branch: project.branch.clone(),
        url: project.url.clone(),
        note: String::new(),
        remote_time: String::new(),
        log_lines: Vec::new(),
        dirty: 0,
    };
    apply_remote_head(project, &mut res);
    res
}

/// 工作区里未提交的改动（porcelain 第一列/第二列都算）
pub fn dirty_files(path: &Path, s: &Settings) -> Vec<String> {
    let out = run_git(
        Some(path),
        &git_args(s, &["status", "--porcelain"]),
        timeout_of(s),
    );
    if !out.ok {
        return Vec::new();
    }
    out.stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let t = l.trim_end();
            if t.len() > 3 {
                t[3..].to_string()
            } else {
                t.to_string()
            }
        })
        .take(20)
        .collect()
}

pub fn stash_push(path: &Path, s: &Settings) -> GitOut {
    run_git(
        Some(path),
        &git_args(
            s,
            &[
                "stash",
                "push",
                "--include-untracked",
                "-m",
                "gitwatch: 更新前自动暂存",
            ],
        ),
        timeout_of(s),
    )
}

pub fn stash_pop(path: &Path, s: &Settings) -> GitOut {
    run_git(Some(path), &git_args(s, &["stash", "pop"]), timeout_of(s))
}

pub fn pull_project(project: &Project, s: &Settings) -> GitOut {
    let path = std::path::PathBuf::from(&project.path);
    let mut branch = project.branch.clone();
    if branch.is_empty() {
        branch = current_branch(&path, s).unwrap_or_default();
    }
    let remote = remote_name(&path, s);
    let mode = match s.pull_mode {
        crate::model::PullMode::FastForward => "--ff-only",
        crate::model::PullMode::Rebase => "--rebase",
        crate::model::PullMode::Merge => "--no-rebase",
    };
    let mut args: Vec<String> = Vec::new();
    args.push("pull".into());
    args.push(mode.into());
    args.push(remote.clone());
    if !branch.is_empty() {
        args.push(branch.clone());
    }
    let rest: Vec<&str> = args.iter().map(|x| x.as_str()).collect();
    run_git(Some(&path), &git_args(s, &rest), timeout_of(s))
}

pub struct UpdateAttempt {
    pub pull: GitOut,
    pub stash_pop: Option<GitOut>,
    pub dirty: Vec<String>,
    /// Some((是否算错误, 说明)) = 根本没跑 pull
    pub skipped: Option<(bool, String)>,
}

/// 更新一个 Git 工作副本：脏文件按设置先 stash，pull 完再 pop。
pub fn pull_with_stash(p: &Project, s: &Settings) -> UpdateAttempt {
    let path = std::path::PathBuf::from(&p.path);
    let dirty = dirty_files(&path, s);
    let list = dirty.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
    let skipped = |is_error: bool, why: String| UpdateAttempt {
        pull: GitOut {
            ok: false,
            code: None,
            stdout: String::new(),
            stderr: why.clone(),
        },
        stash_pop: None,
        dirty: dirty.clone(),
        skipped: Some((is_error, why)),
    };
    if dirty.is_empty() {
        return UpdateAttempt {
            pull: pull_project(p, s),
            stash_pop: None,
            dirty,
            skipped: None,
        };
    }
    if !s.auto_stash {
        return skipped(
            false,
            format!("本地有未提交改动，已跳过更新（{list}）。可在设置里开启「更新前自动 stash」"),
        );
    }
    let st = stash_push(&path, s);
    if !st.ok {
        return skipped(
            true,
            format!("自动 stash 失败: {}", first_line(&st.combined())),
        );
    }
    let pull = pull_project(p, s);
    let pop = stash_pop(&path, s);
    UpdateAttempt {
        pull,
        stash_pop: Some(pop),
        dirty,
        skipped: None,
    }
}

pub fn clone_project(url: &str, dest: &Path, s: &Settings) -> GitOut {
    let real = effective_url(url, s);
    let dest_s = dest.to_string_lossy().to_string();
    run_git(
        None,
        &git_args(s, &["clone", "--progress", &real, &dest_s]),
        Duration::from_secs(s.git_timeout_secs.clamp(30, 3600).max(300)),
    )
}

pub fn first_line(s: &str) -> String {
    let mut out = String::new();
    for l in s.lines() {
        let t = l.trim();
        if t.is_empty() {
            continue;
        }
        if t.contains("Cloning into")
            || t.contains("Receiving objects")
            || t.contains("Resolving deltas")
        {
            continue;
        }
        out = t.to_string();
        break;
    }
    if out.len() > 220 {
        out.truncate(220);
    }
    out
}

pub fn git_version() -> String {
    let out = run_git(None, &["--version".to_string()], Duration::from_secs(15));
    out.stdout.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_prefix_only_touches_http_urls() {
        let s = Settings {
            mirror_prefix: "https://gh-proxy.com".into(),
            ..Default::default()
        };
        assert_eq!(
            effective_url("https://github.com/o/r.git", &s),
            "https://gh-proxy.com/https://github.com/o/r.git"
        );
        assert_eq!(
            effective_url("git@github.com:o/r.git", &s),
            "git@github.com:o/r.git"
        );
        let plain = Settings::default();
        assert_eq!(
            effective_url("https://github.com/o/r.git", &plain),
            "https://github.com/o/r.git"
        );
    }

    #[test]
    fn branch_fetch_is_scoped_and_keeps_extra_args() {
        let s = Settings {
            fetch_extra_args: "--prune".into(),
            ..Default::default()
        };
        let a = fetch_args_for(&s, "origin", "main");
        assert!(a.iter().any(|x| x == "--no-tags"));
        assert!(a.iter().any(|x| x == "--prune"));
        assert!(a.iter().any(|x| x == "origin"));
        assert!(a
            .iter()
            .any(|x| x == "+refs/heads/main:refs/remotes/origin/main"));
        assert!(!a.iter().any(|x| x == "+refs/heads/*:refs/remotes/origin/*"));
    }

    #[test]
    fn remote_url_normalization_ignores_git_suffix_and_case() {
        assert_eq!(
            normalize_remote_url("https://GitHub.com/Owner/Repo.git/"),
            "https://github.com/owner/repo"
        );
        assert_eq!(
            normalize_remote_url(" https://github.com/owner/repo "),
            "https://github.com/owner/repo"
        );
    }
}
