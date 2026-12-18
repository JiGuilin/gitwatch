use crate::git::{self, CheckResult};
use crate::model::*;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub type Store = Arc<Mutex<Shared>>;
pub type Saver = Arc<dyn Fn() + Send + Sync>;

pub enum Cmd {
    CheckAll,
    CheckOne(u64),
    CheckMany(Vec<u64>),
    Update(u64),
    UpdateMany(Vec<u64>),
    CloneRemote(u64),
    DeleteLocal(u64),
    DeleteMany(Vec<u64>),
    LoadStars(u64),
    RefreshStars(u64),
    LoadStarsAll,
    ResetToRemote(u64),
    LoadReleases,
    LoadProjectReleases(u64),
    LoadLog(u64),
    RefreshLog(u64),
    Translate(String),
    Reschedule,
    Shutdown,
}

fn err_result(p: &Project, note: &str) -> CheckResult {
    CheckResult {
        state: CheckState::Error,
        behind: 0,
        ahead: 0,
        local_head: p.local_head.clone(),
        remote_head: p.remote_head.clone(),
        branch: p.branch.clone(),
        url: p.url.clone(),
        note: note.to_string(),
        remote_time: String::new(),
        log_lines: Vec::new(),
        dirty: 0,
    }
}

fn sanitize(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    // 名字直接当目录名用：空名或全是点（"." ".."）会跳出 repos_dir
    if s.is_empty() || s.chars().all(|c| c == '.') {
        s = "repo".into();
    }
    s
}

fn can_clone_into(path: &Path) -> bool {
    if !path.exists() {
        return true;
    }
    path.is_dir()
        && std::fs::read_dir(path)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false)
}

fn free_clone_dest(base: &Path, name: &str) -> PathBuf {
    let first = base.join(name);
    if !first.exists() {
        return first;
    }
    for i in 2..=999 {
        let cand = base.join(format!("{name}-{i}"));
        if !cand.exists() {
            return cand;
        }
    }
    base.join(format!("{name}-{}", std::process::id()))
}

/// 选择克隆目标目录：旧路径不存在或为空目录就沿用；旧路径已存在且不是空目录时，
/// 不覆盖里面的文件，改克隆到默认 repos_dir（重名自动加 -2、-3…）。
fn pick_clone_dest(base: &Path, p: &Project) -> (PathBuf, bool) {
    let old = p.path.trim();
    if !old.is_empty() {
        let path = Path::new(old);
        if can_clone_into(path) {
            return (path.to_path_buf(), false);
        }
    }
    (free_clone_dest(base, &sanitize(&p.name)), true)
}

fn set_activity(store: &Store, id: u64, label: &str) {
    let mut s = store.lock().unwrap();
    if let Some(p) = s.projects.iter_mut().find(|x| x.id == id) {
        p.activity = label.to_string();
    }
}

fn apply_result(store: &Store, pid: u64, res: &CheckResult) {
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let mut s = store.lock().unwrap();
    let (name, level, msg) = {
        let p = s.projects.iter().find(|x| x.id == pid);
        let name = p.map(|x| x.name.clone()).unwrap_or_default();
        let level = match res.state {
            CheckState::Error => LogLevel::Error,
            CheckState::Behind | CheckState::Diverged => LogLevel::Warn,
            _ => LogLevel::Ok,
        };
        (name, level, res.note.clone())
    };
    if let Some(p) = s.projects.iter_mut().find(|x| x.id == pid) {
        p.state = res.state;
        p.behind = res.behind;
        p.ahead = res.ahead;
        p.local_head = res.local_head.clone();
        p.remote_head = res.remote_head.clone();
        if p.branch.is_empty() {
            p.branch = res.branch.clone();
        }
        if p.url.is_empty() {
            p.url = res.url.clone();
        }
        p.last_check = now;
        p.activity.clear();
        p.dirty = res.dirty;
        // 检查失败时 remote_time 是空的，别把上次的时间清掉（按更新时间排序会乱）
        if !res.remote_time.is_empty() {
            p.remote_time = res.remote_time.clone();
        }
        p.refresh_local();
        p.last_error = if res.state == CheckState::Error {
            res.note.clone()
        } else {
            String::new()
        };
    }
    s.log(level, &name, msg);
    for line in res.log_lines.iter() {
        s.log(LogLevel::Info, &name, line.clone());
    }
}

fn check_one(settings: &Settings, p: &Project) -> CheckResult {
    match p.kind {
        RepoKind::Svn => {
            if p.has_local() {
                crate::svn::check_local(p, settings)
            } else if !p.url.trim().is_empty() {
                crate::svn::check_remote(p, settings)
            } else {
                err_result(p, "既没有可用的本地目录，也没有远程地址")
            }
        }
        RepoKind::Git => {
            let has_local =
                !p.path.trim().is_empty() && PathBuf::from(&p.path).join(".git").exists();
            if has_local {
                git::check_local(p, settings)
            } else if !p.url.trim().is_empty() {
                git::check_remote(p, settings)
            } else {
                err_result(p, "既没有可用的本地目录，也没有远程地址")
            }
        }
    }
}

/// 探测成功时优先走无网络开销的快速路径；任何需要 fetch/状态刷新或
/// 无法确认的情况返回 None，由调用方回退完整检查。
fn check_with_probe(settings: &Settings, p: &Project, remote_head: &str) -> Option<CheckResult> {
    if p.kind != RepoKind::Git || p.branch.trim().is_empty() {
        return None;
    }
    if p.has_local() {
        git::check_local_unchanged(p, settings, remote_head)
    } else if !p.url.trim().is_empty() {
        Some(git::check_remote_with_head(p, remote_head))
    } else {
        None
    }
}

fn parallel_of(settings: &Settings) -> usize {
    let n = settings.check_parallelism as usize;
    let n = if n == 0 {
        std::thread::available_parallelism()
            .map(|v| v.get())
            .unwrap_or(4)
    } else {
        n
    };
    n.clamp(1, 32)
}

/// 汇总时要用到的项目字段：原来是个 8 元组，全靠位置记忆
struct Target {
    id: u64,
    name: String,
    state: CheckState,
    behind: i64,
    remote_head: String,
    last_error: String,
    notified_head: String,
    notified_error: String,
}

impl Target {
    fn new(p: &Project) -> Self {
        Self {
            id: p.id,
            name: p.name.clone(),
            state: p.state,
            behind: p.behind,
            remote_head: p.remote_head.clone(),
            last_error: p.last_error.clone(),
            notified_head: p.notified_remote_head.clone(),
            notified_error: p.notified_error.clone(),
        }
    }
}

#[derive(Default)]
struct Grouped {
    changed: Vec<(String, i64)>,
    errors: Vec<String>,
    notify: Vec<(String, i64)>,
    marks: Vec<(u64, String, String)>,
}

/// 按状态分组：谁有更新、谁失败、谁要弹通知、哪些提醒标记要写回
fn classify(list: &[Target]) -> Grouped {
    let mut g = Grouped::default();
    for t in list {
        match t.state {
            CheckState::Behind | CheckState::Diverged => {
                let b = t.behind.max(1);
                g.changed.push((t.name.clone(), b));
                if t.notified_head != t.remote_head {
                    g.notify.push((t.name.clone(), b));
                    g.marks.push((t.id, t.remote_head.clone(), String::new()));
                }
            }
            CheckState::Error => {
                g.errors.push(t.name.clone());
                if t.notified_error != t.last_error {
                    g.notify.push((t.name.clone(), 0));
                    g.marks.push((t.id, String::new(), t.last_error.clone()));
                }
            }
            _ => {
                if !t.notified_head.is_empty() || !t.notified_error.is_empty() {
                    g.marks.push((t.id, String::new(), String::new()));
                }
            }
        }
    }
    g
}

/// 多线程分片跑一批活：共享一个取号器，锁中毒也不中断整批
fn parallel_for<T: Sync>(items: &[T], workers: usize, f: impl Fn(&T) + Sync) {
    let next = Mutex::new(0usize);
    std::thread::scope(|scope| {
        for _ in 0..workers.max(1) {
            scope.spawn(|| loop {
                let idx = {
                    let mut i = next.lock().unwrap_or_else(|e| e.into_inner());
                    if *i >= items.len() {
                        None
                    } else {
                        let k = *i;
                        *i += 1;
                        Some(k)
                    }
                };
                let Some(k) = idx else { break };
                f(&items[k]);
            });
        }
    });
}

/// 并发跑一批检查
fn check_batch(
    store: &Store,
    ctx: &egui::Context,
    settings: &Settings,
    targets: &[Project],
    workers: usize,
    probes: Option<&std::collections::HashMap<u64, String>>,
) {
    parallel_for(targets, workers, |p| {
        set_activity(store, p.id, "正在检查…");
        ctx.request_repaint();
        let res = probes
            .and_then(|m| m.get(&p.id))
            .and_then(|head| check_with_probe(settings, p, head))
            .unwrap_or_else(|| check_one(settings, p));
        apply_result(store, p.id, &res);
        set_activity(store, p.id, "");
        {
            let mut s = store.lock().unwrap();
            if let Some((done, total)) = s.check_progress {
                s.check_progress = Some(((done + 1).min(total), total));
            }
        }
        ctx.request_repaint();
    });
}

/// 这一轮里检查失败的项目
fn failed_targets(store: &Store, targets: &[Project]) -> Vec<Project> {
    let s = store.lock().unwrap();
    targets
        .iter()
        .filter(|p| {
            s.projects
                .iter()
                .find(|x| x.id == p.id)
                .map(|x| x.state == CheckState::Error)
                .unwrap_or(false)
        })
        .cloned()
        .collect()
}

/// 配置类/仓库缺失类错误重试也不会成功，不参与本轮网络重试。
fn is_retryable_error(msg: &str) -> bool {
    let m = msg.to_lowercase();
    const PERMANENT: &[&str] = &[
        "does not appear to be a git repository",
        "not a git repository",
        "不是 git 仓库",
        "不是 svn 工作副本",
        "远程跟踪分支",
        "找不到分支",
        "无法确定当前分支",
        "无法确定 svn 地址",
        "没有本地工作副本",
        "没有远程地址",
        "缺少仓库地址",
    ];
    !PERMANENT.iter().any(|p| m.contains(*p))
}

