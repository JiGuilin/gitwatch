use crate::git::{self, CheckResult};
use crate::model::*;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

pub type Store = Arc<Mutex<Shared>>;
pub type Saver = Arc<dyn Fn() + Send + Sync>;

pub enum Cmd {
    CheckAll,
    CheckOne(u64),
    Update(u64),
    CloneRemote(u64),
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
        log_lines: Vec::new(),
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
    if s.is_empty() {
        s = "repo".into();
    }
    s
}

fn mark_checking(store: &Store, id: u64, on: bool) {
    let mut s = store.lock().unwrap();
    if let Some(p) = s.projects.iter_mut().find(|x| x.id == id) {
        p.checking = on;
    }
}

fn apply_result(store: &Store, pid: u64, res: &CheckResult, settings: &Settings) {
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
        p.checking = false;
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
    let _ = settings;
}

fn check_one(settings: &Settings, p: &Project) -> CheckResult {
    let has_local = !p.path.trim().is_empty() && PathBuf::from(&p.path).join(".git").exists();
    if has_local {
        git::check_local(p, settings)
    } else if !p.url.trim().is_empty() {
        git::check_remote(p, settings)
    } else {
        err_result(p, "既没有可用的本地目录，也没有远程地址")
    }
}

pub fn check_all(store: &Store, ctx: &egui::Context, saver: &Saver) {
    let (settings, projects) = {
        let s = store.lock().unwrap();
        (s.settings.clone(), s.projects.clone())
    };
    {
        let mut s = store.lock().unwrap();
        s.busy = true;
        s.log(
            LogLevel::Info,
            "检查",
            format!(
                "开始检查 {} 个项目",
                projects.iter().filter(|p| p.enabled).count()
            ),
        );
    }
    ctx.request_repaint();

    let mut changed: Vec<(String, i64)> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for p in projects.iter().filter(|p| p.enabled) {
        mark_checking(store, p.id, true);
        ctx.request_repaint();
        let res = check_one(&settings, p);
        match res.state {
            CheckState::Behind => changed.push((p.name.clone(), res.behind.max(1))),
            CheckState::Diverged => changed.push((p.name.clone(), res.behind.max(1))),
            CheckState::Error => errors.push(p.name.clone()),
            _ => {}
        }
        apply_result(store, p.id, &res, &settings);
        ctx.request_repaint();
    }

    let mut s = store.lock().unwrap();
    s.busy = false;
    s.last_check_at = Some(Instant::now());
    let total = projects.iter().filter(|p| p.enabled).count();
    if changed.is_empty() && errors.is_empty() {
        s.log(LogLevel::Ok, "检查", format!("全部 {total} 个项目均无更新"));
    } else {
        s.log(
            LogLevel::Info,
            "检查",
            format!(
                "检查完成：{} 个有更新，{} 个失败，共 {total} 个",
                changed.len(),
                errors.len()
            ),
        );
    }
    if settings.toast_enabled && (!changed.is_empty() || !errors.is_empty()) {
        let mut lines: Vec<String> = Vec::new();
        for (name, behind) in changed.iter().take(settings.toast_max_items) {
            if *behind > 1 {
                lines.push(format!("{} · 落后 {} 个提交", name, behind));
            } else {
                lines.push(format!("{} · 有新提交", name));
            }
        }
        if changed.len() > settings.toast_max_items {
            lines.push(format!(
                "… 另外 {} 个",
                changed.len() - settings.toast_max_items
            ));
        }
        for e in errors.iter().take(3) {
            lines.push(format!("{} · 检查失败", e));
        }
        let title = if changed.is_empty() {
            format!("{} 个项目检查失败", errors.len())
        } else {
            format!("{} 个项目有更新", changed.len())
        };
        s.pending_toast = Some(PendingToast {
            title,
            lines,
            has_error: !errors.is_empty(),
        });
    }
    drop(s);
    saver();
    ctx.request_repaint();
}

pub fn check_single(store: &Store, ctx: &egui::Context, saver: &Saver, id: u64) {
    let (settings, p) = {
        let s = store.lock().unwrap();
        (
            s.settings.clone(),
            s.projects.iter().find(|x| x.id == id).cloned(),
        )
    };
    let Some(p) = p else { return };
    mark_checking(store, id, true);
    ctx.request_repaint();
    let res = check_one(&settings, &p);
    apply_result(store, id, &res, &settings);
    saver();
    ctx.request_repaint();
}

