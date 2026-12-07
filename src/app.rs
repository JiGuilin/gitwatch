use crate::config;
use crate::git;
use crate::model::*;
use crate::worker::{self, Cmd};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct ToastView {
    title: String,
    lines: Vec<String>,
    has_error: bool,
    until: Instant,
}

pub struct App {
    shared: worker::Store,
    tx: std::sync::mpsc::Sender<Cmd>,
    draft: Settings,
    selected: Option<u64>,
    filter: String,
    kind_filter: u8,
    last_selected: Option<u64>,
    log_filter: String,
    show_add: bool,
    show_settings: bool,
    add_input: String,
    add_name: String,
    add_branch: String,
    add_clone: bool,
    add_kind: u8,
    toast: Option<ToastView>,
    tray: Option<crate::tray::Tray>,
    screen: Option<egui::Vec2>,
    pending_hide: bool,
    logo: egui::TextureHandle,
    git_ver: String,
    inited: bool,
    quitting: bool,
    show_request: Arc<std::sync::atomic::AtomicBool>,
    _instance: Option<std::net::TcpListener>,
}

fn install_fonts(ctx: &egui::Context, override_path: &str) {
    let mut fonts = egui::FontDefinitions::default();
    let mut candidates: Vec<String> = Vec::new();
    if !override_path.trim().is_empty() {
        candidates.push(override_path.trim().to_string());
    }
    for p in [
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\Deng.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
        "/System/Library/Fonts/PingFang.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
    ] {
        candidates.push(p.to_string());
    }
    for path in candidates {
        if let Ok(bytes) = std::fs::read(&path) {
            let name = "cjk".to_string();
            fonts
                .font_data
                .insert(name.clone(), Arc::new(egui::FontData::from_owned(bytes)));
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, name.clone());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push(name);
            break;
        }
    }
    ctx.set_fonts(fonts);
}

fn derive_name_from_url(url: &str) -> String {
    let t = url.trim().trim_end_matches('/');
    let last = t.rsplit(['/', ':']).next().unwrap_or("repo");
    let s = last.strip_suffix(".git").unwrap_or(last);
    if s.is_empty() {
        "repo".to_string()
    } else {
        s.to_string()
    }
}

fn derive_name_from_path(path: &str) -> String {
    PathBuf::from(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "repo".to_string())
}

pub fn is_repo(dir: &Path) -> bool {
    crate::model::is_any_repo(dir)
}

/// 递归找出目录下所有 git 仓库（遇到仓库就不再往里钻）
pub fn collect_repos(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    if is_repo(dir) {
        out.push(dir.to_path_buf());
        return;
    }
    if depth == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if name.starts_with('.') || name == "node_modules" || name == "target" || name == "vendor" {
            continue;
        }
        collect_repos(&p, depth - 1, out);
    }
}

fn pick_folder() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let script = "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description = '选择要扫描的目录'; $d.ShowNewFolderButton = $false; if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $d.SelectedPath }";
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-STA", "-Command", script])
            .creation_flags(0x0800_0000)
            .output()
            .ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return if s.is_empty() {
            None
        } else {
            Some(PathBuf::from(s))
        };
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn short_time(s: &str) -> String {
    // "2026-12-07 11:20" -> "12-07 11:20"
    if s.len() >= 16 && s.as_bytes().get(4) == Some(&b'-') {
        s[5..].to_string()
    } else {
        s.to_string()
    }
}