pub fn check_all(store: &Store, ctx: &egui::Context, saver: &Saver) {
    let (settings, projects) = {
        let s = store.lock().unwrap();
        (s.settings.clone(), s.projects.clone())
    };
    let targets: Vec<Project> = projects.into_iter().filter(|p| p.enabled).collect();
    let total = targets.len();
    let workers = parallel_of(&settings).min(total.max(1));
    {
        let mut s = store.lock().unwrap();
        s.log(
            LogLevel::Info,
            "检查",
            format!("开始检查 {total} 个项目（并发 {workers}）"),
        );
    }
    ctx.request_repaint();

    // 第一阶段：对公开 GitHub HTTPS 项目批量做轻量远程 SHA 探测（一个 curl 进程、
    // 复用连接）；探测失败的项自动回退原来的 git 检查，不影响正确性。
    let probe_targets: Vec<(u64, String, String)> = if settings.mirror_prefix.trim().is_empty() {
        targets
            .iter()
            .filter(|p| {
                p.kind == RepoKind::Git && !p.branch.trim().is_empty() && !p.url.trim().is_empty()
            })
            .map(|p| (p.id, p.url.clone(), p.branch.clone()))
            .collect()
    } else {
        Vec::new()
    };
    let probes = if probe_targets.is_empty() {
        std::collections::HashMap::new()
    } else {
        {
            let mut s = store.lock().unwrap();
            s.check_progress = None;
            s.check_stage = "正在探测远程状态…".to_string();
        }
        ctx.request_repaint();
        crate::probe::probe_github(&settings, &probe_targets, workers.clamp(4, 16))
    };
    if !probe_targets.is_empty() {
        let mut s = store.lock().unwrap();
        s.log(
            LogLevel::Info,
            "检查",
            format!(
                "远程快速探测：成功 {} / {} 个",
                probes.len(),
                probe_targets.len()
            ),
        );
    }

    {
        let mut s = store.lock().unwrap();
        s.check_progress = Some((0, total));
        s.check_stage = "正在检查项目…".to_string();
    }
    ctx.request_repaint();
    check_batch(store, ctx, &settings, &targets, workers, Some(&probes));

    // 只有部分项目失败时（多半是网络抖动）各重试一次；整体失败就不重试，省得等双倍超时
    let failed = failed_targets(store, &targets);
    let retry: Vec<Project> = failed
        .iter()
        .filter(|p| is_retryable_error(&p.last_error))
        .cloned()
        .collect();
    if !retry.is_empty() && retry.len() < targets.len() {
        {
            let mut s = store.lock().unwrap();
            s.log(
                LogLevel::Info,
                "检查",
                format!(
                    "{} 个网络类失败项目立即并行重试一次（{} 个永久错误不重试）",
                    retry.len(),
                    failed.len() - retry.len()
                ),
            );
        }
        {
            let mut s = store.lock().unwrap();
            s.check_progress = Some((0, retry.len()));
            s.check_stage = "正在重试失败项目…".to_string();
        }
        ctx.request_repaint();
        let retry_workers = workers.min(retry.len()).max(1);
        check_batch(store, ctx, &settings, &retry, retry_workers, None);
    }

    finish_check(store, ctx, &settings, total);
    saver();
}

/// 汇总：写回提醒标记、记日志、攒 toast（通知去重：HEAD 或错误文本没变就不弹）
fn finish_check(store: &Store, ctx: &egui::Context, settings: &Settings, total: usize) {
    let mut s = store.lock().unwrap();
    s.check_progress = None;
    s.check_stage.clear();
    s.last_check_at = Some(Instant::now());
    let list: Vec<Target> = s
        .projects
        .iter()
        .filter(|p| p.enabled)
        .map(Target::new)
        .collect();
    let Grouped {
        changed,
        errors,
        notify,
        marks,
    } = classify(&list);
    let deduped = notify.len();
    for (id, head, err) in marks {
        if let Some(p) = s.projects.iter_mut().find(|p| p.id == id) {
            if !head.is_empty() || p.notified_remote_head != head {
                p.notified_remote_head = head;
            }
            p.notified_error = err;
        }
    }

    if changed.is_empty() && errors.is_empty() {
        s.log(LogLevel::Ok, "检查", format!("全部 {total} 个项目均无更新"));
    } else {
        s.log(
            LogLevel::Info,
            "检查",
            format!(
                "检查完成：{} 个有更新，{} 个失败，共 {total} 个（其中 {} 个需要提醒）",
                changed.len(),
                errors.len(),
                deduped
            ),
        );
    }

    if settings.toast_enabled && !notify.is_empty() {
        let mut lines: Vec<String> = Vec::new();
        for (name, behind) in notify.iter().take(settings.toast_max_items) {
            if *behind > 1 {
                lines.push(format!("{name} · 落后 {behind} 个提交"));
            } else if *behind == 1 {
                lines.push(format!("{name} · 有新提交"));
            } else {
                lines.push(format!("{name} · 检查失败"));
            }
        }
        if notify.len() > settings.toast_max_items {
            lines.push(format!(
                "… 另外 {} 个",
                notify.len() - settings.toast_max_items
            ));
        }
        let has_error = notify.iter().any(|(_, b)| *b == 0);
        let title = if !changed.is_empty() {
            format!("{} 个项目有更新", changed.len())
        } else {
            format!("{} 个项目检查失败", errors.len())
        };
        s.pending_toast = Some(PendingToast {
            title,
            lines,
            has_error,
        });
    }
    drop(s);
    ctx.request_repaint();
}

pub fn check_single(store: &Store, ctx: &egui::Context, saver: &Saver, id: u64) {
    check_single_inner(store, ctx, saver, id);
}

fn check_single_inner(store: &Store, ctx: &egui::Context, saver: &Saver, id: u64) {
    let (settings, p) = {
        let s = store.lock().unwrap();
        (
            s.settings.clone(),
            s.projects.iter().find(|x| x.id == id).cloned(),
        )
    };
    let Some(p) = p else { return };
    set_activity(store, id, "正在检查…");
    ctx.request_repaint();
    let res = check_one(&settings, &p);
    apply_result(store, id, &res);
    saver();
    ctx.request_repaint();
}

pub fn check_many(store: &Store, ctx: &egui::Context, saver: &Saver, ids: Vec<u64>) {
    for id in ids {
        check_single_inner(store, ctx, saver, id);
    }
}

/// 更新被跳过（本地有未提交改动等）：记日志、必要时挂个提示，然后收尾
fn update_skipped(
    store: &Store,
    ctx: &egui::Context,
    id: u64,
    name: &str,
    is_error: bool,
    why: &str,
) {
    let mut s = store.lock().unwrap();
    let level = if is_error {
        LogLevel::Error
    } else {
        LogLevel::Warn
    };
    s.log(level, name, why.to_string());
    if !is_error {
        if let Some(pp) = s.projects.iter_mut().find(|x| x.id == id) {
            pp.last_error = format!("本地改动未提交：{why}");
        }
    }
    drop(s);
    set_activity(store, id, "");
    ctx.request_repaint();
}

/// pull 的结果落到项目上：成功记时间戳，失败记退出码和首行错误
fn log_pull_outcome(s: &mut Shared, id: u64, name: &str, out: &git::GitOut, text: &str) {
    if out.ok {
        let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
        if let Some(pp) = s.projects.iter_mut().find(|x| x.id == id) {
            pp.last_update = stamp;
        }
        s.log(LogLevel::Ok, name, "更新完成");
    } else {
        s.log(
            LogLevel::Error,
            name,
            format!("更新失败(退出码 {:?}): {}", out.code, git::first_line(text)),
        );
    }
    if !text.trim().is_empty() {
        s.log(LogLevel::Info, name, text.to_string());
    }
}

pub fn update_one(store: &Store, ctx: &egui::Context, saver: &Saver, id: u64) {
    update_one_inner(store, ctx, saver, id);
}

fn update_one_inner(store: &Store, ctx: &egui::Context, saver: &Saver, id: u64) {
    let (settings, p) = {
        let s = store.lock().unwrap();
        (
            s.settings.clone(),
            s.projects.iter().find(|x| x.id == id).cloned(),
        )
    };
    let Some(p) = p else { return };

    let has_local = p.has_local();
    if !has_local {
        let mut s = store.lock().unwrap();
        s.log(
            LogLevel::Warn,
            &p.name,
            "没有本地工作副本，URL 跟踪项目只检查远程，不自动克隆；需要时请用“克隆到本地”",
        );
        return;
    }
    if !p.can_pull() {
        let mut s = store.lock().unwrap();
        s.log(LogLevel::Info, &p.name, "当前没有可拉取的更新，跳过");
        return;
    }

    {
        let mut s = store.lock().unwrap();
        s.log(LogLevel::Info, &p.name, "开始更新（git pull）");
    }
    ctx.request_repaint();

    set_activity(store, id, "正在更新…");
    ctx.request_repaint();
    // 脏文件 → stash → pull → pop 这条路径和命令行 --update 共用
    let attempt = match p.kind {
        RepoKind::Svn => git::UpdateAttempt {
            pull: crate::svn::update(&p, &settings),
            stash_pop: None,
            dirty: Vec::new(),
            skipped: None,
        },
        RepoKind::Git => git::pull_with_stash(&p, &settings),
    };
    if let Some((is_error, why)) = attempt.skipped {
        update_skipped(store, ctx, id, &p.name, is_error, &why);
        return;
    }
    if attempt.stash_pop.is_some() {
        let list = attempt
            .dirty
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let mut s = store.lock().unwrap();
        s.log(LogLevel::Info, &p.name, format!("已暂存本地改动: {list}"));
    }

    let out = attempt.pull;
    let text = out.combined();
    {
        let mut s = store.lock().unwrap();
        log_pull_outcome(&mut s, id, &p.name, &out, &text);
    }
    if let Some(pop) = attempt.stash_pop {
        let mut s = store.lock().unwrap();
        if pop.ok {
            s.log(LogLevel::Ok, &p.name, "已恢复暂存的本地改动");
        } else {
            s.log(
                LogLevel::Error,
                &p.name,
                format!(
                    "暂存内容恢复失败，请手动 git stash pop：{}",
                    git::first_line(&pop.combined())
                ),
            );
        }
    }
    ctx.request_repaint();

    // 更新后立刻复核一次状态
    let res = match p.kind {
        RepoKind::Svn => crate::svn::check_local(&p, &settings),
        RepoKind::Git => git::check_local(&p, &settings),
    };
    apply_result(store, id, &res);
    saver();
    ctx.request_repaint();
}