pub fn update_one(store: &Store, ctx: &egui::Context, saver: &Saver, id: u64) {
    let (settings, p) = {
        let s = store.lock().unwrap();
        (
            s.settings.clone(),
            s.projects.iter().find(|x| x.id == id).cloned(),
        )
    };
    let Some(p) = p else { return };

    let has_local = !p.path.trim().is_empty() && PathBuf::from(&p.path).join(".git").exists();
    if !has_local {
        clone_one(store, ctx, saver, id);
        return;
    }

    {
        let mut s = store.lock().unwrap();
        s.busy = true;
        s.log(LogLevel::Info, &p.name, "开始更新（git pull）");
    }
    ctx.request_repaint();

    mark_checking(store, id, true);
    ctx.request_repaint();
    let out = git::pull_project(&p, &settings);
    let ok = out.ok;
    let text = out.combined();
    {
        let mut s = store.lock().unwrap();
        if ok {
            s.log(LogLevel::Ok, &p.name, "更新完成");
            if !text.trim().is_empty() {
                s.log(LogLevel::Info, &p.name, text.clone());
            }
        } else {
            s.log(
                LogLevel::Error,
                &p.name,
                format!(
                    "更新失败(退出码 {:?}): {}",
                    out.code,
                    git::first_line(&text)
                ),
            );
            if !text.trim().is_empty() {
                s.log(LogLevel::Info, &p.name, text);
            }
        }
        s.busy = false;
    }
    ctx.request_repaint();

    // 更新后立刻复核一次状态
    let res = git::check_local(&p, &settings);
    apply_result(store, id, &res, &settings);
    saver();
    ctx.request_repaint();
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
    let base = if settings.repos_dir.trim().is_empty() {
        crate::config::default_repos_dir()
    } else {
        PathBuf::from(&settings.repos_dir)
    };
    let dest = base.join(sanitize(&p.name));
    {
        let mut s = store.lock().unwrap();
        s.busy = true;
        s.log(
            LogLevel::Info,
            &p.name,
            format!("开始克隆到 {}", dest.display()),
        );
    }
    ctx.request_repaint();

    mark_checking(store, id, true);
    ctx.request_repaint();
    let out = git::clone_project(&p.url, &dest, &settings);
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
        s.busy = false;
    }
    if out.ok {
        let p2 = {
            let s = store.lock().unwrap();
            s.projects.iter().find(|x| x.id == id).cloned()
        };
        if let Some(p2) = p2 {
            let res = git::check_local(&p2, &settings);
            apply_result(store, id, &res, &settings);
        }
    }
    saver();
    ctx.request_repaint();
}

pub fn spawn(store: Store, ctx: egui::Context, saver: Saver) -> mpsc::Sender<Cmd> {
    let (tx, rx) = mpsc::channel::<Cmd>();
    std::thread::spawn(move || {
        let mut deadline = next_deadline(&store);
        loop {
            let now = Instant::now();
            let wait = deadline.saturating_duration_since(now);
            let tick = wait.min(Duration::from_millis(800));
            // 主窗口隐藏时 eframe 不会自发跑帧，这里定期唤醒，保证托盘菜单能被处理
            ctx.request_repaint();
            match rx.recv_timeout(tick) {
                Ok(Cmd::CheckAll) => {
                    check_all(&store, &ctx, &saver);
                    deadline = next_deadline(&store);
                }
                Ok(Cmd::CheckOne(id)) => check_single(&store, &ctx, &saver, id),
                Ok(Cmd::Update(id)) => update_one(&store, &ctx, &saver, id),
                Ok(Cmd::CloneRemote(id)) => clone_one(&store, &ctx, &saver, id),
                Ok(Cmd::Reschedule) => {
                    deadline = next_deadline(&store);
                }
                Ok(Cmd::Shutdown) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if Instant::now() >= deadline {
                        check_all(&store, &ctx, &saver);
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
    let minutes = {
        let s = store.lock().unwrap();
        s.settings.interval_minutes
    };
    if minutes == 0 {
        Instant::now() + Duration::from_secs(3600 * 24 * 365)
    } else {
        Instant::now() + Duration::from_secs(minutes as u64 * 60)
    }
}