fn norm_path(p: &str) -> String {
    p.trim()
        .trim_end_matches(['\\', '/'])
        .replace('/', "\\")
        .to_lowercase()
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        cfg: config::Config,
        background: bool,
        mut instance: Option<std::net::TcpListener>,
    ) -> Self {
        install_fonts(&cc.egui_ctx, &cfg.settings.font_path);
        let draft = cfg.settings.clone();
        let shared: worker::Store = Arc::new(Mutex::new(Shared {
            settings: cfg.settings,
            projects: cfg.projects,
            logs: Vec::new(),
            pending_toast: None,
            busy: false,
            last_check_at: None,
        }));
        let store_for_save = shared.clone();
        let saver: worker::Saver = Arc::new(move || {
            let (settings, projects) = {
                let s = store_for_save.lock().unwrap();
                (s.settings.clone(), s.projects.clone())
            };
            let next_id = projects.iter().map(|p| p.id).max().unwrap_or(0) + 1;
            let _ = config::save(&config::Config {
                settings,
                projects,
                next_id,
            });
        });
        let tx = worker::spawn(shared.clone(), cc.egui_ctx.clone(), saver);

        let tray = crate::tray::Tray::new();
        let registry_autostart = crate::autostart::registry_state();

        // 单实例：第二个进程通过本地端口通知本进程把窗口唤到前台
        let logo_img = egui::ColorImage::from_rgba_unmultiplied(
            [
                crate::icon::LOGO_SIZE as usize,
                crate::icon::LOGO_SIZE as usize,
            ],
            crate::icon::LOGO_RGBA,
        );
        let logo =
            cc.egui_ctx
                .load_texture("gitwatch_logo", logo_img, egui::TextureOptions::LINEAR);

        let show_request = Arc::new(std::sync::atomic::AtomicBool::new(false));
        if let Some(listener) = instance.take() {
            let flag = show_request.clone();
            let ctx2 = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    use std::io::Read;
                    let mut buf = [0u8; 32];
                    let _ = stream.read(&mut buf);
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    ctx2.request_repaint();
                }
            });
        }
        let git_ver = git::git_version();
        let mut app = Self {
            shared,
            tx,
            draft,
            selected: None,
            filter: String::new(),
            kind_filter: 0,
            last_selected: None,
            log_filter: String::new(),
            show_add: false,
            show_settings: false,
            add_input: String::new(),
            add_name: String::new(),
            add_branch: String::new(),
            add_clone: false,
            add_kind: 0,
            toast: None,
            tray,
            screen: None,
            pending_hide: background,
            logo,
            git_ver,
            inited: false,
            quitting: false,
            show_request: show_request.clone(),
            _instance: instance,
        };
        app.draft.autostart = registry_autostart;
        {
            const _: () = ();
            let s = app.shared.lock().unwrap();
            app.selected = s.projects.first().map(|p| p.id);
            let msg = format!("GitWatch 启动 · {}", app.git_ver);
            drop(s);
            app.log(LogLevel::Info, "系统", msg);
            app.log(
                LogLevel::Info,
                "系统",
                format!("配置文件: {}", config::config_path().display()),
            );
        }
        app
    }

    fn log(&self, level: LogLevel, scope: &str, msg: impl Into<String>) {
        let mut s = self.shared.lock().unwrap();
        s.log(level, scope, msg);
    }

    fn save_now(&self) {
        let (settings, projects) = {
            let s = self.shared.lock().unwrap();
            (s.settings.clone(), s.projects.clone())
        };
        let next_id = projects.iter().map(|p| p.id).max().unwrap_or(0) + 1;
        let _ = config::save(&config::Config {
            settings,
            projects,
            next_id,
        });
    }

    fn add_local(&mut self, path: String) {
        let p = PathBuf::from(&path);
        if !p.join(".git").exists() {
            self.log(
                LogLevel::Error,
                "添加",
                format!("{path} 不是 git 仓库（缺少 .git 目录）"),
            );
            return;
        }
        let mut proj = Project {
            path: path.clone(),
            name: derive_name_from_path(&path),
            kind: crate::model::detect_kind(&p),
            ..Default::default()
        };
        let id = {
            let mut s = self.shared.lock().unwrap();
            let id = s.projects.iter().map(|p| p.id).max().unwrap_or(0) + 1;
            proj.id = id;
            s.projects.push(proj);
            id
        };
        self.selected = Some(id);
        self.save_now();
        let _ = self.tx.send(Cmd::CheckOne(id));
    }

    fn add_remote(&mut self, url: String, name: String, branch: String, clone_now: bool) {
        let u = url.trim().to_string();
        if u.is_empty() {
            return;
        }
        let mut proj = Project {
            kind: if self.add_kind == 2 {
                RepoKind::Svn
            } else {
                RepoKind::Git
            },
            url: u.clone(),
            name: if name.trim().is_empty() {
                derive_name_from_url(&u)
            } else {
                name.trim().to_string()
            },
            branch: branch.trim().to_string(),
            ..Default::default()
        };
        let id = {
            let mut s = self.shared.lock().unwrap();
            let id = s.projects.iter().map(|p| p.id).max().unwrap_or(0) + 1;
            proj.id = id;
            s.projects.push(proj);
            id
        };
        self.selected = Some(id);
        self.save_now();
        if clone_now {
            let _ = self.tx.send(Cmd::CloneRemote(id));
        } else {
            let _ = self.tx.send(Cmd::CheckOne(id));
        }
    }

    /// 把找到的仓库批量加入列表，返回 (新增, 跳过)
    fn add_found(&mut self, found: Vec<PathBuf>) -> (usize, usize) {
        let mut added = 0usize;
        let mut skipped = 0usize;
        {
            let mut s = self.shared.lock().unwrap();
            let mut next = s.projects.iter().map(|p| p.id).max().unwrap_or(0) + 1;
            let existing: Vec<String> = s.projects.iter().map(|p| norm_path(&p.path)).collect();
            for d in found {
                let key = norm_path(&d.to_string_lossy());
                if existing.iter().any(|e| *e == key) {
                    skipped += 1;
                    continue;
                }
                let mut proj = Project {
                    path: d.to_string_lossy().to_string(),
                    name: derive_name_from_path(&d.to_string_lossy()),
                    kind: crate::model::detect_kind(&d),
                    ..Default::default()
                };
                proj.id = next;
                next += 1;
                s.projects.push(proj);
                added += 1;
            }
        }
        if added > 0 {
            self.save_now();
            let _ = self.tx.send(Cmd::CheckAll);
        }
        (added, skipped)
    }

    /// 扫描一个目录，把其中所有 git 仓库加进来
    fn scan_dir(&mut self, dir: PathBuf) {
        let mut found = Vec::new();
        collect_repos(&dir, self.draft.scan_depth.max(1), &mut found);
        if found.is_empty() {
            self.log(
                LogLevel::Warn,
                "扫描",
                format!(
                    "{} 下没找到 git 仓库（深度 {} 层）",
                    dir.display(),
                    self.draft.scan_depth
                ),
            );
            return;
        }
        let total = found.len();
        let (added, skipped) = self.add_found(found);
        let level = if added > 0 {
            LogLevel::Ok
        } else {
            LogLevel::Info
        };
        self.log(
            level,
            "扫描",
            format!(
                "{} 下发现 {total} 个仓库：新增 {added} 个，跳过已存在 {skipped} 个",
                dir.display()
            ),
        );
    }

    fn handle_drops(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if dropped.is_empty() {
            return;
        }
        let mut single: Vec<PathBuf> = Vec::new();
        for d in dropped {
            if d.is_file() {
                self.log(
                    LogLevel::Warn,
                    "拖拽",
                    format!("{} 不是目录，已忽略", d.display()),
                );
                continue;
            }
            if is_repo(&d) {
                single.push(d);
            } else {
                self.scan_dir(d);
            }
        }
        if !single.is_empty() {
            let total = single.len();
            let (added, skipped) = self.add_found(single);
            self.log(
                LogLevel::Ok,
                "拖拽",
                format!("拖入 {total} 个仓库：新增 {added} 个，跳过已存在 {skipped} 个"),
            );
        }
    }

    fn remove(&mut self, id: u64) {
        {
            let mut s = self.shared.lock().unwrap();
            s.projects.retain(|p| p.id != id);
        }
        if self.selected == Some(id) {
            self.selected = None;
        }
        self.save_now();
    }

    fn push_settings(&mut self) {
        {
            let mut s = self.shared.lock().unwrap();
            s.settings = self.draft.clone();
        }
        self.save_now();
        let _ = self.tx.send(Cmd::Reschedule);
    }

    fn show_main(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn pump(&mut self, ctx: &egui::Context) {
        if self
            .show_request
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            self.show_main(ctx);
        }

        if !self.inited {
            self.inited = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
            let (count, local) = {
                let s = self.shared.lock().unwrap();
                (
                    s.projects.len(),
                    s.projects.iter().filter(|p| p.has_local()).count(),
                )
            };
            self.log(
                LogLevel::Info,
                "系统",
                format!("已加载 {count} 个项目（本地 {local} 个）"),
            );
            if self.draft.check_on_start {
                let _ = self.tx.send(Cmd::CheckAll);
            }
            if self.pending_hide {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                self.pending_hide = false;
            }
        }

        let pending = { self.shared.lock().unwrap().pending_toast.take() };
        if let Some(t) = pending {
            self.toast = Some(ToastView {
                title: t.title,
                lines: t.lines,
                has_error: t.has_error,
                until: Instant::now() + Duration::from_secs(self.draft.toast_seconds.max(3) as u64),
            });
        }

        if self.quitting {
            self.save_now();
            let _ = self.tx.send(Cmd::Shutdown);
            self.tray = None;
            std::process::exit(0);
        }

        if ctx.input(|i| i.viewport().close_requested()) {
            let can_hide = self.tray.is_some();
            match self.draft.on_close {
                OnClose::Hide if can_hide => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                }
                OnClose::Minimize => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
                _ => {
                    self.save_now();
                    let _ = self.tx.send(Cmd::Shutdown);
                }
            }
        }

        for action in crate::tray::poll() {
            match action {
                crate::tray::Action::Show => self.show_main(ctx),
                crate::tray::Action::CheckNow => {
                    let _ = self.tx.send(Cmd::CheckAll);
                }
                crate::tray::Action::Quit => {
                    self.save_now();
                    let _ = self.tx.send(Cmd::Shutdown);
                    self.tray = None;
                    std::process::exit(0);
                }
            }
        }

        if let Some(t) = &self.toast {
            if Instant::now() > t.until {
                self.toast = None;
            }
        }

        let same = { self.shared.lock().unwrap().settings.clone() };
        if self.draft != same {
            self.push_settings();
        }

        ctx.request_repaint_after(Duration::from_millis(400));
    }
}