pub fn update_many(store: &Store, ctx: &egui::Context, saver: &Saver, ids: Vec<u64>) {
    for id in ids {
        update_one_inner(store, ctx, saver, id);
    }
}

pub fn clone_one(store: &Store, ctx: &egui::Context, saver: &Saver, id: u64) {
    let (settings, p) = {
        let s = store.lock().unwrap();
        (
            s.settings.clone(),
            s.projects.iter().find(|x| x.id == id).cloned(),
        )
    };
    let Some(p) = p else { return };
    if p.url.trim().is_empty() {
        let mut s = store.lock().unwrap();
        s.log(LogLevel::Error, &p.name, "没有远程地址，无法拉取");
        return;
    }
    if p.has_local() {
        let mut s = store.lock().unwrap();
        s.log(LogLevel::Warn, &p.name, "已有本地工作副本，跳过克隆");
        return;
    }
    let base = if settings.repos_dir.trim().is_empty() {
        crate::config::default_repos_dir()
    } else {
        PathBuf::from(&settings.repos_dir)
    };
    let (dest, fallback) = pick_clone_dest(&base, &p);
    if fallback && !p.path.trim().is_empty() {
        let mut s = store.lock().unwrap();
        s.log(
            LogLevel::Warn,
            &p.name,
            format!(
                "本地目录 {} 不是有效仓库或非空，改为克隆到 {}",
                p.path.trim(),
                dest.display()
            ),
        );
    }
    {
        let mut s = store.lock().unwrap();
        s.log(
            LogLevel::Info,
            &p.name,
            format!("开始克隆到 {}", dest.display()),
        );
    }
    ctx.request_repaint();

    set_activity(store, id, "正在克隆…");
    ctx.request_repaint();
    let out = match p.kind {
        RepoKind::Svn => crate::svn::checkout(&p.url, &dest, &settings),
        RepoKind::Git => git::clone_project(&p.url, &dest, &settings),
    };
    {
        let mut s = store.lock().unwrap();
        if out.ok {
            s.log(LogLevel::Ok, &p.name, "克隆完成");
            if let Some(pp) = s.projects.iter_mut().find(|x| x.id == id) {
                pp.path = dest.to_string_lossy().to_string();
            }
        } else {
            s.log(
                LogLevel::Error,
                &p.name,
                format!("克隆失败: {}", git::first_line(&out.combined())),
            );
            let txt = out.combined();
            if !txt.trim().is_empty() {
                s.log(LogLevel::Info, &p.name, txt);
            }
        }
    }
    if out.ok {
        let p2 = {
            let s = store.lock().unwrap();
            s.projects.iter().find(|x| x.id == id).cloned()
        };
        if let Some(p2) = p2 {
            let res = match p2.kind {
                RepoKind::Svn => crate::svn::check_local(&p2, &settings),
                RepoKind::Git => git::check_local(&p2, &settings),
            };
            apply_result(store, id, &res);
        }
    }
    set_activity(store, id, "");
    saver();
    ctx.request_repaint();
}

/// 读取某个项目最近的提交/版本日志（阻塞，放在 worker 线程里跑）
pub fn load_log(store: &Store, ctx: &egui::Context, id: u64) {
    let (settings, p) = {
        let s = store.lock().unwrap();
        (
            s.settings.clone(),
            s.projects.iter().find(|x| x.id == id).cloned(),
        )
    };
    let Some(p) = p else { return };
    let limit = 20usize;
    let lines = match p.kind {
        RepoKind::Svn => {
            // 优先用远程 URL：能看到还没 update 下来的新版本
            let target = if !p.url.trim().is_empty() {
                p.url.clone()
            } else if p.has_local() {
                let u = crate::svn::working_copy_url(&PathBuf::from(&p.path), &settings);
                if u.is_empty() {
                    p.path.clone()
                } else {
                    u
                }
            } else {
                String::new()
            };
            if target.is_empty() {
                vec!["（没有可读取的地址）".to_string()]
            } else {
                crate::svn::recent_log(&target, limit, &settings)
            }
        }
        RepoKind::Git => {
            if !p.has_local() {
                vec!["（仅 URL 跟踪，读不到提交信息；先“克隆到本地”）".to_string()]
            } else {
                let path = PathBuf::from(&p.path);
                let branch = if p.branch.is_empty() {
                    git::current_branch(&path, &settings).unwrap_or_default()
                } else {
                    p.branch.clone()
                };
                let range = if p.behind > 0 && !branch.is_empty() {
                    Some(format!("HEAD..origin/{branch}"))
                } else {
                    None
                };
                git::recent_commits(&path, range.as_deref(), limit, &settings)
            }
        }
    };
    {
        let mut s = store.lock().unwrap();
        if let Some(pp) = s.projects.iter_mut().find(|x| x.id == id) {
            pp.recent_log = lines;
        }
    }
    ctx.request_repaint();
}

/// 把仓库地址拆成 (host, 路径段)；GitHub / Gitee / GitLab 都走这套
fn repo_parts(url: &str) -> Option<(String, Vec<String>)> {
    let u = url.trim();
    if u.is_empty() {
        return None;
    }
    let normalized = if let Some(rest) = u.strip_prefix("git@") {
        rest.replacen(':', "/", 1)
    } else if let Some(rest) = u.strip_prefix("ssh://") {
        match rest.split_once('@') {
            Some((_, host_path)) => host_path.to_string(),
            None => rest.to_string(),
        }
    } else {
        u.trim_start_matches("https://")
            .trim_start_matches("http://")
            .to_string()
    };
    let mut parts = normalized.split('/').filter(|s| !s.is_empty());
    let host = parts.next()?.to_lowercase();
    let segs: Vec<String> = parts
        .map(|s| s.trim_end_matches(".git").to_string())
        .collect();
    if segs.len() < 2 || segs[0].is_empty() || segs[1].is_empty() {
        return None;
    }
    Some((host, segs))
}

/// 查 Star 数的 API 地址（只认 GitHub / Gitee / GitLab）
pub fn star_api_url(url: &str) -> Option<String> {
    let (host, segs) = repo_parts(url)?;
    let (owner, repo) = (&segs[0], &segs[1]);
    match host.as_str() {
        "github.com" | "www.github.com" => {
            Some(format!("https://api.github.com/repos/{owner}/{repo}"))
        }
        "gitee.com" | "www.gitee.com" => {
            Some(format!("https://gitee.com/api/v5/repos/{owner}/{repo}"))
        }
        // GitLab 有子组：owner/sub/repo 整段才算项目路径
        "gitlab.com" | "www.gitlab.com" => Some(format!(
            "https://gitlab.com/api/v4/projects/{}",
            segs.join("%2F")
        )),
        _ => None,
    }
}

/// 发布列表 / 标签列表的接口地址；发布为空时用标签兜底
fn release_urls(url: &str) -> Option<(String, String)> {
    let (host, segs) = repo_parts(url)?;
    let (owner, repo) = (&segs[0], &segs[1]);
    match host.as_str() {
        "github.com" | "www.github.com" => Some((
            format!("https://api.github.com/repos/{owner}/{repo}/releases?per_page=30"),
            format!("https://api.github.com/repos/{owner}/{repo}/tags?per_page=30"),
        )),
        "gitee.com" | "www.gitee.com" => Some((
            format!("https://gitee.com/api/v5/repos/{owner}/{repo}/releases?per_page=30"),
            format!("https://gitee.com/api/v5/repos/{owner}/{repo}/tags?per_page=30"),
        )),
        "gitlab.com" | "www.gitlab.com" => {
            let p = segs.join("%2F");
            Some((
                format!("https://gitlab.com/api/v4/projects/{p}/releases"),
                format!("https://gitlab.com/api/v4/projects/{p}/repository/tags"),
            ))
        }
        _ => None,
    }
}

/// 只有标签没有发布时：拿 tag 名和 zip 包地址
fn parse_tags(v: &serde_json::Value) -> Vec<ReleaseInfo> {
    let Some(arr) = v.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|t| {
            let tag = t.get("name").and_then(|x| x.as_str())?.to_string();
            if tag.is_empty() {
                return None;
            }
            Some(ReleaseInfo {
                tag,
                name: String::new(),
                published: String::new(),
                url: t
                    .get("zipball_url")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string(),
                size: 0,
                prerelease: false,
                page: String::new(),
                assets: Vec::new(),
            })
        })
        .collect()
}

fn tag_release_info(repo_url: &str, tag: &str) -> ReleaseInfo {
    let mut url = String::new();
    let mut page = String::new();
    if let Some((host, segs)) = repo_parts(repo_url) {
        let owner = segs.first().cloned().unwrap_or_default();
        let repo = segs.get(1).cloned().unwrap_or_default();
        match host.as_str() {
            "github.com" | "www.github.com" => {
                url = format!("https://github.com/{owner}/{repo}/archive/refs/tags/{tag}.zip");
                page = format!("https://github.com/{owner}/{repo}/releases");
            }
            "gitee.com" | "www.gitee.com" => {
                url = format!("https://gitee.com/{owner}/{repo}/repository/archive/{tag}.zip");
                page = format!("https://gitee.com/{owner}/{repo}/releases");
            }
            "gitlab.com" | "www.gitlab.com" => {
                let project = segs.join("/");
                url = format!("https://gitlab.com/{project}/-/archive/{tag}/{repo}-{tag}.zip");
                page = format!("https://gitlab.com/{project}/-/releases");
            }
            _ => {}
        }
    }
    ReleaseInfo {
        tag: tag.to_string(),
        name: String::new(),
        published: String::new(),
        url,
        size: 0,
        prerelease: false,
        page,
        assets: Vec::new(),
    }
}

fn parse_tag_lines<'a>(names: impl Iterator<Item = &'a str>, repo_url: &str) -> Vec<ReleaseInfo> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for raw in names {
        let name = raw.trim();
        if name.is_empty() || !seen.insert(name.to_string()) {
            continue;
        }
        out.push(tag_release_info(repo_url, name));
        if out.len() >= 30 {
            break;
        }
    }
    out
}

