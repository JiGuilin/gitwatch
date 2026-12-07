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
                stderr: format!("无法启动 git 命令: {e}（请确认 git 已安装并在 PATH 中）"),
            }
        }
    };
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let h_out = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = out_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let h_err = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = err_pipe.as_mut() {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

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

    let so = String::from_utf8_lossy(&h_out.join().unwrap_or_default()).to_string();
    let se = String::from_utf8_lossy(&h_err.join().unwrap_or_default()).to_string();
    let code = status.and_then(|s| s.code());
    let mut stderr = se;
    if timed_out {
        stderr.push_str(&format!("\n命令超时（>{}s）已终止", timeout.as_secs()));
    }
    GitOut {
        ok: !timed_out && code == Some(0),
        code,
        stdout: so,
        stderr,
    }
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

pub fn origin_url(path: &Path, s: &Settings) -> String {
    let out = run_git(
        Some(path),
        &git_args(s, &["remote", "get-url", "origin"]),
        timeout_of(s),
    );
    if out.ok {
        out.stdout.trim().to_string()
    } else {
        String::new()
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
    };
    if !path.join(".git").exists() {
        res.state = CheckState::Error;
        res.note = "本地目录不是 git 仓库".into();
        return res;
    }

    let remote = remote_name(&path, s);
    if res.url.is_empty() {
        res.url = origin_url(&path, s);
    }
    if res.branch.is_empty() {
        res.branch = current_branch(&path, s).unwrap_or_default();
    }
    if res.branch.is_empty() {
        res.state = CheckState::Error;
        res.note = "无法确定当前分支（可能处于 detached HEAD）".into();
        return res;
    }

    // fetch
    let mut fetch_args: Vec<&str> = vec!["fetch"];
    for a in split_args(&s.fetch_extra_args) {
        let leak: &str = Box::leak(a.into_boxed_str());
        fetch_args.push(leak);
    }
    fetch_args.push(remote.as_str());
    let fetch = run_git(Some(&path), &git_args(s, &fetch_args), timeout_of(s));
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

    res.remote_time = commit_time(&path, &format!("refs/remotes/{upstream}"), s);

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
    let b: i64 = behind.stdout.trim().parse().unwrap_or(0);
    let a: i64 = ahead.stdout.trim().parse().unwrap_or(0);
    res.behind = b;
    res.ahead = a;
    res.state = match (b > 0, a > 0) {
        (false, false) => CheckState::UpToDate,
        (true, false) => CheckState::Behind,
        (false, true) => CheckState::Ahead,
        (true, true) => CheckState::Diverged,
    };
    res.note = match res.state {
        CheckState::Behind => format!("落后 {b} 个提交"),
        CheckState::Diverged => format!("落后 {b} / 领先 {a} 个提交"),
        CheckState::Ahead => format!("领先 {a} 个提交"),
        _ => "已是最新".into(),
    };
    res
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