impl eframe::App for App {
    /// 隐藏到托盘时 eframe 不跑界面帧，但仍然调用 logic()，托盘菜单就在这里处理
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_drops(&ctx);
        ctx.set_visuals(if self.draft.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        });
        if let Some(m) = ctx.input(|i| i.viewport().monitor_size) {
            self.screen = Some(m);
        }

        let (projects, busy, logs, last_check) = {
            let s = self.shared.lock().unwrap();
            (s.projects.clone(), s.busy, s.logs.clone(), s.last_check_at)
        };

        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add(egui::Image::new(egui::load::SizedTexture::new(
                    self.logo.id(),
                    egui::vec2(22.0, 22.0),
                )));
                ui.heading("GitWatch");
                ui.label(
                    egui::RichText::new("仓库更新监视")
                        .size(12.0)
                        .color(egui::Color32::from_gray(150)),
                );
                ui.separator();
                if ui.button("＋ 添加项目").clicked() {
                    self.show_add = true;
                }
                if ui
                    .add_enabled(!busy, egui::Button::new("立即检查"))
                    .clicked()
                {
                    let _ = self.tx.send(Cmd::CheckAll);
                }
                let update_count = projects
                    .iter()
                    .filter(|p| {
                        p.enabled && matches!(p.state, CheckState::Behind | CheckState::Diverged)
                    })
                    .count();
                if ui
                    .add_enabled(
                        !busy && update_count > 0,
                        egui::Button::new(format!("全部更新 ({update_count})")),
                    )
                    .clicked()
                {
                    for p in projects.iter().filter(|p| {
                        p.enabled && matches!(p.state, CheckState::Behind | CheckState::Diverged)
                    }) {
                        let _ = self.tx.send(Cmd::Update(p.id));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("设置").clicked() {
                        self.show_settings = true;
                    }
                    let mut status = if busy {
                        "正在检查…".to_string()
                    } else {
                        match last_check {
                            None => "尚未检查".to_string(),
                            Some(t) => format!("{} 秒前检查", t.elapsed().as_secs()),
                        }
                    };
                    if self.draft.interval_minutes > 0 {
                        let elapsed = last_check
                            .map(|t| t.elapsed().as_secs() as u32)
                            .unwrap_or(0);
                        let remain = self
                            .draft
                            .interval_minutes
                            .saturating_mul(60)
                            .saturating_sub(elapsed);
                        status.push_str(&format!(" · 约 {} 分后再查", remain / 60));
                    }
                    ui.label(
                        egui::RichText::new(status)
                            .size(12.0)
                            .color(egui::Color32::from_gray(150)),
                    );
                });
            });
            ui.add_space(4.0);
        });

        egui::Panel::left("list")
            .resizable(true)
            .default_size(310.0)
            .show(ui, |ui| {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("＋ 添加").clicked() {
                        self.show_add = true;
                    }
                    if ui.button("扫描目录").clicked() {
                        if let Some(dir) = pick_folder() {
                            self.scan_dir(dir);
                        }
                    }
                });
                ui.label(
                    egui::RichText::new("也可把文件夹直接拖进来")
                        .size(11.0)
                        .color(egui::Color32::from_gray(130)),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.kind_filter, 0, "全部");
                    ui.selectable_value(&mut self.kind_filter, 1, "本地");
                    ui.selectable_value(&mut self.kind_filter, 2, "URL");
                });
                ui.add_space(2.0);
                let w = ui.available_width();
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text("筛选项目…")
                        .desired_width(w),
                );
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let f = self.filter.trim().to_lowercase();
                        let mut shown = 0usize;
                        for p in projects.iter() {
                            if !f.is_empty()
                                && !p.name.to_lowercase().contains(&f)
                                && !p.path.to_lowercase().contains(&f)
                                && !p.url.to_lowercase().contains(&f)
                            {
                                continue;
                            }
                            let is_local = p.has_local();
                            if (self.kind_filter == 1 && !is_local)
                                || (self.kind_filter == 2 && is_local)
                            {
                                continue;
                            }
                            shown += 1;
                            let sel = self.selected == Some(p.id);
                            ui.horizontal(|ui| {
                                let dot = if p.checking {
                                    egui::Color32::from_rgb(122, 170, 247)
                                } else {
                                    p.state.color()
                                };
                                ui.colored_label(dot, "●");
                                ui.vertical(|ui| {
                                    let title = if p.name.is_empty() {
                                        "(未命名)"
                                    } else {
                                        p.name.as_str()
                                    };
                                    ui.horizontal(|ui| {
                                        if ui.selectable_label(sel, title).clicked() {
                                            self.selected = Some(p.id);
                                        }
                                        let kind = p.kind_label();
                                        let (tag, tag_color) = if is_local {
                                            (
                                                format!("本地·{kind}"),
                                                egui::Color32::from_rgb(96, 176, 128),
                                            )
                                        } else if !p.url.is_empty() {
                                            (
                                                format!("URL·{kind}"),
                                                egui::Color32::from_rgb(108, 156, 226),
                                            )
                                        } else {
                                            (
                                                "无效".to_string(),
                                                egui::Color32::from_rgb(200, 120, 120),
                                            )
                                        };
                                        ui.label(
                                            egui::RichText::new(tag).size(9.0).color(tag_color),
                                        );
                                    });
                                    let sub = if !p.last_update.is_empty() {
                                        format!("更新 {}", short_time(&p.last_update))
                                    } else if !p.remote_time.is_empty() {
                                        format!("远程 {}", short_time(&p.remote_time))
                                    } else {
                                        String::new()
                                    };
                                    if !sub.is_empty() {
                                        ui.label(
                                            egui::RichText::new(sub)
                                                .size(10.0)
                                                .color(egui::Color32::from_gray(120)),
                                        );
                                    }
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let (text, color) = if p.checking {
                                            ("正在检查…", egui::Color32::from_rgb(122, 170, 247))
                                        } else {
                                            (p.state.label(), p.state.color())
                                        };
                                        ui.label(egui::RichText::new(text).size(11.0).color(color));
                                    },
                                );
                            });
                        }
                        if shown == 0 {
                            ui.add_space(10.0);
                            ui.label(egui::RichText::new("还没有项目，点“＋ 添加项目”").size(12.0));
                        }
                    });
            });

        egui::Panel::bottom("logs")
            .resizable(true)
            .default_size(190.0)
            .show(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("运行日志").strong());
                    ui.add(
                        egui::TextEdit::singleline(&mut self.log_filter)
                            .hint_text("过滤关键字…")
                            .desired_width(190.0),
                    );
                    if ui.button("复制全部").clicked() {
                        let mut text = String::new();
                        for e in logs.iter() {
                            text.push_str(&format!(
                                "{} [{}] [{}] {}\n",
                                e.ts,
                                e.level.tag(),
                                e.scope,
                                e.msg
                            ));
                        }
                        ui.ctx().copy_text(text);
                    }
                    if ui.button("打开日志文件").clicked() {
                        let _ = open::that(crate::logging::log_file_path());
                    }
                    if ui.button("清空").clicked() {
                        self.shared.lock().unwrap().logs.clear();
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        let f = self.log_filter.trim().to_lowercase();
                        let mut n = 0;
                        for e in logs.iter().rev() {
                            if !f.is_empty()
                                && !e.msg.to_lowercase().contains(&f)
                                && !e.scope.to_lowercase().contains(&f)
                            {
                                continue;
                            }
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    egui::RichText::new(&e.ts)
                                        .size(11.0)
                                        .color(egui::Color32::from_gray(120)),
                                );
                                ui.label(
                                    egui::RichText::new(format!("[{}]", e.scope))
                                        .size(11.0)
                                        .color(egui::Color32::from_gray(150)),
                                );
                                ui.label(
                                    egui::RichText::new(e.level.tag())
                                        .size(11.0)
                                        .color(e.level.color()),
                                );
                                ui.label(egui::RichText::new(&e.msg).size(12.0));
                            });
                            n += 1;
                            if n >= 500 {
                                break;
                            }
                        }
                    });
            });

        if self.last_selected != self.selected {
            self.last_selected = self.selected;
            if let Some(id) = self.selected {
                let _ = self.tx.send(Cmd::LoadLog(id));
            }
        }

        let selected_project = projects
            .iter()
            .find(|p| Some(p.id) == self.selected)
            .cloned();
        egui::CentralPanel::default().show(ui, |ui| {
            match &selected_project {
                None => {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| {
                        ui.label(egui::RichText::new("左侧选择一个项目，或点击“＋ 添加项目”").size(14.0));
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new("支持任意 git 远程地址（GitHub / Gitee / GitLab…），也支持本地已 clone 的目录")
                                .size(12.0)
                                .color(egui::Color32::from_gray(140)),
                        );
                    });
                }
                Some(p) => {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.heading(if p.name.is_empty() { "(未命名)" } else { p.name.as_str() });
                        ui.label(egui::RichText::new(p.state.label()).color(p.state.color()).strong());
                    });
                    ui.add_space(4.0);
                    egui::Grid::new("detail").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                        ui.label("类型");
                        ui.label(if p.has_local() {
                            format!("{} · 本地工作副本", p.kind_label())
                        } else if !p.url.is_empty() {
                            format!("{} · URL 跟踪（未克隆到本地）", p.kind_label())
                        } else {
                            "无效（既无地址也无本地目录）".to_string()
                        });
                        ui.end_row();
                        ui.label("远程地址");
                        ui.label(if p.url.is_empty() { "—" } else { p.url.as_str() });
                        ui.end_row();
                        ui.label("本地目录");
                        ui.label(if p.path.is_empty() { "—（尚未克隆）" } else { p.path.as_str() });
                        ui.end_row();
                        ui.label("分支");
                        ui.label(if p.branch.is_empty() { "自动" } else { p.branch.as_str() });
                        ui.end_row();
                        ui.label("状态");
                        ui.label(format!("{} · 落后 {} / 领先 {}", p.state.label(), p.behind, p.ahead));
                        ui.end_row();
                        ui.label("提交");
                        let lh = short_sha(&p.local_head);
                        let rh = short_sha(&p.remote_head);
                        ui.label(format!(
                            "本地 {}  ←  远程 {}",
                            if lh.is_empty() { "—".to_string() } else { lh },
                            if rh.is_empty() { "—".to_string() } else { rh }
                        ));
                        ui.end_row();
                        ui.label("远程最新提交");
                        ui.label(if p.remote_time.is_empty() {
                            "—".to_string()
                        } else {
                            p.remote_time.clone()
                        });
                        ui.end_row();
                        ui.label("最后更新");
                        ui.label(if p.last_update.is_empty() {
                            "从未".to_string()
                        } else {
                            p.last_update.clone()
                        });
                        ui.end_row();
                        ui.label("最近检查");
                        ui.label(if p.last_check.is_empty() { "从未" } else { p.last_check.as_str() });
                        ui.end_row();
                        if !p.last_error.is_empty() {
                            ui.label("错误");
                            ui.label(egui::RichText::new(&p.last_error).color(egui::Color32::from_rgb(232, 96, 96)));
                            ui.end_row();
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add_enabled(!busy, egui::Button::new("检查此项目")).clicked() {
                            let _ = self.tx.send(Cmd::CheckOne(p.id));
                        }
                        let can_update = p.has_local();
                        if ui
                            .add_enabled(!busy && can_update, egui::Button::new("更新（git pull）"))
                            .clicked()
                        {
                            let _ = self.tx.send(Cmd::Update(p.id));
                        }
                        if ui
                            .add_enabled(!busy && !p.url.is_empty(), egui::Button::new("克隆到本地"))
                            .clicked()
                        {
                            let _ = self.tx.send(Cmd::CloneRemote(p.id));
                        }
                        if ui.add_enabled(can_update, egui::Button::new("打开目录")).clicked() {
                            let _ = open::that(&p.path);
                        }
                        if ui
                            .add_enabled(p.url.starts_with("http"), egui::Button::new("打开网页"))
                            .clicked()
                        {
                            let _ = open::that(&p.url);
                        }
                        if ui.button("移除").clicked() {
                            self.remove(p.id);
                        }
                    });
                    ui.add_space(4.0);
                    let mut enabled = p.enabled;
                    if ui.checkbox(&mut enabled, "参与定时检查").changed() {
                        {
                            let mut s = self.shared.lock().unwrap();
                            if let Some(x) = s.projects.iter_mut().find(|x| x.id == p.id) {
                                x.enabled = enabled;
                            }
                        }
                        self.save_now();
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("最近的提交 / 版本").size(12.0).strong());
                        if ui.button("刷新").clicked() {
                            let _ = self.tx.send(Cmd::LoadLog(p.id));
                        }
                    });
                    egui::ScrollArea::vertical()
                        .id_salt("recent_log")
                        .max_height(170.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if p.recent_log.is_empty() {
                                ui.label(
                                    egui::RichText::new("（加载中或暂无记录）")
                                        .size(11.0)
                                        .color(egui::Color32::from_gray(130)),
                                );
                            } else {
                                for line in p.recent_log.iter() {
                                    ui.label(
                                        egui::RichText::new(line)
                                            .monospace()
                                            .size(11.0)
                                            .color(egui::Color32::from_gray(200)),
                                    );
                                }
                            }
                        });
                    ui.separator();
                    ui.label(egui::RichText::new("该项目最近日志").size(12.0).strong());
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            let mut count = 0;
                            for e in logs.iter().rev() {
                                if e.scope != p.name {
                                    continue;
                                }
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        egui::RichText::new(&e.ts).size(11.0).color(egui::Color32::from_gray(120)),
                                    );
                                    ui.label(egui::RichText::new(e.level.tag()).size(11.0).color(e.level.color()));
                                    ui.label(egui::RichText::new(&e.msg).size(12.0));
                                });
                                count += 1;
                                if count >= 200 {
                                    break;
                                }
                            }
                            if count == 0 {
                                ui.label(
                                    egui::RichText::new("暂无日志").size(12.0).color(egui::Color32::from_gray(130)),
                                );
                            }
                        });
                }
            }
        });

        self.settings_window(&ctx);
        self.add_window(&ctx);
        self.toast_window(&ctx);
    }
}