fn parse_remote_tag_output(stdout: &str, repo_url: &str) -> Vec<ReleaseInfo> {
    let names = stdout.lines().filter_map(|line| {
        let last = line.split_whitespace().last()?;
        let tag = last.strip_prefix("refs/tags/")?;
        (!tag.ends_with("^{}")).then_some(tag)
    });
    parse_tag_lines(names, repo_url)
}

/// GitHub API 限流时的兜底：从本地仓库或 git ls-remote 读标签，不消耗 API 限额
fn git_tag_fallback(p: &Project, settings: &Settings) -> Result<Vec<ReleaseInfo>, String> {
    let mut tags = Vec::new();
    if p.local_ok && !p.path.trim().is_empty() {
        let out = git::run_git(
            Some(Path::new(&p.path)),
            &git::git_args(
                settings,
                &[
                    "for-each-ref",
                    "--sort=-creatordate",
                    "--format=%(refname:short)",
                    "refs/tags",
                ],
            ),
            Duration::from_secs(15),
        );
        if out.ok {
            tags = parse_tag_lines(out.stdout.lines(), &p.url);
        }
    }
    if tags.is_empty() && !p.url.trim().is_empty() {
        let url = git::effective_url(&p.url, settings);
        let out = git::run_git(
            None,
            &git::git_args(settings, &["ls-remote", "--tags", "--refs", url.as_str()]),
            Duration::from_secs(20),
        );
        if !out.ok {
            return Err(brief(&out.combined()));
        }
        tags = parse_remote_tag_output(&out.stdout, &p.url);
    }
    Ok(tags)
}

/// 读某个项目自己的发布列表（GitHub / Gitee / GitLab）
pub fn load_project_releases(store: &Store, ctx: &egui::Context, saver: &Saver, id: u64) {
    let (p, settings) = {
        let s = store.lock().unwrap();
        (
            s.projects.iter().find(|x| x.id == id).cloned(),
            s.settings.clone(),
        )
    };
    let Some(p) = p else { return };
    let Some((rel_api, tag_api)) = release_urls(&p.url) else {
        let mut s = store.lock().unwrap();
        s.log(
            LogLevel::Warn,
            &p.name,
            "只看得了 GitHub / Gitee / GitLab 的版本列表",
        );
        return;
    };
    let mut list = Vec::new();
    let mut err = String::new();
    let mut api_rate_limited = false;
    let mut used_git_tags = false;
    match fetch_json(&rel_api, &settings) {
        Ok(v) => list = parse_releases(&v),
        Err(e) => {
            if is_star_rate_limit_error(&e) {
                api_rate_limited = true;
            }
            err = e;
        }
    }
    if list.is_empty() && !api_rate_limited {
        match fetch_json(&tag_api, &settings) {
            Ok(v) => list = parse_tags(&v),
            Err(e) => {
                if is_star_rate_limit_error(&e) {
                    api_rate_limited = true;
                }
                if err.is_empty() {
                    err = e;
                }
            }
        }
    }
    if list.is_empty() {
        match git_tag_fallback(&p, &settings) {
            Ok(tags) if !tags.is_empty() => {
                list = tags;
                used_git_tags = true;
            }
            Ok(_) => {}
            Err(e) => {
                if err.is_empty() {
                    err = e;
                }
            }
        }
    }
    {
        let mut s = store.lock().unwrap();
        if api_rate_limited {
            mark_star_rate_limited(&mut s);
        }
        if let Some(pp) = s.projects.iter_mut().find(|x| x.id == id) {
            pp.releases = list.clone();
        }
        if list.is_empty() {
            let why = if err.is_empty() {
                "没有发布也没有标签".to_string()
            } else {
                err
            };
            s.release_errors.insert(id, why.clone());
            s.log(LogLevel::Warn, &p.name, format!("版本列表为空：{why}"));
        } else {
            s.release_errors.remove(&id);
            if used_git_tags {
                let why = if err.is_empty() {
                    "版本 API 无数据".to_string()
                } else {
                    err
                };
                s.log(
                    LogLevel::Info,
                    &p.name,
                    format!("已改读 Git 标签：{} 个版本（{why}）", list.len()),
                );
            } else {
                s.log(
                    LogLevel::Info,
                    &p.name,
                    format!("读取到 {} 个版本", list.len()),
                );
            }
        }
    }
    if api_rate_limited {
        saver();
    }
    ctx.request_repaint();
}

const RELEASES_API: &str = "https://api.github.com/repos/JiGuilin/gitwatch/releases?per_page=20";

/// curl 参数：带代理和 GitHub Token（Token 只发往 api.github.com）
fn curl_args(url: &str, s: &Settings) -> Vec<String> {
    let mut v: Vec<String> = vec![
        "-sSL".into(),
        "--max-time".into(),
        "15".into(),
        "-H".into(),
        "User-Agent: gitwatch".into(),
        "-H".into(),
        "Accept: application/vnd.github+json".into(),
    ];
    let proxy = s.curl_proxy.trim();
    if !proxy.is_empty() {
        v.push("--proxy".into());
        v.push(proxy.to_string());
    }
    let token = s.github_token.trim();
    if !token.is_empty() && url.contains("://api.github.com/") {
        v.push("-H".into());
        v.push(format!("Authorization: Bearer {token}"));
    }
    v.push(url.to_string());
    v
}

/// 谷歌翻译的免费接口，不需要 key；国内要能连上或配好 curl 代理
const TRANSLATE_API: &str =
    "https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl=zh-CN&dt=t&q=";

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 官方 Bing 翻译（Azure Translator）：填了 key 走这条，稳且比免费的准
const BING_API: &str =
    "https://api.cognitive.microsofttranslator.com/translate?api-version=3.0&to=zh-Hans";

fn fetch_bing(text: &str, s: &Settings) -> Result<serde_json::Value, String> {
    let body = serde_json::json!([{ "Text": text }]).to_string();
    let mut args: Vec<String> = vec![
        "-sSL".into(),
        "--max-time".into(),
        "20".into(),
        "-H".into(),
        "Content-Type: application/json; charset=UTF-8".into(),
        "-H".into(),
        format!("Ocp-Apim-Subscription-Key: {}", s.translate_key.trim()),
        "--data-binary".into(),
        body,
    ];
    let proxy = s.curl_proxy.trim();
    if !proxy.is_empty() {
        args.push("--proxy".into());
        args.push(proxy.to_string());
    }
    args.push(BING_API.into());
    let out = git::run_cmd("curl", None, &args, Duration::from_secs(30));
    if !out.ok {
        return Err(brief(&out.combined()));
    }
    serde_json::from_str(out.stdout.trim()).map_err(|_| brief(&out.stdout))
}

/// Bing 返回 [{"translations":[{"text":"…","to":"zh-Hans"}]}]
fn parse_bing(v: &serde_json::Value) -> Option<String> {
    let t = v
        .get(0)?
        .get("translations")?
        .get(0)?
        .get("text")?
        .as_str()?
        .trim()
        .to_string();
    (!t.is_empty()).then_some(t)
}

/// gtx 返回的是 [[["译文","原文",…],…],…]，把每段译文拼起来
fn parse_gtx(v: &serde_json::Value) -> Option<String> {
    let segs = v.get(0)?.as_array()?;
    let mut out = String::new();
    for s in segs {
        if let Some(t) = s.get(0).and_then(|x| x.as_str()) {
            out.push_str(t);
        }
    }
    let out = out.trim().to_string();
    (!out.is_empty()).then_some(out)
}

/// 翻译一句提交信息，结果进缓存；失败也缓存一条提示，避免反复请求
fn translate_one(store: &Store, ctx: &egui::Context, text: String) {
    let settings = {
        let s = store.lock().unwrap();
        if s.translations.contains_key(&text) || s.translating.contains(&text) {
            return;
        }
        s.settings.clone()
    };
    {
        let mut s = store.lock().unwrap();
        s.translating.insert(text.clone());
    }
    let result = if settings.translate_key.trim().is_empty() {
        let url = format!("{TRANSLATE_API}{}", url_encode(&text));
        fetch_json(&url, &settings).ok().and_then(|v| parse_gtx(&v))
    } else {
        fetch_bing(&text, &settings)
            .ok()
            .and_then(|v| parse_bing(&v))
    };
    {
        let mut s = store.lock().unwrap();
        s.translating.remove(&text);
        let msg = result.unwrap_or_else(|| "翻译失败（检查翻译密钥与 curl 代理）".to_string());
        s.translations.insert(text, msg);
    }
    ctx.request_repaint();
}

fn fetch_json(url: &str, s: &Settings) -> Result<serde_json::Value, String> {
    let args = curl_args(url, s);
    let out = git::run_cmd("curl", None, &args, Duration::from_secs(25));
    if !out.ok {
        return Err(brief(&out.combined()));
    }
    let v: serde_json::Value =
        serde_json::from_str(out.stdout.trim()).map_err(|_| brief(&out.stdout))?;
    if let Some(msg) = api_error_message(&v) {
        return Err(brief(&msg));
    }
    Ok(v)
}

/// GitHub/Gitee/GitLab 在限流或鉴权失败时 HTTP 仍可能是 200/403 的 JSON 对象，
/// curl 不带 -f 会当成成功，这里把顶层 message/error 识别成错误
fn api_error_message(v: &serde_json::Value) -> Option<String> {
    for key in ["message", "error"] {
        if let Some(msg) = v.get(key).and_then(|x| x.as_str()) {
            if !msg.trim().is_empty() {
                return Some(msg.to_string());
            }
        }
    }
    None
}

/// 附件优先级：只要 .exe，排除 ARM / 32 位，x64 最高分
fn asset_rank(name: &str) -> Option<i32> {
    let n = name.to_lowercase();
    if !n.ends_with(".exe") {
        return None;
    }
    if ["aarch64", "arm64", "armv7", "arm32", "i686", "i386", "ia64"]
        .iter()
        .any(|h| n.contains(h))
    {
        return None;
    }
    let mut score = 0;
    for (k, v) in [
        ("x86_64", 10),
        ("amd64", 10),
        ("x64", 9),
        ("win64", 8),
        ("windows", 5),
        ("win", 4),
        ("64", 3),
    ] {
        if n.contains(k) {
            score += v;
            break;
        }
    }
    if n.contains("portable") {
        score -= 1;
    }
    Some(score)
}

/// 从 releases JSON 里挑界面要的部分：跳过草稿，多附件时挑一个当前平台能用的
fn parse_releases(v: &serde_json::Value) -> Vec<ReleaseInfo> {
    let Some(arr) = v.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for r in arr {
        if r.get("draft").and_then(|x| x.as_bool()).unwrap_or(false) {
            continue;
        }
        let tag = r
            .get("tag_name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        if tag.is_empty() {
            continue;
        }
        let page = r
            .get("html_url")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let mut assets: Vec<AssetInfo> = Vec::new();
        if let Some(arr) = r.get("assets").and_then(|x| x.as_array()) {
            for a in arr {
                let name = a
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let url = a
                    .get("browser_download_url")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                if name.is_empty() || url.is_empty() {
                    continue;
                }
                assets.push(AssetInfo {
                    name,
                    url,
                    size: a.get("size").and_then(|x| x.as_u64()).unwrap_or(0),
                });
            }
        }
        // 一个版本常有好几个 exe（x64 / arm64 / portable），别让 aarch64 抢在前面
        let best = assets
            .iter()
            .enumerate()
            .filter_map(|(i, a)| asset_rank(&a.name).map(|s| (s, i)))
            .max_by_key(|(s, _)| *s)
            .map(|(_, i)| i);
        let (url, size) = match best {
            Some(i) => (assets[i].url.clone(), assets[i].size),
            None => (page.clone(), 0),
        };
        out.push(ReleaseInfo {
            tag,
            name: r
                .get("name")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
            published: r
                .get("published_at")
                .or_else(|| r.get("released_at"))
                .or_else(|| r.get("created_at"))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .chars()
                .take(10)
                .collect(),
            url,
            size,
            prerelease: r
                .get("prerelease")
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
            page,
            assets,
        });
    }
    out
}

/// 读 GitHub 上的发布列表；失败只在日志里留一条
pub fn load_releases(store: &Store, ctx: &egui::Context, saver: &Saver) {
    let settings = { store.lock().unwrap().settings.clone() };
    let result = fetch_json(RELEASES_API, &settings);
    let mut rate_limited = false;
    {
        let mut s = store.lock().unwrap();
        match result {
            Ok(v) => {
                let list = parse_releases(&v);
                let n = list.len();
                s.releases = list;
                s.releases_error.clear();
                s.log(LogLevel::Info, "版本", format!("已读取 {n} 个发布版本"));
            }
            Err(e) => {
                if is_star_rate_limit_error(&e) {
                    mark_star_rate_limited(&mut s);
                    rate_limited = true;
                }
                s.releases_error = e.clone();
                s.log(LogLevel::Warn, "版本", format!("读取发布列表失败: {e}"));
            }
        }
    }
    if rate_limited {
        saver();
    }
    ctx.request_repaint();
}

/// 上次读取是否已过冷却期（6 小时内不重复请求，免得撞 API 限额）
fn stars_cooled_down(ts: &str) -> bool {
    let Ok(t) = chrono::NaiveDateTime::parse_from_str(ts, "%Y-%m-%d %H:%M:%S") else {
        return true;
    };
    chrono::Local::now()
        .naive_local()
        .signed_duration_since(t)
        .num_hours()
        >= 6
}

/// 批量补齐时失败后的冷却：GitHub 限额按小时重置，30 分钟内不再碰这批项目
const STAR_FAIL_COOLDOWN_MIN: i64 = 30;
/// 触发 API 限流后全局暂停 Star 请求的时间
const STAR_RATE_LIMIT_COOLDOWN_SECS: u64 = 3600;

/// 上次失败距今是否还在冷却内（minutes 由调用方决定：批量 30 分钟，手动 1 分钟）
fn stars_failed_within(ts: &str, minutes: i64) -> bool {
    let Ok(t) = chrono::NaiveDateTime::parse_from_str(ts, "%Y-%m-%d %H:%M:%S") else {
        return false;
    };
    chrono::Local::now()
        .naive_local()
        .signed_duration_since(t)
        .num_minutes()
        < minutes
}

fn is_star_rate_limit_error(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    m.contains("rate limit") || m.contains("too many requests") || m.contains("429")
}

fn star_limit_remaining_secs(store: &Store) -> Option<u64> {
    let s = store.lock().unwrap();
    let until = s.star_rate_limited_until?;
    let now = Instant::now();
    (until > now).then(|| (until - now).as_secs().max(1))
}