impl App {
    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut open = true;
        egui::Window::new("设置")
            .open(&mut open)
            .resizable(true)
            .default_width(560.0)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(520.0)
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new("定时检查").strong());
                        egui::Grid::new("s1")
                            .num_columns(2)
                            .spacing([14.0, 8.0])
                            .show(ui, |ui| {
                                ui.label("检查间隔");
                                ui.horizontal(|ui| {
                                    let mut v = self.draft.interval_minutes as i32;
                                    if ui
                                        .add(egui::Slider::new(&mut v, 0..=1440).suffix(" 分钟"))
                                        .changed()
                                    {
                                        self.draft.interval_minutes = v.max(0) as u32;
                                    }
                                    if ui.button("30 分").clicked() {
                                        self.draft.interval_minutes = 30;
                                    }
                                    if ui.button("1 小时").clicked() {
                                        self.draft.interval_minutes = 60;
                                    }
                                    if ui.button("手动").clicked() {
                                        self.draft.interval_minutes = 0;
                                    }
                                });
                                ui.end_row();
                                ui.label("并发数");
                                ui.horizontal(|ui| {
                                    let mut par = self.draft.check_parallelism as i32;
                                    if ui
                                        .add(egui::Slider::new(&mut par, 0..=8).suffix(" 个"))
                                        .changed()
                                    {
                                        self.draft.check_parallelism = par.max(0) as u32;
                                    }
                                    ui.label(
                                        egui::RichText::new("0 = 按 CPU 自动")
                                            .size(11.0)
                                            .color(egui::Color32::from_gray(130)),
                                    );
                                });
                                ui.end_row();
                                ui.label("启动时检查");
                                ui.checkbox(&mut self.draft.check_on_start, "启动后立即检查一次");
                                ui.end_row();
                                ui.label("开机自启");
                                let mut autostart = self.draft.autostart;
                                if ui
                                    .checkbox(&mut autostart, "随 Windows 开机启动（后台运行）")
                                    .changed()
                                {
                                    self.draft.autostart = autostart;
                                    match crate::autostart::apply(autostart) {
                                        Ok(_) => self.log(
                                            LogLevel::Ok,
                                            "设置",
                                            if autostart {
                                                "已启用开机自启"
                                            } else {
                                                "已关闭开机自启"
                                            },
                                        ),
                                        Err(e) => self.log(LogLevel::Error, "设置", e),
                                    }
                                }
                                ui.end_row();
                                ui.label("关闭窗口时");
                                egui::ComboBox::from_label("")
                                    .selected_text(self.draft.on_close.label())
                                    .show_ui(ui, |ui| {
                                        for v in [OnClose::Hide, OnClose::Minimize, OnClose::Exit] {
                                            ui.selectable_value(
                                                &mut self.draft.on_close,
                                                v,
                                                v.label(),
                                            );
                                        }
                                    });
                                ui.end_row();
                            });

                        ui.add_space(8.0);
                        ui.label(egui::RichText::new("通知").strong());
                        egui::Grid::new("s2")
                            .num_columns(2)
                            .spacing([14.0, 8.0])
                            .show(ui, |ui| {
                                ui.label("启用弹窗");
                                ui.checkbox(
                                    &mut self.draft.toast_enabled,
                                    "有更新时在屏幕角落弹出提醒",
                                );
                                ui.end_row();
                                ui.label("显示时长");
                                let mut secs = self.draft.toast_seconds as i32;
                                if ui
                                    .add(egui::Slider::new(&mut secs, 3..=120).suffix(" 秒"))
                                    .changed()
                                {
                                    self.draft.toast_seconds = secs.max(3) as u32;
                                }
                                ui.end_row();
                                ui.label("弹窗位置");
                                egui::ComboBox::from_label("")
                                    .selected_text(self.draft.toast_corner.label())
                                    .show_ui(ui, |ui| {
                                        for v in [
                                            Corner::BottomRight,
                                            Corner::BottomLeft,
                                            Corner::TopRight,
                                            Corner::TopLeft,
                                        ] {
                                            ui.selectable_value(
                                                &mut self.draft.toast_corner,
                                                v,
                                                v.label(),
                                            );
                                        }
                                    });
                                ui.end_row();
                                ui.label("弹窗宽度");
                                ui.add(
                                    egui::Slider::new(&mut self.draft.toast_width, 260.0..=760.0)
                                        .suffix(" px"),
                                );
                                ui.end_row();
                                ui.label("最多列出");
                                let mut n = self.draft.toast_max_items as i32;
                                if ui
                                    .add(egui::Slider::new(&mut n, 1..=20).suffix(" 项"))
                                    .changed()
                                {
                                    self.draft.toast_max_items = n.max(1) as usize;
                                }
                                ui.end_row();
                                ui.label("测试弹窗");
                                if ui.button("弹一个测试通知").clicked() {
                                    self.toast = Some(ToastView {
                                        title: "测试通知 · 样式预览".into(),
                                        lines: vec![
                                            "这是一个示例提醒".into(),
                                            "project-x · 落后 3 个提交".into(),
                                        ],
                                        has_error: false,
                                        until: Instant::now()
                                            + Duration::from_secs(
                                                self.draft.toast_seconds.max(3) as u64
                                            ),
                                    });
                                }
                                ui.end_row();
                            });

                        ui.add_space(8.0);
                        ui.label(egui::RichText::new("Git 行为").strong());
                        egui::Grid::new("s3")
                            .num_columns(2)
                            .spacing([14.0, 8.0])
                            .show(ui, |ui| {
                                ui.label("更新方式");
                                egui::ComboBox::from_label("")
                                    .selected_text(self.draft.pull_mode.label())
                                    .show_ui(ui, |ui| {
                                        for v in [
                                            PullMode::FastForward,
                                            PullMode::Rebase,
                                            PullMode::Merge,
                                        ] {
                                            ui.selectable_value(
                                                &mut self.draft.pull_mode,
                                                v,
                                                v.label(),
                                            );
                                        }
                                    });
                                ui.end_row();
                                ui.label("fetch 额外参数");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.draft.fetch_extra_args)
                                        .desired_width(220.0),
                                );
                                ui.end_row();
                                ui.label("忽略 git 代理");
                                ui.checkbox(
                                    &mut self.draft.bypass_proxy,
                                    "跳过 http.proxy（失效代理会导致 fetch 失败）",
                                );
                                ui.end_row();
                                ui.label("镜像前缀");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.draft.mirror_prefix)
                                        .hint_text("例如 https://gh-proxy.com/")
                                        .desired_width(280.0),
                                );
                                ui.end_row();
                                ui.label("命令超时");
                                let mut t = self.draft.git_timeout_secs as i32;
                                if ui
                                    .add(egui::Slider::new(&mut t, 15..=1800).suffix(" 秒"))
                                    .changed()
                                {
                                    self.draft.git_timeout_secs = t.max(15) as u64;
                                }
                                ui.end_row();
                                ui.label("克隆目录");
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.draft.repos_dir)
                                            .desired_width(250.0),
                                    );
                                    if ui.button("默认").clicked() {
                                        self.draft.repos_dir = config::default_repos_dir()
                                            .to_string_lossy()
                                            .to_string();
                                    }
                                    if ui.button("打开").clicked() {
                                        let _ = open::that(&self.draft.repos_dir);
                                    }
                                });
                                ui.end_row();
                                ui.label("扫描深度");
                                let mut scan_depth = self.draft.scan_depth as i32;
                                if ui
                                    .add(egui::Slider::new(&mut scan_depth, 1..=6).suffix(" 层"))
                                    .changed()
                                {
                                    self.draft.scan_depth = scan_depth.max(1) as u32;
                                }
                                ui.end_row();
                                ui.label("添加时克隆");
                                ui.checkbox(
                                    &mut self.draft.auto_clone_on_add,
                                    "添加 URL 时立即克隆到本地",
                                );
                                ui.end_row();
                            });

                        ui.add_space(8.0);
                        ui.label(egui::RichText::new("外观与数据").strong());
                        egui::Grid::new("s4")
                            .num_columns(2)
                            .spacing([14.0, 8.0])
                            .show(ui, |ui| {
                                ui.label("主题");
                                ui.horizontal(|ui| {
                                    ui.selectable_value(&mut self.draft.dark, true, "深色");
                                    ui.selectable_value(&mut self.draft.dark, false, "浅色");
                                });
                                ui.end_row();
                                ui.label("中文字体");
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.draft.font_path)
                                            .hint_text("留空自动探测 (simhei/msyh…)")
                                            .desired_width(260.0),
                                    );
                                    if ui.button("重新加载").clicked() {
                                        let p = self.draft.font_path.clone();
                                        install_fonts(ctx, &p);
                                    }
                                });
                                ui.end_row();
                                ui.label("日志上限");
                                let mut n = self.draft.max_logs as i32;
                                if ui
                                    .add(egui::Slider::new(&mut n, 200..=20000).suffix(" 条"))
                                    .changed()
                                {
                                    self.draft.max_logs = n.max(200) as usize;
                                }
                                ui.end_row();
                                ui.label("配置文件");
                                ui.horizontal(|ui| {
                                    ui.label(config::config_path().to_string_lossy().to_string());
                                    if ui.button("打开目录").clicked() {
                                        let _ = open::that(config::data_dir());
                                    }
                                });
                                ui.end_row();
                            });
                        ui.add_space(8.0);
                        ui.label(
                            egui::RichText::new(format!("git: {}", self.git_ver))
                                .size(11.0)
                                .color(egui::Color32::from_gray(140)),
                        );
                    });
            });
        if !open {
            self.show_settings = false;
        }
    }

    fn add_window(&mut self, ctx: &egui::Context) {
        if !self.show_add {
            return;
        }
        let mut open = true;
        let mut do_add = false;
        egui::Window::new("添加项目")
            .open(&mut open)
            .resizable(false)
            .default_width(520.0)
            .show(ctx, |ui| {
                ui.label("填入 git 仓库地址，或本地已 clone 的目录路径：");
                ui.add(
                    egui::TextEdit::singleline(&mut self.add_input)
                        .hint_text("https://github.com/owner/repo  或  D:\\code\\repo")
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(6.0);
                egui::Grid::new("addgrid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("类型");
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.add_kind, 0, "自动");
                            ui.selectable_value(&mut self.add_kind, 1, "Git");
                            ui.selectable_value(&mut self.add_kind, 2, "SVN");
                        });
                        ui.end_row();
                        ui.label("显示名称");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.add_name)
                                .hint_text("留空自动取名")
                                .desired_width(300.0),
                        );
                        ui.end_row();
                        ui.label("跟踪分支");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.add_branch)
                                .hint_text("留空 = 自动（当前分支 / 远程默认分支）")
                                .desired_width(300.0),
                        );
                        ui.end_row();
                        ui.label("克隆");
                        ui.checkbox(&mut self.add_clone, "如果是 URL，添加后立即克隆到本地");
                        ui.end_row();
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("添加").clicked() {
                        do_add = true;
                    }
                    if ui.button("取消").clicked() {
                        self.show_add = false;
                    }
                });
            });
        if do_add {
            let v = self.add_input.trim().to_string();
            if v.is_empty() {
                self.log(LogLevel::Warn, "添加", "请先填入地址或路径");
            } else if v.starts_with("http://")
                || v.starts_with("https://")
                || v.starts_with("git@")
                || v.starts_with("ssh://")
                || v.starts_with("svn://")
                || v.starts_with("svn+ssh://")
            {
                let name = self.add_name.clone();
                let branch = self.add_branch.clone();
                let clone_now = self.add_clone || self.draft.auto_clone_on_add;
                self.add_remote(v, name, branch, clone_now);
                self.add_input.clear();
                self.add_name.clear();
                self.add_branch.clear();
                self.show_add = false;
            } else {
                self.add_local(v);
                self.add_input.clear();
                self.add_name.clear();
                self.show_add = false;
            }
        }
        if !open {
            self.show_add = false;
        }
    }

    fn toast_window(&mut self, ctx: &egui::Context) {
        let Some(toast) = &self.toast else { return };
        if Instant::now() > toast.until || !self.draft.toast_enabled {
            return;
        }
        let screen = self.screen.unwrap_or(egui::vec2(1920.0, 1080.0));
        let width = self.draft.toast_width.clamp(260.0, 760.0);
        let pad = 14.0;
        let line_h = 21.0;
        let n_lines = toast.lines.len().max(1) as f32;
        let height = pad * 2.0 + 24.0 + 8.0 + n_lines * line_h + 10.0 + 28.0;
        let margin = 16.0;
        let taskbar = 56.0;
        let corner = self.draft.toast_corner;
        let pos = toast_pos(corner, screen, width, height, margin, taskbar);
        let (bg, accent) = if toast.has_error {
            (
                egui::Color32::from_rgb(46, 30, 32),
                egui::Color32::from_rgb(206, 78, 78),
            )
        } else {
            (
                egui::Color32::from_rgb(28, 34, 44),
                egui::Color32::from_rgb(74, 150, 240),
            )
        };
        let mut act_close = false;
        let mut act_open = false;
        let title = toast.title.clone();
        let lines = toast.lines.clone();
        let viewport_id = egui::ViewportId::from_hash_of("gitwatch_toast");
        let builder = egui::ViewportBuilder::default()
            .with_title("GitWatch")
            .with_inner_size([width, height])
            .with_position(pos)
            .with_decorations(false)
            .with_resizable(false)
            .with_always_on_top()
            .with_taskbar(false);
        let mut content_h = 0.0f32;
        ctx.show_viewport_immediate(viewport_id, builder, |ui, _class| {
            egui::Frame::NONE
                .fill(bg)
                .inner_margin(egui::Margin::same(pad as i8))
                .corner_radius(egui::CornerRadius::same(10))
                .stroke(egui::Stroke::new(1.0, accent))
                .show(ui, |ui| {
                    ui.set_width(width - pad * 2.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("GitWatch")
                                .size(11.0)
                                .color(egui::Color32::from_gray(140)),
                        );
                        ui.label(
                            egui::RichText::new(&title)
                                .size(15.0)
                                .strong()
                                .color(egui::Color32::from_rgb(250, 200, 110)),
                        );
                    });
                    ui.add_space(4.0);
                    for line in lines.iter() {
                        ui.label(egui::RichText::new(line).size(13.0));
                    }
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("打开主界面").clicked() {
                            act_open = true;
                        }
                        if ui.button("知道了").clicked() {
                            act_close = true;
                        }
                    });
                    content_h = ui.min_rect().height();
                });
            let want = (content_h + pad * 2.0 + 2.0).ceil();
            if (want - height).abs() > 2.0 {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(width, want)));
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::OuterPosition(toast_pos(
                        corner, screen, width, want, margin, taskbar,
                    )));
            }
        });
        if act_open {
            self.show_main(ctx);
            self.toast = None;
        } else if act_close {
            self.toast = None;
        }
    }
}

fn toast_pos(
    corner: Corner,
    screen: egui::Vec2,
    width: f32,
    height: f32,
    margin: f32,
    taskbar: f32,
) -> egui::Pos2 {
    match corner {
        Corner::BottomRight => egui::pos2(
            screen.x - width - margin,
            screen.y - height - margin - taskbar,
        ),
        Corner::BottomLeft => egui::pos2(margin, screen.y - height - margin - taskbar),
        Corner::TopRight => egui::pos2(screen.x - width - margin, margin + 40.0),
        Corner::TopLeft => egui::pos2(margin, margin + 40.0),
    }
}