/// 把配置里的限流截止时间（Unix 秒）转成运行时 Instant；已过期返回 None
pub fn star_limit_from_epoch(epoch: u64) -> Option<Instant> {
    if epoch == 0 {
        return None;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    (epoch > now).then(|| Instant::now() + Duration::from_secs(epoch - now))
}

/// 当前限流截止时间转 Unix 秒，写入 config.json
pub fn star_limit_epoch(s: &Shared) -> u64 {
    let Some(until) = s.star_rate_limited_until else {
        return 0;
    };
    let now = Instant::now();
    if until <= now {
        return 0;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        .saturating_add((until - now).as_secs())
}

fn mark_star_rate_limited(s: &mut Shared) {
    s.star_rate_limited_until =
        Some(Instant::now() + Duration::from_secs(STAR_RATE_LIMIT_COOLDOWN_SECS));
}

fn brief(s: &str) -> String {
    s.trim().chars().take(160).collect()
}

/// 调一次远程 API 拿 Star 数；失败给出可读原因
fn fetch_stars(project: &Project, s: &Settings) -> Result<u64, String> {
    let api =
        star_api_url(&project.url).ok_or_else(|| "地址不是 GitHub / Gitee / GitLab".to_string())?;
    let args = curl_args(&api, s);
    let out = git::run_cmd("curl", None, &args, Duration::from_secs(25));
    if !out.ok {
        return Err(brief(&out.combined()));
    }
    let v: serde_json::Value =
        serde_json::from_str(out.stdout.trim()).map_err(|_| brief(&out.stdout))?;
    v.get("stargazers_count")
        .or_else(|| v.get("stars_count"))
        .or_else(|| v.get("star_count"))
        .and_then(|x| x.as_u64())
        .ok_or_else(|| brief(&out.stdout))
}

/// 用系统自带的 curl 读远程 Star 数；失败只在日志里留一条，不影响其它功能
pub fn stars_one(store: &Store, ctx: &egui::Context, saver: &Saver, id: u64, force: bool) {
    let (p, settings) = {
        let s = store.lock().unwrap();
        (
            s.projects.iter().find(|x| x.id == id).cloned(),
            s.settings.clone(),
        )
    };
    let Some(p) = p else { return };
    if star_api_url(&p.url).is_none() {
        return;
    }
    if let Some(rem) = star_limit_remaining_secs(store) {
        if force {
            let mut s = store.lock().unwrap();
            s.log(
                LogLevel::Info,
                &p.name,
                format!(
                    "Star API 限流中，暂停刷新（约 {} 分钟后恢复）",
                    rem.div_ceil(60)
                ),
            );
        }
        return;
    }
    if !force && !p.stars_at.is_empty() && !stars_cooled_down(&p.stars_at) {
        return;
    }
    // 手动刷新只挡 1 分钟，避免连点；批量才用长冷却
    if stars_failed_within(&p.stars_failed_at, 1) {
        let mut s = store.lock().unwrap();
        s.log(LogLevel::Info, &p.name, "Star 刚读取失败过，稍后再试");
        return;
    }
    let result = fetch_stars(&p, &settings);
    let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    {
        let mut s = store.lock().unwrap();
        match result {
            Ok(n) => {
                let mut changed = false;
                if let Some(pp) = s.projects.iter_mut().find(|x| x.id == id) {
                    changed = pp.stars != n;
                    pp.stars = n;
                    pp.stars_at = stamp;
                    pp.stars_failed_at.clear();
                }
                if changed {
                    s.log(LogLevel::Info, &p.name, format!("Star 数更新为 {n}"));
                }
            }
            // 失败不写 stars_at（那是 6 小时冷却）；只记 5 分钟短冷却，免得每次选中都重试
            Err(e) => {
                if let Some(pp) = s.projects.iter_mut().find(|x| x.id == id) {
                    pp.stars_failed_at = stamp;
                }
                if is_star_rate_limit_error(&e) {
                    mark_star_rate_limited(&mut s);
                    s.log(
                        LogLevel::Warn,
                        &p.name,
                        format!("Star 数读取失败（触发限流，暂停 Star 刷新 60 分钟）: {e}"),
                    );
                } else {
                    s.log(LogLevel::Warn, &p.name, format!("Star 数读取失败: {e}"));
                }
            }
        }
    }
    saver();
    ctx.request_repaint();
}

/// 补齐所有项目的 Star 数：只查「还没有值」或「超过 6 小时」的
/// 挑出需要补 Star 的项目：不支持查询的、刚查过的都算跳过
fn pick_star_targets(all: &[Project]) -> (Vec<Project>, usize) {
    let mut todo: Vec<Project> = Vec::new();
    let mut skipped = 0usize;
    for p in all {
        if star_api_url(&p.url).is_none() {
            skipped += 1;
            continue;
        }
        if p.stars > 0 && !p.stars_at.is_empty() && !stars_cooled_down(&p.stars_at) {
            skipped += 1;
            continue;
        }
        // 失败过的先等冷却，别点一次就把整批再撞一遍限额
        if stars_failed_within(&p.stars_failed_at, STAR_FAIL_COOLDOWN_MIN) {
            skipped += 1;
            continue;
        }
        todo.push(p.clone());
    }
    (todo, skipped)
}

pub fn stars_all(store: &Store, ctx: &egui::Context, saver: &Saver) {
    if let Some(rem) = star_limit_remaining_secs(store) {
        let mut s = store.lock().unwrap();
        s.log(
            LogLevel::Info,
            "Star",
            format!(
                "Star API 限流中，暂停刷新（约 {} 分钟后恢复）",
                rem.div_ceil(60)
            ),
        );
        return;
    }
    let all: Vec<Project> = {
        let s = store.lock().unwrap();
        s.projects.clone()
    };
    let (todo, skipped) = pick_star_targets(&all);
    if todo.is_empty() {
        let mut s = store.lock().unwrap();
        s.log(
            LogLevel::Info,
            "Star",
            format!("无需补齐：{skipped} 个项目不支持查询、刚查过或刚失败过"),
        );
        return;
    }
    {
        let mut s = store.lock().unwrap();
        s.log(
            LogLevel::Info,
            "Star",
            format!("开始补齐 Star 数：{} 个待查，{skipped} 个跳过", todo.len()),
        );
    }
    let total = todo.len();
    {
        let mut s = store.lock().unwrap();
        s.stars_progress = Some((0, total));
    }
    ctx.request_repaint();
    // 并发跑，别让一轮 19 个项目把唯一的 worker 线程占满
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let done = AtomicUsize::new(0);
    let ok_n = AtomicUsize::new(0);
    let fail_n = AtomicUsize::new(0);
    let limited_logged = AtomicBool::new(false);
    let settings = { store.lock().unwrap().settings.clone() };
    let workers = parallel_of(&settings).min(total.max(1));
    parallel_for(&todo, workers, |p| {
        if star_limit_remaining_secs(store).is_some() {
            let finished = done.fetch_add(1, Ordering::Relaxed) + 1;
            store.lock().unwrap().stars_progress = Some((finished, total));
            ctx.request_repaint();
            return;
        }
        let result = fetch_stars(p, &settings);
        let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        {
            let mut s = store.lock().unwrap();
            match result {
                Ok(n) => {
                    ok_n.fetch_add(1, Ordering::Relaxed);
                    if let Some(pp) = s.projects.iter_mut().find(|x| x.id == p.id) {
                        pp.stars = n;
                        pp.stars_at = stamp;
                        pp.stars_failed_at.clear();
                    }
                    s.log(LogLevel::Info, &p.name, format!("Star 数 {n}"));
                }
                Err(e) => {
                    fail_n.fetch_add(1, Ordering::Relaxed);
                    if let Some(pp) = s.projects.iter_mut().find(|x| x.id == p.id) {
                        pp.stars_failed_at = stamp;
                    }
                    if is_star_rate_limit_error(&e) {
                        mark_star_rate_limited(&mut s);
                        if !limited_logged.swap(true, Ordering::Relaxed) {
                            s.log(
                                LogLevel::Warn,
                                &p.name,
                                format!("Star 数读取失败（触发限流，本轮暂停）: {e}"),
                            );
                        }
                    } else {
                        s.log(LogLevel::Warn, &p.name, format!("Star 数读取失败: {e}"));
                    }
                }
            }
            let finished = done.fetch_add(1, Ordering::Relaxed) + 1;
            s.stars_progress = Some((finished, total));
        }
        ctx.request_repaint();
    });
    let ok = ok_n.load(Ordering::Relaxed);
    let fail = fail_n.load(Ordering::Relaxed);
    {
        let mut s = store.lock().unwrap();
        s.stars_progress = None;
        s.log(
            LogLevel::Ok,
            "Star",
            format!("Star 补齐完成：成功 {ok}，失败 {fail}，跳过 {skipped}"),
        );
    }
    saver();
    ctx.request_repaint();
}

/// 给当前 HEAD 打备份 tag，打不上返回 None（重置照样继续）
fn backup_tag(path: &std::path::Path, settings: &Settings, to: Duration) -> Option<String> {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let tag = format!("gitwatch-backup-{stamp}");
    let ok = git::run_git(
        Some(path),
        &git::git_args(settings, &["tag", "-f", tag.as_str(), "HEAD"]),
        to,
    )
    .ok;
    ok.then_some(tag)
}

/// 上游引用：优先 @{u}，取不到就用 origin/<当前分支>
fn upstream_ref(
    path: &std::path::Path,
    settings: &Settings,
    p: &Project,
    to: Duration,
) -> Option<String> {
    let up = git::run_git(
        Some(path),
        &git::git_args(
            settings,
            &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
        ),
        to,
    );
    if up.ok && !up.stdout.trim().is_empty() {
        return Some(up.stdout.trim().to_string());
    }
    let branch = if p.branch.is_empty() {
        git::current_branch(path, settings).unwrap_or_default()
    } else {
        p.branch.clone()
    };
    if branch.is_empty() {
        None
    } else {
        Some(format!("origin/{branch}"))
    }
}

/// 重置成功后要立刻复核一次，参数打成一包，免得函数签名太长
struct Recheck<'a> {
    p: &'a Project,
    settings: &'a Settings,
    saver: &'a Saver,
}

/// 重置收尾：记日志、清掉「检查中」、成功时立刻复核状态
fn finish_reset(
    store: &Store,
    ctx: &egui::Context,
    id: u64,
    name: &str,
    outcome: Result<String, String>,
    recheck: Option<Recheck<'_>>,
) {
    {
        let mut s = store.lock().unwrap();
        match &outcome {
            Ok(msg) => s.log(LogLevel::Ok, name, msg.clone()),
            Err(e) => s.log(LogLevel::Error, name, format!("重置失败：{e}")),
        }
    }
    set_activity(store, id, "");
    ctx.request_repaint();
    if let Some(rc) = recheck {
        // 重置完立刻复核，让列表状态跟上
        let res = git::check_local(rc.p, rc.settings);
        apply_result(store, id, &res);
        (rc.saver)();
    }
    ctx.request_repaint();
}

/// 把本地硬重置到远端分支：先打一个备份 tag，再 fetch + reset --hard。
/// 专门对付「已分叉」且本地提交都是上游旧历史的情况。
pub fn reset_to_remote(store: &Store, ctx: &egui::Context, saver: &Saver, id: u64) {
    let (settings, p) = {
        let s = store.lock().unwrap();
        (
            s.settings.clone(),
            s.projects.iter().find(|x| x.id == id).cloned(),
        )
    };
    let Some(p) = p else { return };
    if p.kind != RepoKind::Git {
        let mut s = store.lock().unwrap();
        s.log(
            LogLevel::Warn,
            &p.name,
            "SVN 工作副本的版本号是线性的，直接点「更新」即可",
        );
        return;
    }
    if !p.has_local() {
        let mut s = store.lock().unwrap();
        s.log(LogLevel::Warn, &p.name, "没有本地工作副本，无法重置");
        return;
    }
    let path = PathBuf::from(&p.path);
    let to = Duration::from_secs(settings.git_timeout_secs.clamp(10, 3600));
    set_activity(store, id, "正在重置…");
    ctx.request_repaint();

    // 1) 先给当前 HEAD 打 tag，重置错了还能找回
    let tag = backup_tag(&path, &settings, to);

    // 2) fetch 并确定上游引用
    let fetch = git::run_git(
        Some(&path),
        &git::git_args(&settings, &["fetch", "--prune"]),
        to,
    );
    if !fetch.ok {
        let err = format!("fetch 出错 {}", git::first_line(&fetch.combined()));
        finish_reset(store, ctx, id, &p.name, Err(err), None);
        return;
    }
    let Some(target) = upstream_ref(&path, &settings, &p, to) else {
        let err = "无法确定当前分支".to_string();
        finish_reset(store, ctx, id, &p.name, Err(err), None);
        return;
    };

    // 3) 真正重置
    let reset = git::run_git(
        Some(&path),
        &git::git_args(&settings, &["reset", "--hard", target.as_str()]),
        to,
    );
    let outcome = if reset.ok {
        let backup = match &tag {
            Some(t) => format!("（旧 HEAD 已备份为 tag {t}）"),
            None => String::new(),
        };
        Ok(format!("已重置到 {target}{backup}"))
    } else {
        Err(git::first_line(&reset.combined()).to_string())
    };
    let recheck = reset.ok.then_some(Recheck {
        p: &p,
        settings: &settings,
        saver,
    });
    finish_reset(store, ctx, id, &p.name, outcome, recheck);
}

/// 删除项目的本地工作副本（不可恢复）。不检查未提交改动（用户要求直接删），
/// 护栏是：不是盘符根目录、且目录里确实有 .git / .svn。
pub fn delete_local_one(store: &Store, ctx: &egui::Context, saver: &Saver, id: u64) {
    let p = {
        let s = store.lock().unwrap();
        s.projects.iter().find(|x| x.id == id).cloned()
    };
    let Some(p) = p else { return };
    let raw = p.path.trim().to_string();
    if raw.is_empty() {
        let mut s = store.lock().unwrap();
        s.log(LogLevel::Warn, &p.name, "没有本地目录，无需删除");
        return;
    }
    let path = PathBuf::from(&raw);
    // 唯一的护栏：别把盘符根目录这种灾难性目标删掉
    if path.parent().is_none() {
        let mut s = store.lock().unwrap();
        s.log(
            LogLevel::Error,
            &p.name,
            format!("拒绝删除 {raw}：这是磁盘根目录"),
        );
        return;
    }
    if !path.exists() {
        let mut s = store.lock().unwrap();
        if let Some(pp) = s.projects.iter_mut().find(|x| x.id == id) {
            pp.path.clear();
            pp.state = CheckState::Unknown;
            pp.refresh_local();
        }
        s.log(
            LogLevel::Warn,
            &p.name,
            format!("{raw} 已经不存在，已清掉项目里的本地路径"),
        );
        saver();
        ctx.request_repaint();
        return;
    }
    if !path.join(".git").exists() && !path.join(".svn").exists() {
        let mut s = store.lock().unwrap();
        s.log(
            LogLevel::Error,
            &p.name,
            format!("拒绝删除 {raw}：目录里没有 .git 或 .svn，不像是仓库"),
        );
        return;
    }
    let removed = std::fs::remove_dir_all(&path);
    {
        let mut s = store.lock().unwrap();
        match removed {
            Ok(()) => {
                if let Some(pp) = s.projects.iter_mut().find(|x| x.id == id) {
                    pp.path.clear();
                    pp.local_head.clear();
                    pp.ahead = 0;
                    pp.behind = 0;
                    pp.state = CheckState::Unknown;
                    pp.recent_log.clear();
                    pp.last_error.clear();
                    pp.last_check.clear();
                    pp.activity.clear();
                    pp.refresh_local();
                }
                s.log(LogLevel::Ok, &p.name, format!("已删除本地文件夹 {raw}"));
            }
            Err(e) => {
                s.log(LogLevel::Error, &p.name, format!("删除失败: {e}"));
            }
        }
    }
    saver();
    ctx.request_repaint();
}

pub fn delete_many(store: &Store, ctx: &egui::Context, saver: &Saver, ids: Vec<u64>) {
    for id in ids {
        delete_local_one(store, ctx, saver, id);
    }
}

fn is_tracked_cmd(cmd: &Cmd) -> bool {
    matches!(
        cmd,
        Cmd::CheckAll
            | Cmd::CheckOne(_)
            | Cmd::CheckMany(_)
            | Cmd::Update(_)
            | Cmd::UpdateMany(_)
            | Cmd::CloneRemote(_)
            | Cmd::DeleteLocal(_)
            | Cmd::DeleteMany(_)
            | Cmd::RefreshStars(_)
            | Cmd::ResetToRemote(_)
            | Cmd::LoadReleases
            | Cmd::LoadProjectReleases(_)
            | Cmd::RefreshLog(_)
    )
}

pub fn spawn(store: Store, ctx: egui::Context, saver: Saver) -> mpsc::Sender<Cmd> {
    let (tx, rx) = mpsc::channel::<Cmd>();
    std::thread::spawn(move || {
        let mut deadline = next_deadline(&store);
        loop {
            let now = Instant::now();
            let wait = deadline.saturating_duration_since(now);
            let tick = wait.min(Duration::from_millis(800));
            match rx.recv_timeout(tick) {
                Ok(cmd) => {
                    let tracked = is_tracked_cmd(&cmd);
                    let mut finish_here = tracked;
                    let mut reschedule = false;
                    match cmd {
                        Cmd::CheckAll => {
                            check_all(&store, &ctx, &saver);
                            reschedule = true;
                        }
                        Cmd::CheckOne(id) => check_single(&store, &ctx, &saver, id),
                        Cmd::CheckMany(ids) => check_many(&store, &ctx, &saver, ids),
                        Cmd::Update(id) => update_one(&store, &ctx, &saver, id),
                        Cmd::UpdateMany(ids) => update_many(&store, &ctx, &saver, ids),
                        Cmd::CloneRemote(id) => clone_one(&store, &ctx, &saver, id),
                        Cmd::DeleteLocal(id) => delete_local_one(&store, &ctx, &saver, id),
                        Cmd::DeleteMany(ids) => delete_many(&store, &ctx, &saver, ids),
                        Cmd::LoadStars(id) => {
                            let (store, ctx, saver) = (store.clone(), ctx.clone(), saver.clone());
                            std::thread::spawn(move || {
                                stars_one(&store, &ctx, &saver, id, false);
                            });
                        }
                        Cmd::RefreshStars(id) => {
                            let (store, ctx, saver) = (store.clone(), ctx.clone(), saver.clone());
                            std::thread::spawn(move || {
                                stars_one(&store, &ctx, &saver, id, true);
                                store.lock().unwrap().finish_busy();
                                ctx.request_repaint();
                            });
                            finish_here = false;
                        }
                        Cmd::LoadStarsAll => {
                            let (store, ctx, saver) = (store.clone(), ctx.clone(), saver.clone());
                            std::thread::spawn(move || {
                                stars_all(&store, &ctx, &saver);
                            });
                        }
                        Cmd::ResetToRemote(id) => reset_to_remote(&store, &ctx, &saver, id),
                        Cmd::LoadReleases => {
                            let (store, ctx, saver) = (store.clone(), ctx.clone(), saver.clone());
                            std::thread::spawn(move || {
                                load_releases(&store, &ctx, &saver);
                                store.lock().unwrap().finish_busy();
                                ctx.request_repaint();
                            });
                            finish_here = false;
                        }
                        Cmd::LoadProjectReleases(id) => {
                            let (store, ctx, saver) = (store.clone(), ctx.clone(), saver.clone());
                            std::thread::spawn(move || {
                                load_project_releases(&store, &ctx, &saver, id);
                                store.lock().unwrap().finish_busy();
                                ctx.request_repaint();
                            });
                            finish_here = false;
                        }
                        Cmd::LoadLog(id) | Cmd::RefreshLog(id) => {
                            let (store, ctx) = (store.clone(), ctx.clone());
                            let finish = tracked;
                            std::thread::spawn(move || {
                                load_log(&store, &ctx, id);
                                if finish {
                                    store.lock().unwrap().finish_busy();
                                    ctx.request_repaint();
                                }
                            });
                            finish_here = false;
                        }
                        Cmd::Translate(text) => {
                            let (store, ctx) = (store.clone(), ctx.clone());
                            std::thread::spawn(move || {
                                translate_one(&store, &ctx, text);
                            });
                        }
                        Cmd::Reschedule => {
                            deadline = next_deadline(&store);
                        }
                        Cmd::Shutdown => break,
                    }
                    if finish_here && tracked {
                        store.lock().unwrap().finish_busy();
                        ctx.request_repaint();
                    }
                    if reschedule {
                        deadline = next_deadline(&store);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if Instant::now() >= deadline {
                        store.lock().unwrap().queue_busy();
                        ctx.request_repaint();
                        check_all(&store, &ctx, &saver);
                        store.lock().unwrap().finish_busy();
                        ctx.request_repaint();
                        deadline = next_deadline(&store);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    tx
}

fn next_deadline(store: &Store) -> Instant {
    let mut s = store.lock().unwrap();
    let minutes = s.settings.interval_minutes;
    let deadline = if minutes == 0 {
        Instant::now() + Duration::from_secs(3600 * 24 * 365)
    } else {
        Instant::now() + Duration::from_secs(minutes as u64 * 60)
    };
    s.next_check_at = Some(deadline);
    deadline
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_keeps_names_inside_the_repos_dir() {
        assert_eq!(sanitize(".."), "repo");
        assert_eq!(sanitize("."), "repo");
        assert_eq!(sanitize(""), "repo");
        assert_eq!(sanitize("a/b"), "a_b");
        assert_eq!(sanitize("ok-name_1.2"), "ok-name_1.2");
    }

    #[test]
    fn star_api_url_maps_the_three_hosts() {
        assert_eq!(
            star_api_url("https://github.com/o/r.git").as_deref(),
            Some("https://api.github.com/repos/o/r")
        );
        assert_eq!(
            star_api_url("git@gitee.com:o/r.git").as_deref(),
            Some("https://gitee.com/api/v5/repos/o/r")
        );
        assert_eq!(
            star_api_url("https://gitlab.com/o/sub/r.git").as_deref(),
            Some("https://gitlab.com/api/v4/projects/o%2Fsub%2Fr")
        );
        assert!(star_api_url("https://example.com/o/r").is_none());
        assert!(star_api_url("").is_none());
    }

    #[test]
    fn release_urls_follow_the_host_and_gitlab_subgroups() {
        let (rel, tags) = release_urls("https://github.com/o/r.git").unwrap();
        assert_eq!(rel, "https://api.github.com/repos/o/r/releases?per_page=30");
        assert_eq!(tags, "https://api.github.com/repos/o/r/tags?per_page=30");
        let (rel, _) = release_urls("https://gitlab.com/o/sub/r").unwrap();
        assert_eq!(
            rel,
            "https://gitlab.com/api/v4/projects/o%2Fsub%2Fr/releases"
        );
        assert!(release_urls("https://example.com/o/r").is_none());
    }

    #[test]
    fn curl_args_add_token_only_for_github_api() {
        let s = Settings {
            github_token: "tok".into(),
            curl_proxy: "http://127.0.0.1:7890".into(),
            ..Default::default()
        };
        let a = curl_args("https://api.github.com/repos/o/r", &s);
        assert!(a.iter().any(|x| x == "Authorization: Bearer tok"));
        assert!(a.iter().any(|x| x == "http://127.0.0.1:7890"));
        let b = curl_args("https://gitee.com/api/v5/repos/o/r", &s);
        assert!(!b.iter().any(|x| x.starts_with("Authorization")));
        let plain = Settings::default();
        let c = curl_args("https://api.github.com/x", &plain);
        assert!(!c.iter().any(|x| x.starts_with("Authorization")));
        assert!(!c.iter().any(|x| x == "--proxy"));
    }

    #[test]
    fn asset_rank_prefers_x64_and_rejects_arm() {
        assert!(asset_rank("rustdesk-1.5.4-aarch64.exe").is_none());
        assert!(asset_rank("tool-1.0-x86_64.exe").unwrap() > asset_rank("tool-1.0.exe").unwrap());
        assert!(asset_rank("lib.dll").is_none());
    }

    #[test]
    fn parse_releases_picks_the_x64_asset_over_arm() {
        let v: serde_json::Value = serde_json::from_str(
            r#"[{"tag_name":"v1","html_url":"https://p","assets":[
                 {"name":"app-1.0-aarch64.exe","size":1,"browser_download_url":"https://a/arm.exe"},
                 {"name":"app-1.0-x86_64.exe","size":2,"browser_download_url":"https://a/x64.exe"}]}]"#,
        )
        .unwrap();
        let list = parse_releases(&v);
        assert_eq!(list[0].url, "https://a/x64.exe");
        assert_eq!(list[0].size, 2);
        assert_eq!(list[0].assets.len(), 2);
        assert_eq!(list[0].page, "https://p");
    }

    #[test]
    fn parse_tags_falls_back_to_names_and_zipballs() {
        let v: serde_json::Value = serde_json::from_str(
            r#"[{"name":"v1.2.0","zipball_url":"https://x/z.zip"},{"name":""}]"#,
        )
        .unwrap();
        let list = parse_tags(&v);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].tag, "v1.2.0");
        assert_eq!(list[0].url, "https://x/z.zip");
    }

    #[test]
    fn parse_releases_keeps_exe_assets_and_skips_drafts() {
        let v: serde_json::Value = serde_json::from_str(
            r#"[{"tag_name":"v0.6.0","name":"0.6.0","published_at":"2026-12-07T06:00:00Z",
                 "draft":false,"prerelease":true,"html_url":"https://x/y",
                 "assets":[{"name":"gitwatch.exe","size":16000000,
                            "browser_download_url":"https://x/y/gitwatch.exe"}]},
                {"tag_name":"v0.5.0","name":"0.5.0","published_at":"2026-12-07T05:00:00Z",
                 "draft":false,"prerelease":false,"html_url":"https://x/z","assets":[]},
                {"tag_name":"v0.7.0","draft":true,"assets":[]}]"#,
        )
        .unwrap();
        let list = parse_releases(&v);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].tag, "v0.6.0");
        assert_eq!(list[0].published, "2026-12-07");
        assert!(list[0].prerelease);
        assert_eq!(list[0].size, 16_000_000);
        assert!(list[0].url.ends_with("gitwatch.exe"));
        assert_eq!(list[1].url, "https://x/z");
    }

    #[test]
    fn classify_groups_states_and_skips_repeat_notifications() {
        let mk = |id: u64, state: CheckState, behind: i64, head: &str, notified: &str| Target {
            id,
            name: format!("p{id}"),
            state,
            behind,
            remote_head: head.into(),
            last_error: String::new(),
            notified_head: notified.into(),
            notified_error: String::new(),
        };
        let list = vec![
            // 新落后：算有更新，也要提醒
            mk(1, CheckState::Behind, 3, "abc", ""),
            // 已经提醒过同一个 HEAD：不重复弹
            mk(2, CheckState::Behind, 2, "def", "def"),
            // 恢复正常：把提醒标记清掉
            mk(3, CheckState::UpToDate, 0, "ghi", "ghi"),
        ];
        let g = classify(&list);
        assert_eq!(g.changed.len(), 2);
        assert_eq!(g.errors.len(), 0);
        assert_eq!(g.notify, vec![("p1".to_string(), 3)]);
        assert_eq!(g.marks.len(), 2);
        assert_eq!(g.marks[0], (1, "abc".to_string(), String::new()));
        assert_eq!(g.marks[1], (3, String::new(), String::new()));
    }

    #[test]
    fn pick_star_targets_skips_fresh_and_unsupported() {
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let mk = |url: &str, stars: u64, at: &str, failed: &str| Project {
            url: url.into(),
            stars,
            stars_at: at.into(),
            stars_failed_at: failed.into(),
            ..Default::default()
        };
        let list = vec![
            // 刚查过：跳过
            mk("https://github.com/a/b", 10, &now, ""),
            // 还没值：要查
            mk("https://github.com/c/d", 0, "", ""),
            // 不是远端地址：跳过
            mk("D:\\local\\repo", 0, "", ""),
            // 刚失败过：冷却期内跳过，别反复撞限额
            mk("https://github.com/e/f", 0, "", &now),
        ];
        let (todo, skipped) = pick_star_targets(&list);
        assert_eq!(todo.len(), 1);
        assert_eq!(todo[0].url, "https://github.com/c/d");
        assert_eq!(skipped, 3);
    }

    #[test]
    fn url_encode_and_gtx_parse() {
        assert_eq!(url_encode("a b"), "a%20b");
        assert_eq!(url_encode("修复"), "%E4%BF%AE%E5%A4%8D");
        let v: serde_json::Value = serde_json::from_str(
            r#"[[["修复 PCI 探测","Fix PCI probe",null,null,10],["。","."]],null,"en"]"#,
        )
        .unwrap();
        assert_eq!(parse_gtx(&v).unwrap(), "修复 PCI 探测。");
        let empty: serde_json::Value = serde_json::from_str(r#"[[],null,"en"]"#).unwrap();
        assert!(parse_gtx(&empty).is_none());
        // Bing 官方接口的形状
        let bing: serde_json::Value =
            serde_json::from_str(r#"[{"translations":[{"text":"修复 PCI 探测","to":"zh-Hans"}]}]"#)
                .unwrap();
        assert_eq!(parse_bing(&bing).unwrap(), "修复 PCI 探测");
        let bing_err: serde_json::Value =
            serde_json::from_str(r#"{"error":{"code":401001}}"#).unwrap();
        assert!(parse_bing(&bing_err).is_none());
    }

    #[test]
    fn star_failure_cooldown_scales_with_window() {
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        assert!(stars_failed_within(&now, STAR_FAIL_COOLDOWN_MIN));
        assert!(!stars_failed_within("", STAR_FAIL_COOLDOWN_MIN));
        assert!(!stars_failed_within(
            "2020-01-01 00:00:00",
            STAR_FAIL_COOLDOWN_MIN
        ));
    }

    #[test]
    fn cooldown_is_six_hours() {
        let now = chrono::Local::now();
        let fresh = (now - chrono::Duration::hours(1))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let old = (now - chrono::Duration::hours(7))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        assert!(!stars_cooled_down(&fresh));
        assert!(stars_cooled_down(&old));
    }

    #[test]
    fn pull_with_stash_skips_a_dirty_tree_when_stash_is_off() {
        // 没装 git 的环境直接跳过，别让这条测试无缘无故红
        if std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = std::env::temp_dir().join(format!("gitwatch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let inited = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&dir)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(inited, "git init 失败");
        std::fs::write(dir.join("dirty.txt"), "x").unwrap();

        let p = Project {
            path: dir.to_string_lossy().to_string(),
            ..Default::default()
        };
        let s = Settings::default(); // auto_stash 默认关
        let attempt = git::pull_with_stash(&p, &s);
        let (is_error, why) = attempt.skipped.expect("脏工作区应当跳过更新");
        assert!(!is_error);
        assert!(why.contains("dirty.txt"), "提示应带上脏文件: {why}");
        assert!(!attempt.pull.ok);
        assert!(attempt.stash_pop.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn permanent_errors_are_not_retried_but_network_errors_are() {
        assert!(!is_retryable_error(
            "fetch 失败: fatal: 'origin' does not appear to be a git repository"
        ));
        assert!(!is_retryable_error("本地目录不是 git 仓库"));
        assert!(!is_retryable_error("远程跟踪分支 origin/main 不存在"));
        assert!(is_retryable_error(
            "git fetch 超时（>15s）已终止: Connection timed out"
        ));
        assert!(is_retryable_error(
            "fetch 失败: fatal: unable to access 'https://...': Could not resolve host"
        ));
    }

    #[test]
    fn action_commands_hold_busy_but_auto_loads_do_not() {
        let actions = [
            Cmd::CheckAll,
            Cmd::CheckOne(1),
            Cmd::CheckMany(vec![1, 2]),
            Cmd::Update(1),
            Cmd::UpdateMany(vec![1, 2]),
            Cmd::CloneRemote(1),
            Cmd::DeleteLocal(1),
            Cmd::DeleteMany(vec![1, 2]),
            Cmd::RefreshStars(1),
            Cmd::ResetToRemote(1),
            Cmd::LoadReleases,
            Cmd::LoadProjectReleases(1),
            Cmd::RefreshLog(1),
        ];
        for cmd in &actions {
            assert!(is_tracked_cmd(cmd), "操作应占用 busy");
        }
        assert!(!is_tracked_cmd(&Cmd::LoadLog(1)));
        assert!(!is_tracked_cmd(&Cmd::LoadStars(1)));
        assert!(!is_tracked_cmd(&Cmd::LoadStarsAll));
        assert!(!is_tracked_cmd(&Cmd::Reschedule));
    }

    #[test]
    fn detects_star_rate_limit_errors() {
        assert!(is_star_rate_limit_error(
            r#"{\"message\":\"API rate limit exceeded for 104.218.233.172.\"}"#
        ));
        assert!(is_star_rate_limit_error("HTTP 429 Too Many Requests"));
        assert!(!is_star_rate_limit_error("curl: (28) Operation timed out"));
    }

    #[test]
    fn detects_api_error_json_and_parses_git_tags() {
        let v = serde_json::json!({"message": "API rate limit exceeded for 1.2.3.4."});
        assert!(api_error_message(&v)
            .unwrap_or_default()
            .contains("rate limit"));
        assert!(api_error_message(&serde_json::json!([])).is_none());

        let tags = parse_remote_tag_output(
            "aaa\trefs/tags/v1.0\nbbb\trefs/tags/v1.1^{}\nccc\trefs/tags/v1.0\n",
            "https://github.com/o/r.git",
        );
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].tag, "v1.0");
        assert_eq!(
            tags[0].url,
            "https://github.com/o/r/archive/refs/tags/v1.0.zip"
        );
    }

    #[test]
    fn update_skips_project_that_is_already_up_to_date() {
        let dir = std::env::temp_dir().join(format!(
            "gitwatch-skip-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        let p = Project {
            id: 77,
            name: "skip-check".into(),
            path: dir.to_string_lossy().to_string(),
            state: CheckState::UpToDate,
            local_ok: true,
            ..Default::default()
        };
        let store: Store = Arc::new(Mutex::new(Shared::default()));
        store.lock().unwrap().projects.push(p);
        let ctx = egui::Context::default();
        let saver: Saver = Arc::new(|| {});
        update_one_inner(&store, &ctx, &saver, 77);
        {
            let s = store.lock().unwrap();
            assert!(s
                .logs
                .iter()
                .any(|l| l.msg.contains("当前没有可拉取的更新，跳过")));
            assert!(!s.busy);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clone_dest_reuses_empty_path_and_keeps_nonempty_folder() {
        let root = std::env::temp_dir().join(format!(
            "gitwatch-clonedest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let base = root.join("repos");
        std::fs::create_dir_all(&base).unwrap();
        let mut p = Project {
            name: "archify".into(),
            ..Default::default()
        };

        assert_eq!(pick_clone_dest(&base, &p).0, base.join("archify"));

        let old = root.join("old-archify");
        p.path = old.to_string_lossy().to_string();
        assert_eq!(pick_clone_dest(&base, &p).0, old);

        std::fs::create_dir_all(&old).unwrap();
        assert_eq!(pick_clone_dest(&base, &p).0, old);

        std::fs::write(old.join("keep.txt"), "do not delete").unwrap();
        let (dest, fallback) = pick_clone_dest(&base, &p);
        assert!(fallback);
        assert_eq!(dest, base.join("archify"));
        assert!(old.join("keep.txt").exists());

        std::fs::create_dir_all(base.join("archify")).unwrap();
        let (dest, fallback) = pick_clone_dest(&base, &p);
        assert!(fallback);
        assert_eq!(dest, base.join("archify-2"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
