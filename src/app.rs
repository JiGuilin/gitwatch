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
    scroll_selected: bool,
    filter: String,
    /// 日志面板的快照，只在有新日志时重建
    logs_cache: Vec<LogEntry>,
    logs_seq: u64,
    /// 当前选中的标签（空 = 不限）
    tag_filter: String,
    kind_filter: u8,
    last_selected: Option<u64>,
    log_filter: String,
    show_add: bool,
    add_focus: bool,
    add_error: String,
    show_settings: bool,
    settings_tab: u8,
    detail_tab: u8,
    confirm_delete: Option<u64>,
    delete_ack: bool,
    confirm_reset: Option<u64>,
    reset_ack: bool,
    log_level: u8,
    state_filter: u8,
    multi: Vec<u64>,
    confirm_batch_delete: bool,
    batch_delete_ack: bool,
    show_releases: bool,
    show_project_releases: bool,
    focus_filter: bool,
    meta_edit: Option<(u64, String, String)>,
    meta_focus: bool,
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

#[cfg(windows)]
fn pick_folder() -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    let script = "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description = '选择要扫描的目录'; $d.ShowNewFolderButton = $false; if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $d.SelectedPath }";
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-STA", "-Command", script])
        .creation_flags(0x0800_0000)
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(PathBuf::from(s))
    }
}

#[cfg(not(windows))]
fn pick_folder() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn pick_file(title: &str) -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Title = '{title}'; $d.Filter = 'JSON (*.json)|*.json|所有文件 (*.*)|*.*'; if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ Write-Output $d.FileName }}"
    );
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-STA", "-Command", &script])
        .creation_flags(0x0800_0000)
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(PathBuf::from(s))
    }
}

#[cfg(not(windows))]
fn pick_file(_title: &str) -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn pick_save_path(title: &str, default_name: &str) -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.SaveFileDialog; $d.Title = '{title}'; $d.Filter = 'JSON (*.json)|*.json'; $d.FileName = '{default_name}'; if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ Write-Output $d.FileName }}"
    );
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-STA", "-Command", &script])
        .creation_flags(0x0800_0000)
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(PathBuf::from(s))
    }
}

#[cfg(not(windows))]
fn pick_save_path(_title: &str, _default_name: &str) -> Option<PathBuf> {
    None
}

fn norm_path(p: &str) -> String {
    p.trim()
        .trim_end_matches(['\\', '/'])
        .replace('/', "\\")
        .to_lowercase()
}

/// Argus 风格的浅色/深色配色，尽量压低饱和度，把颜色留给状态。
#[derive(Clone, Copy)]
struct ArgusPalette {
    window: egui::Color32,
    panel: egui::Color32,
    surface: egui::Color32,
    input: egui::Color32,
    hover: egui::Color32,
    selected: egui::Color32,
    border: egui::Color32,
    border_strong: egui::Color32,
    control_border: egui::Color32,
    text: egui::Color32,
    secondary: egui::Color32,
    muted: egui::Color32,
    accent: egui::Color32,
    success: egui::Color32,
    warn: egui::Color32,
    danger: egui::Color32,
    star: egui::Color32,
    on_filled: egui::Color32,
}

fn palette_for(dark: bool) -> ArgusPalette {
    if dark {
        ArgusPalette {
            window: egui::Color32::from_rgb(24, 25, 28),
            panel: egui::Color32::from_rgb(29, 30, 34),
            surface: egui::Color32::from_rgb(35, 37, 42),
            input: egui::Color32::from_rgb(31, 33, 38),
            hover: egui::Color32::from_rgb(45, 47, 53),
            selected: egui::Color32::from_rgb(31, 57, 82),
            border: egui::Color32::from_rgb(61, 64, 72),
            border_strong: egui::Color32::from_rgb(86, 90, 101),
            control_border: egui::Color32::from_rgb(118, 125, 140),
            text: egui::Color32::from_rgb(244, 245, 247),
            secondary: egui::Color32::from_rgb(202, 206, 216),
            muted: egui::Color32::from_rgb(156, 162, 176),
            accent: egui::Color32::from_rgb(76, 194, 255),
            success: egui::Color32::from_rgb(76, 195, 138),
            warn: egui::Color32::from_rgb(240, 161, 74),
            danger: egui::Color32::from_rgb(239, 107, 107),
            star: egui::Color32::from_rgb(230, 180, 70),
            on_filled: egui::Color32::from_rgb(12, 17, 24),
        }
    } else {
        ArgusPalette {
            window: egui::Color32::from_rgb(243, 243, 243),
            panel: egui::Color32::from_rgb(247, 247, 248),
            surface: egui::Color32::from_rgb(255, 255, 255),
            input: egui::Color32::from_rgb(255, 255, 255),
            hover: egui::Color32::from_rgb(235, 235, 237),
            selected: egui::Color32::from_rgb(227, 239, 251),
            border: egui::Color32::from_rgb(219, 220, 224),
            border_strong: egui::Color32::from_rgb(192, 195, 203),
            control_border: egui::Color32::from_rgb(133, 139, 151),
            text: egui::Color32::from_rgb(15, 17, 22),
            secondary: egui::Color32::from_rgb(55, 61, 74),
            muted: egui::Color32::from_rgb(83, 90, 105),
            accent: egui::Color32::from_rgb(31, 111, 196),
            success: egui::Color32::from_rgb(21, 122, 67),
            warn: egui::Color32::from_rgb(179, 74, 18),
            danger: egui::Color32::from_rgb(185, 56, 56),
            star: egui::Color32::from_rgb(138, 99, 18),
            on_filled: egui::Color32::WHITE,
        }
    }
}

fn apply_argus_style(ctx: &egui::Context, dark: bool) -> ArgusPalette {
    let pal = palette_for(dark);
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = pal.panel;
    visuals.window_fill = pal.surface;
    visuals.window_stroke = egui::Stroke::new(1.0, pal.border);
    visuals.window_corner_radius = egui::CornerRadius::same(10);
    visuals.menu_corner_radius = egui::CornerRadius::same(8);
    visuals.extreme_bg_color = pal.input;
    visuals.faint_bg_color = pal.panel;
    visuals.text_edit_bg_color = Some(pal.input);
    visuals.override_text_color = Some(pal.text);
    visuals.weak_text_color = Some(pal.muted);
    visuals.hyperlink_color = pal.accent;
    visuals.warn_fg_color = pal.warn;
    visuals.error_fg_color = pal.danger;
    visuals.selection.bg_fill = pal.selected;
    visuals.selection.stroke = egui::Stroke::new(1.0, pal.accent);
    visuals.widgets.noninteractive.bg_fill = pal.surface;
    visuals.widgets.noninteractive.weak_bg_fill = pal.surface;
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, pal.border);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, pal.text);
    visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(8);
    visuals.widgets.inactive.bg_fill = pal.border;
    visuals.widgets.inactive.weak_bg_fill = pal.surface;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, pal.control_border);
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, pal.text);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.hovered.bg_fill = pal.border_strong;
    visuals.widgets.hovered.weak_bg_fill = pal.hover;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, pal.control_border);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0, pal.text);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.active.bg_fill = pal.border_strong;
    visuals.widgets.active.weak_bg_fill = pal.selected;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0, pal.accent);
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0, pal.text);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.open.bg_fill = pal.border;
    visuals.widgets.open.weak_bg_fill = pal.hover;
    visuals.widgets.open.bg_stroke = egui::Stroke::new(1.0, pal.accent);
    visuals.widgets.open.fg_stroke = egui::Stroke::new(1.0, pal.text);
    visuals.widgets.open.corner_radius = egui::CornerRadius::same(6);
    visuals.disabled_alpha = 0.6;
    visuals.slider_trailing_fill = true;
    ctx.set_visuals(visuals);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8.0, 4.0);
        style.spacing.button_padding = egui::vec2(8.0, 3.0);
        style.spacing.interact_size.y = 24.0;
        style.spacing.slider_width = 140.0;
        style.spacing.scroll.bar_width = 8.0;
    });
    pal
}

fn argus_tab(ui: &mut egui::Ui, label: &str, selected: bool, pal: &ArgusPalette) -> egui::Response {
    let resp = ui.add(egui::Button::new(argus_tab_text(label, selected, pal)).frame(false));
    paint_argus_tab(ui, &resp, selected, pal);
    resp
}

fn argus_tab_text(label: &str, selected: bool, pal: &ArgusPalette) -> egui::RichText {
    let mut text = egui::RichText::new(label).size(13.0).color(if selected {
        pal.accent
    } else {
        pal.secondary
    });
    if selected {
        text = text.strong();
    }
    text
}

fn argus_tab_fixed(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
    pal: &ArgusPalette,
    width: f32,
) -> egui::Response {
    let h = ui.spacing().interact_size.y.max(24.0);
    let resp = ui.add_sized(
        egui::vec2(width, h),
        egui::Button::new(argus_tab_text(label, selected, pal)).frame(false),
    );
    paint_argus_tab(ui, &resp, selected, pal);
    resp
}

fn paint_argus_tab(ui: &mut egui::Ui, resp: &egui::Response, selected: bool, pal: &ArgusPalette) {
    if selected {
        let r = resp.rect;
        ui.painter().rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(r.left() + 3.0, r.bottom() - 2.0),
                egui::pos2(r.right() - 3.0, r.bottom()),
            ),
            1.0,
            pal.accent,
        );
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(
            resp.rect.expand(2.0),
            egui::CornerRadius::same(4),
            egui::Stroke::new(1.0, pal.accent),
            egui::StrokeKind::Inside,
        );
    }
}

fn status_pill_width(ui: &mut egui::Ui, text: &str) -> f32 {
    30.0 + text_width(ui, text, 12.0)
}

fn status_pill(
    ui: &mut egui::Ui,
    pal: &ArgusPalette,
    text: &str,
    color: egui::Color32,
) -> egui::Response {
    let h = 24.0;
    let w = status_pill_width(ui, text);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, egui::CornerRadius::same(10), pal.surface);
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(10),
        egui::Stroke::new(1.0, pal.border),
        egui::StrokeKind::Inside,
    );
    let cy = rect.center().y;
    painter.circle_filled(egui::pos2(rect.left() + 8.0 + 3.5, cy), 3.5, color);
    painter.text(
        egui::pos2(rect.left() + 8.0 + 7.0 + 6.0, cy),
        egui::Align2::LEFT_CENTER,
        text,
        egui::FontId::proportional(12.0),
        pal.text,
    );
    resp
}

fn project_status_icon(ui: &mut egui::Ui, state: CheckState, checking: bool, pal: &ArgusPalette) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
    if checking {
        ui.put(rect, egui::Spinner::new().size(13.0).color(pal.accent));
        return;
    }
    let color = state.color();
    let c = rect.center();
    let tile = egui::Rect::from_center_size(c, egui::vec2(14.0, 14.0));
    let painter = ui.painter();
    let alpha = if ui.visuals().dark_mode { 44 } else { 28 };
    let bg = egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha);
    painter.rect_filled(tile, 4, bg);
    let stroke = egui::Stroke::new(1.6, color);
    match state {
        CheckState::UpToDate => {
            painter.add(egui::Shape::line(
                vec![
                    egui::pos2(c.x - 3.2, c.y + 0.2),
                    egui::pos2(c.x - 1.0, c.y + 2.4),
                    egui::pos2(c.x + 3.4, c.y - 2.6),
                ],
                stroke,
            ));
        }
        CheckState::Behind => {
            painter.line_segment(
                [egui::pos2(c.x, c.y - 3.2), egui::pos2(c.x, c.y + 2.8)],
                stroke,
            );
            painter.add(egui::Shape::line(
                vec![
                    egui::pos2(c.x - 2.6, c.y + 0.8),
                    egui::pos2(c.x, c.y + 3.4),
                    egui::pos2(c.x + 2.6, c.y + 0.8),
                ],
                stroke,
            ));
        }
        CheckState::Ahead => {
            painter.line_segment(
                [egui::pos2(c.x, c.y + 3.2), egui::pos2(c.x, c.y - 2.8)],
                stroke,
            );
            painter.add(egui::Shape::line(
                vec![
                    egui::pos2(c.x - 2.6, c.y - 0.8),
                    egui::pos2(c.x, c.y - 3.4),
                    egui::pos2(c.x + 2.6, c.y - 0.8),
                ],
                stroke,
            ));
        }
        CheckState::Error => {
            painter.line_segment(
                [egui::pos2(c.x, c.y - 3.2), egui::pos2(c.x, c.y + 0.8)],
                stroke,
            );
            painter.circle_filled(egui::pos2(c.x, c.y + 3.0), 1.3, color);
        }
        CheckState::Diverged => {
            painter.circle_filled(c, 2.8, color);
        }
        _ => {
            painter.line_segment(
                [egui::pos2(c.x - 3.2, c.y), egui::pos2(c.x + 3.2, c.y)],
                stroke,
            );
        }
    }
}

fn argus_card(ui: &mut egui::Ui, pal: &ArgusPalette, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(pal.surface)
        .stroke(egui::Stroke::new(1.0, pal.border))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::same(10))
        .show(ui, add);
}

fn kv_label(ui: &mut egui::Ui, pal: &ArgusPalette, text: &str) {
    ui.label(egui::RichText::new(text).size(12.0).color(pal.muted));
}

fn kv_value(ui: &mut egui::Ui, pal: &ArgusPalette, text: impl Into<String>) {
    ui.label(egui::RichText::new(text.into()).size(13.0).color(pal.text));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DetailField {
    Type,
    Url,
    Star,
    Path,
    Branch,
    Schedule,
    Meta,
    Releases,
    BehindAhead,
    Divergence,
    Commits,
    RemoteCommit,
    LastUpdate,
    LastCheck,
    Error,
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
        let star_limit = worker::star_limit_from_epoch(cfg.star_rate_limited_until);
        let shared: worker::Store = Arc::new(Mutex::new(Shared {
            settings: cfg.settings,
            projects: cfg.projects,
            logs: Vec::new(),
            pending_toast: None,
            busy: false,
            busy_count: 0,
            last_check_at: None,
            stars_progress: None,
            check_progress: None,
            check_stage: String::new(),
            next_check_at: None,
            star_rate_limited_until: star_limit,
            logs_seq: 0,
            translations: Default::default(),
            translating: Default::default(),
            releases: Vec::new(),
            releases_error: String::new(),
            release_errors: Default::default(),
        }));
        let store_for_save = shared.clone();
        let saver: worker::Saver = Arc::new(move || {
            let (settings, projects, star_rate_limited_until) = {
                let s = store_for_save.lock().unwrap();
                (
                    s.settings.clone(),
                    s.projects.clone(),
                    worker::star_limit_epoch(&s),
                )
            };
            let next_id = projects.iter().map(|p| p.id).max().unwrap_or(0) + 1;
            let _ = config::save(&config::Config {
                settings,
                projects,
                next_id,
                star_rate_limited_until,
            });
        });
        let tx = worker::spawn(shared.clone(), cc.egui_ctx.clone(), saver);

        let tray = crate::tray::Tray::new();
        crate::tray::install_waker(cc.egui_ctx.clone());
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
                    use std::io::{Read, Write};
                    let mut buf = [0u8; 32];
                    let _ = stream.read(&mut buf);
                    // 报一下身份，好让新实例确认占着端口的是 GitWatch 而不是别的程序
                    let _ = stream.write_all(b"gitwatch\n");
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
            scroll_selected: true,
            filter: String::new(),
            logs_cache: Vec::new(),
            logs_seq: u64::MAX,
            tag_filter: String::new(),
            kind_filter: 0,
            last_selected: None,
            log_filter: String::new(),
            show_add: false,
            add_focus: false,
            add_error: String::new(),
            show_settings: false,
            settings_tab: 0,
            detail_tab: 0,
            confirm_delete: None,
            delete_ack: false,
            confirm_reset: None,
            reset_ack: false,
            log_level: 0,
            state_filter: 0,
            multi: Vec::new(),
            confirm_batch_delete: false,
            batch_delete_ack: false,
            show_releases: false,
            show_project_releases: false,
            focus_filter: false,
            meta_edit: None,
            meta_focus: false,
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
            let svn_ver = crate::svn::version();
            let msg = if svn_ver.is_empty() {
                format!("GitWatch 启动 · {}", app.git_ver)
            } else {
                format!("GitWatch 启动 · {} · {}", app.git_ver, svn_ver)
            };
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
        let (settings, projects, star_rate_limited_until) = {
            let s = self.shared.lock().unwrap();
            (
                s.settings.clone(),
                s.projects.clone(),
                worker::star_limit_epoch(&s),
            )
        };
        let next_id = projects.iter().map(|p| p.id).max().unwrap_or(0) + 1;
        let _ = config::save(&config::Config {
            settings,
            projects,
            next_id,
            star_rate_limited_until,
        });
    }

    fn add_local(&mut self, path: String) {
        let p = PathBuf::from(&path);
        if !is_repo(&p) {
            self.log(
                LogLevel::Error,
                "添加",
                format!("{path} 不是 Git/SVN 仓库（缺少 .git 或 .svn 目录）"),
            );
            return;
        }
        let mut proj = Project {
            path: path.clone(),
            name: derive_name_from_path(&path),
            kind: crate::model::detect_kind(&p),
            ..Default::default()
        };
        proj.refresh_local();
        let id = {
            let mut s = self.shared.lock().unwrap();
            let id = s.projects.iter().map(|p| p.id).max().unwrap_or(0) + 1;
            proj.id = id;
            s.projects.push(proj);
            id
        };
        self.selected = Some(id);
        self.scroll_selected = true;
        self.save_now();
        self.send_action(Cmd::CheckOne(id));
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
        proj.refresh_local();
        let id = {
            let mut s = self.shared.lock().unwrap();
            let id = s.projects.iter().map(|p| p.id).max().unwrap_or(0) + 1;
            proj.id = id;
            s.projects.push(proj);
            id
        };
        self.selected = Some(id);
        self.scroll_selected = true;
        self.save_now();
        if clone_now {
            self.send_action(Cmd::CloneRemote(id));
        } else {
            self.send_action(Cmd::CheckOne(id));
        }
    }

    /// 把找到的仓库批量加入列表，返回 (新增, 跳过)
    fn add_found(&mut self, found: Vec<PathBuf>) -> (usize, usize) {
        let mut added = 0usize;
        let mut skipped = 0usize;
        let mut new_ids: Vec<u64> = Vec::new();
        {
            let mut s = self.shared.lock().unwrap();
            let mut next = s.projects.iter().map(|p| p.id).max().unwrap_or(0) + 1;
            let existing: Vec<String> = s.projects.iter().map(|p| norm_path(&p.path)).collect();
            for d in found {
                let key = norm_path(&d.to_string_lossy());
                if existing.contains(&key) {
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
                proj.refresh_local();
                new_ids.push(proj.id);
                s.projects.push(proj);
                added += 1;
            }
        }
        if added > 0 {
            self.save_now();
            // 只查刚加进来的这些；查全部是浪费，用户只是加了新项目
            for id in new_ids {
                self.send_action(Cmd::CheckOne(id));
            }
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

    /// 列表可见性：关键字 + 类型 + 状态。点击时的范围选择也走这套规则
    /// 筛选项文字：标签保持正常字号，数量用更小、更淡的字贴在后面
    /// 返回 LayoutJob 是为了让同一段文字里出现两种字号，普通 RichText 做不到。
    fn detail_field(
        &mut self,
        ui: &mut egui::Ui,
        pal: &ArgusPalette,
        p: &Project,
        busy: bool,
        field: DetailField,
        field_w: f32,
    ) {
        let label = match field {
            DetailField::Type => "类型",
            DetailField::Url => "远程地址",
            DetailField::Star => "Star",
            DetailField::Path => "本地目录",
            DetailField::Branch => "分支",
            DetailField::Schedule => "定时检查",
            DetailField::Meta => "标签 / 备注",
            DetailField::Releases => "发布版本",
            DetailField::BehindAhead => "落后 / 领先",
            DetailField::Divergence => "分叉处置",
            DetailField::Commits => "提交",
            DetailField::RemoteCommit => "远程最新提交",
            DetailField::LastUpdate => "最后更新",
            DetailField::LastCheck => "最近检查",
            DetailField::Error => "错误",
        };
        ui.allocate_ui_with_layout(
            egui::vec2(field_w, 24.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(field_w);
                ui.spacing_mut().item_spacing.x = 14.0;
                ui.allocate_ui_with_layout(
                    egui::vec2(78.0, 24.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_width(78.0);
                        kv_label(ui, pal, label);
                    },
                );
                match field {
                    DetailField::Type => kv_value(
                        ui,
                        pal,
                        if p.local_ok {
                            format!("{} · 本地工作副本", p.kind_label())
                        } else if !p.url.is_empty() {
                            format!("{} · URL 跟踪（未克隆到本地）", p.kind_label())
                        } else {
                            "无效（既无地址也无本地目录）".to_string()
                        },
                    ),
                    DetailField::Url => {
                        kv_value(ui, pal, if p.url.is_empty() { "—" } else { p.url.as_str() });
                    }
                    DetailField::Star => {
                        ui.horizontal_wrapped(|ui| {
                            if p.stars > 0 {
                                ui.label(
                                    egui::RichText::new(format!("★ {}", fmt_stars(p.stars)))
                                        .strong()
                                        .size(13.0)
                                        .color(pal.star),
                                )
                                .on_hover_text(format!(
                                    "{} 个 Star（{}）",
                                    p.stars,
                                    fmt_stars(p.stars)
                                ));
                            } else {
                                ui.label(egui::RichText::new("—").color(pal.muted));
                            }
                            if !p.stars_at.is_empty() {
                                ui.label(
                                    egui::RichText::new(format!("更新于 {}", p.stars_at))
                                        .size(12.0)
                                        .color(pal.muted),
                                );
                            }
                            if worker::star_api_url(&p.url).is_some()
                                && busy_button(ui, busy, !busy, "刷新")
                                    .on_hover_text("重新读取远程 Star 数")
                                    .clicked()
                            {
                                self.send_action(Cmd::RefreshStars(p.id));
                            }
                        });
                    }
                    DetailField::Path => kv_value(ui, pal, p.path.as_str()),
                    DetailField::Branch => {
                        kv_value(ui, pal, if p.branch.is_empty() { "自动" } else { p.branch.as_str() });
                    }
                    DetailField::Schedule => {
                        let mut enabled = p.enabled;
                        if ui
                            .checkbox(&mut enabled, "启用")
                            .on_hover_text("开启后参与后台定时检查")
                            .changed()
                        {
                            self.save_project(p.id, |x| x.enabled = enabled);
                        }
                    }
                    DetailField::Meta => {
                        ui.horizontal_wrapped(|ui| {
                            if p.tags.is_empty() && p.note.is_empty() {
                                ui.label(egui::RichText::new("—").size(12.0).color(pal.muted));
                            }
                            if !p.tags.is_empty() {
                                ui.label(
                                    egui::RichText::new(p.tags.join(" "))
                                        .size(12.0)
                                        .color(pal.accent),
                                );
                            }
                            if !p.note.is_empty() {
                                ui.label(egui::RichText::new(&p.note).size(12.0).color(pal.text));
                            }
                            if ui.button("编辑").clicked() {
                                self.meta_edit =
                                    Some((p.id, p.tags.join(" "), p.note.clone()));
                                self.meta_focus = true;
                            }
                        });
                    }
                    DetailField::Releases => {
                        ui.horizontal_wrapped(|ui| {
                            if busy_button(ui, busy, !busy, "查看版本列表")
                                .on_hover_text("读这个仓库的发布与标签（GitHub / Gitee / GitLab）")
                                .clicked()
                            {
                                self.show_project_releases = true;
                                self.send_action(Cmd::LoadProjectReleases(p.id));
                            }
                            if !p.releases.is_empty() {
                                settings_hint(ui, format!("已读 {} 个", p.releases.len()));
                            }
                        });
                    }
                    DetailField::BehindAhead => kv_value(ui, pal, format!("{} / {}", p.behind, p.ahead)),
                    DetailField::Divergence => {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "本地有 {} 个远端没有的提交",
                                    p.ahead
                                ))
                                .size(12.0)
                                .color(pal.warn),
                            );
                            if p.kind == RepoKind::Git
                                && busy_button(
                                    ui,
                                    busy,
                                    !busy,
                                    egui::RichText::new("重置到远端").color(pal.danger),
                                )
                                .on_hover_text(
                                    "git fetch + reset --hard 到上游分支；本地提交会先备份成 gitwatch-backup-* 的 tag",
                                )
                                .clicked()
                            {
                                self.confirm_reset = Some(p.id);
                                self.reset_ack = false;
                            }
                        });
                    }
                    DetailField::Commits => {
                        let lh = short_sha(&p.local_head);
                        let rh = short_sha(&p.remote_head);
                        kv_value(
                            ui,
                            pal,
                            format!(
                                "本地 {}  ←  远程 {}",
                                if lh.is_empty() { "—".to_string() } else { lh },
                                if rh.is_empty() { "—".to_string() } else { rh }
                            ),
                        );
                    }
                    DetailField::RemoteCommit => {
                        kv_value(ui, pal, fmt_remote_time(&p.remote_time));
                    }
                    DetailField::LastUpdate => kv_value(ui, pal, p.last_update.clone()),
                    DetailField::LastCheck => kv_value(
                        ui,
                        pal,
                        if p.last_check.is_empty() {
                            "从未"
                        } else {
                            p.last_check.as_str()
                        },
                    ),
                    DetailField::Error => {
                        ui.label(
                            egui::RichText::new(&p.last_error)
                                .size(13.0)
                                .color(pal.danger),
                        );
                    }
                }
            },
        );
    }

    /// 顶部一体化标题栏：品牌、动作与窗口控制
    fn top_bar(&mut self, ui: &mut egui::Ui, busy: bool, projects: &[Project]) {
        let pal = palette_for(ui.visuals().dark_mode);
        let update_count = projects
            .iter()
            .filter(|p| p.enabled && p.can_pull())
            .count();

        let bar_rect = ui.max_rect();
        let drag_rect = egui::Rect::from_min_size(
            bar_rect.min,
            egui::vec2((bar_rect.width() - 450.0).max(120.0), bar_rect.height()),
        );
        let drag = ui.interact(
            drag_rect,
            ui.scope_id().with("titlebar_drag"),
            egui::Sense::click_and_drag(),
        );
        if drag.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if drag.double_clicked() {
            let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        }
        ui.horizontal(|ui| {
            ui.add(egui::Image::new(egui::load::SizedTexture::new(
                self.logo.id(),
                egui::vec2(22.0, 22.0),
            )));
            ui.label(
                egui::RichText::new("GitWatch")
                    .size(17.0)
                    .strong()
                    .color(pal.text),
            )
            .on_hover_text("仓库更新监视 · 关闭窗口后仍在托盘运行");
            ui.label(
                egui::RichText::new(env!("CARGO_PKG_VERSION"))
                    .size(11.0)
                    .color(pal.muted),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if title_button(ui, TitleButton::Close, &pal).clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
                let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
                let max_kind = if maximized {
                    TitleButton::Restore
                } else {
                    TitleButton::Maximize
                };
                if title_button(ui, max_kind, &pal).clicked() {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                }
                if title_button(ui, TitleButton::Minimize, &pal).clicked() {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
                ui.add_space(6.0);
                if ui.button("设置").clicked() {
                    self.show_settings = true;
                }
                if primary_button(
                    ui,
                    !busy && update_count > 0,
                    &format!("全部更新 ({update_count})"),
                )
                .on_hover_text("只统计可拉取的本地工作副本；仅 URL 跟踪的项目只提醒")
                .on_disabled_hover_text(if busy {
                    "正在处理中，请稍候"
                } else {
                    "当前没有可拉取的本地更新"
                })
                .clicked()
                {
                    let ids: Vec<u64> = projects
                        .iter()
                        .filter(|p| p.enabled && p.can_pull())
                        .map(|p| p.id)
                        .collect();
                    if !ids.is_empty() {
                        self.send_action(Cmd::UpdateMany(ids));
                    }
                }
                if busy_button(ui, busy, !busy, "立即检查").clicked() {
                    self.manual_check_all();
                }
                if ui.button("＋ 添加项目").clicked() {
                    self.show_add = true;
                    self.add_focus = true;
                    self.add_error.clear();
                }
            });
        });
        ui.add_space(2.0);
    }

    #[allow(clippy::too_many_arguments)]
    fn bottom_status_bar(
        &self,
        ui: &mut egui::Ui,
        pal: &ArgusPalette,
        projects: &[Project],
        busy: bool,
        stars_progress: Option<(usize, usize)>,
        check_progress: Option<(usize, usize)>,
        check_stage: &str,
    ) {
        let frac_of = |d: usize, t: usize| {
            if t > 0 {
                Some((d as f32 / t as f32).clamp(0.0, 1.0))
            } else {
                None
            }
        };
        let active =
            busy || stars_progress.is_some() || check_progress.is_some() || !check_stage.is_empty();
        let (text, frac, color) = if let Some((done, total)) = stars_progress {
            (
                format!("正在补齐 Star…  {done}/{total}"),
                frac_of(done, total),
                pal.accent,
            )
        } else if !check_stage.is_empty() {
            if let Some((done, total)) = check_progress {
                (
                    format!("{check_stage}  {done}/{total}"),
                    frac_of(done, total),
                    pal.accent,
                )
            } else {
                (check_stage.to_string(), None, pal.accent)
            }
        } else if let Some((done, total)) = check_progress {
            (
                format!("正在检查项目…  {done}/{total}"),
                frac_of(done, total),
                pal.accent,
            )
        } else if busy {
            ("正在处理…".to_string(), None, pal.accent)
        } else {
            ("就绪".to_string(), None, pal.success)
        };
        let right_text = if active {
            frac.map(|f| format!("{}%", (f * 100.0).round() as i32))
                .unwrap_or_else(|| "处理中".to_string())
        } else {
            let update_count = projects
                .iter()
                .filter(|p| p.enabled && p.can_pull())
                .count();
            let error_count = projects
                .iter()
                .filter(|p| p.state == CheckState::Error)
                .count();
            let local = projects.iter().filter(|p| p.local_ok).count();
            let mut parts = vec![
                format!("全部 {}", projects.len()),
                format!("本地 {local}"),
                format!("URL {}", projects.len() - local),
            ];
            if update_count > 0 {
                parts.push(format!("{update_count} 个有更新"));
            }
            if error_count > 0 {
                parts.push(format!("{error_count} 个失败"));
            }
            if self.draft.interval_minutes == 0 {
                parts.push("自动检查已关闭".to_string());
            } else if let Some(next) = self.shared.lock().unwrap().next_check_at {
                let rem = next
                    .saturating_duration_since(std::time::Instant::now())
                    .as_secs();
                parts.push(fmt_next_check(rem));
            }
            parts.join(" · ")
        };
        let limit_secs = self
            .shared
            .lock()
            .unwrap()
            .star_rate_limited_until
            .and_then(|until| {
                let now = std::time::Instant::now();
                (until > now).then(|| (until - now).as_secs().max(1))
            });
        let top = ui.max_rect().top() - 4.0;
        ui.painter().hline(
            ui.max_rect().x_range(),
            top,
            egui::Stroke::new(1.0, pal.border),
        );
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (dot_rect, _) =
                ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().circle_filled(dot_rect.center(), 3.5, color);
            ui.label(egui::RichText::new(text).size(12.0).color(pal.text));
            if !active {
                if let Some(rem) = limit_secs {
                    ui.label(egui::RichText::new("·").size(12.0).color(pal.muted));
                    ui.label(
                        egui::RichText::new(format!(
                            "GitHub API 限流中，约 {} 分钟后恢复",
                            rem.div_ceil(60)
                        ))
                        .size(11.0)
                        .color(pal.warn),
                    );
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new(right_text).size(11.0).color(pal.muted));
                if active {
                    ui.add_space(6.0);
                    let (bar_rect, _) =
                        ui.allocate_exact_size(egui::vec2(170.0, 6.0), egui::Sense::hover());
                    let painter = ui.painter();
                    painter.rect_filled(bar_rect, 3, pal.border);
                    if let Some(f) = frac {
                        if f > 0.0 {
                            let w = (bar_rect.width() * f).max(6.0);
                            painter.rect_filled(
                                egui::Rect::from_min_size(
                                    bar_rect.min,
                                    egui::vec2(w, bar_rect.height()),
                                ),
                                3,
                                pal.accent,
                            );
                        }
                    } else {
                        let t = ui.input(|i| i.time) as f32;
                        let phase = (t * 0.55).fract();
                        let seg = bar_rect.width() * 0.28;
                        let x = bar_rect.left() - seg + (bar_rect.width() + seg) * phase;
                        painter.with_clip_rect(bar_rect).rect_filled(
                            egui::Rect::from_min_size(
                                egui::pos2(x, bar_rect.top()),
                                egui::vec2(seg, bar_rect.height()),
                            ),
                            3,
                            pal.accent,
                        );
                        ui.ctx().request_repaint_after(Duration::from_millis(80));
                    }
                }
            });
        });
    }

    /// 改一个项目并落盘：原来 lock / find / save 三段代码散在好几处
    fn save_project(&mut self, id: u64, f: impl FnOnce(&mut Project)) {
        {
            let mut s = self.shared.lock().unwrap();
            if let Some(p) = s.projects.iter_mut().find(|p| p.id == id) {
                f(p);
            }
        }
        self.save_now();
    }

    fn send_action(&mut self, cmd: Cmd) {
        self.shared.lock().unwrap().queue_busy();
        if self.tx.send(cmd).is_err() {
            self.shared.lock().unwrap().finish_busy();
        }
    }

    /// 手动检查全部：除了检查仓库更新，也顺带补齐缺失或过期的 Star
    fn manual_check_all(&mut self) {
        self.send_action(Cmd::CheckAll);
        let _ = self.tx.send(Cmd::LoadStarsAll);
    }

    fn project_visible(&self, p: &Project, f: &str) -> bool {
        if !self.tag_filter.is_empty()
            && !p
                .tags
                .iter()
                .any(|t| t.eq_ignore_ascii_case(&self.tag_filter))
        {
            return false;
        }
        if !f.is_empty()
            && !has(&p.name, f)
            && !has(&p.path, f)
            && !has(&p.url, f)
            && !p.tags.iter().any(|t| has(t, f))
        {
            return false;
        }
        let is_local = p.local_ok;
        if (self.kind_filter == 1 && !is_local) || (self.kind_filter == 2 && is_local) {
            return false;
        }
        state_matches(p.state, self.state_filter)
    }

    fn batch_delete_window(&mut self, ctx: &egui::Context) {
        if !self.confirm_batch_delete {
            return;
        }
        let busy = self.shared.lock().unwrap().busy;
        let targets: Vec<(u64, String, String)> = {
            let s = self.shared.lock().unwrap();
            s.projects
                .iter()
                .filter(|p| self.multi.contains(&p.id) && p.local_ok)
                .map(|p| (p.id, p.name.clone(), p.path.clone()))
                .collect()
        };
        let mut open = true;
        let mut cancel = false;
        let mut confirm = false;
        egui::Window::new("批量删除本地文件夹")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(520.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let pal = palette_for(ui.visuals().dark_mode);
                ui.label(
                    egui::RichText::new(format!(
                        "会永久删除这 {} 个本地工作副本，不进回收站。",
                        targets.len()
                    ))
                    .strong(),
                );
                ui.add_space(4.0);
                for (_, name, path) in targets.iter().take(8) {
                    ui.label(
                        egui::RichText::new(format!("· {name}    {path}"))
                            .size(12.0)
                            .color(pal.muted),
                    );
                }
                if targets.len() > 8 {
                    ui.label(
                        egui::RichText::new(format!("… 另外 {} 个", targets.len() - 8)).size(12.0),
                    );
                }
                ui.add_space(6.0);
                if targets.is_empty() {
                    settings_hint(ui, "选中的项目里没有本地工作副本，没什么可删的");
                }
                ui.checkbox(&mut self.batch_delete_ack, "我确认删除上面这些本地文件夹");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if danger_button(
                        ui,
                        self.batch_delete_ack && !targets.is_empty() && !busy,
                        "删除",
                    )
                    .clicked()
                    {
                        confirm = true;
                    }
                    if ui.button("取消").clicked() {
                        cancel = true;
                    }
                });
            });
        if confirm {
            let ids: Vec<u64> = targets.iter().map(|(id, _, _)| *id).collect();
            if !ids.is_empty() {
                self.send_action(Cmd::DeleteMany(ids));
            }
            self.log(
                LogLevel::Info,
                "批量",
                format!("开始删除 {} 个本地文件夹", targets.len()),
            );
            self.multi.clear();
            self.confirm_batch_delete = false;
            self.batch_delete_ack = false;
        } else if cancel || !open {
            self.confirm_batch_delete = false;
            self.batch_delete_ack = false;
        }
    }

    /// 托盘「显示有更新的项目」：打开主窗口并选中第一个落后的项目
    fn jump_to_dirty(&mut self, ctx: &egui::Context) {
        let target = {
            let s = self.shared.lock().unwrap();
            s.projects
                .iter()
                .find(|p| p.enabled && matches!(p.state, CheckState::Behind | CheckState::Diverged))
                .map(|p| (p.id, p.name.clone(), p.behind))
        };
        match target {
            Some((id, name, behind)) => {
                // 从托盘点进来就是想看这些项目：顺手把筛选切到「有更新」，
                // 清掉文字和标签筛选，否则项目被别的筛选挡着，点完看着什么都没发生
                self.state_filter = 1;
                self.filter.clear();
                self.tag_filter.clear();
                self.selected = Some(id);
                self.scroll_selected = true;
                self.log(
                    LogLevel::Info,
                    "托盘",
                    format!("跳到有更新的项目：{name}（落后 {behind} 个提交）"),
                );
            }
            None => self.log(LogLevel::Info, "托盘", "当前没有落后的项目"),
        }
        self.show_main(ctx);
    }

    fn show_main(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn pump(&mut self, ctx: &egui::Context) {
        handle_border_resize(ctx);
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
                let mut s = self.shared.lock().unwrap();
                // 本地副本是否存在只在这里和检查后刷新，绘制时读缓存，不再每帧 stat 磁盘
                for p in s.projects.iter_mut() {
                    p.refresh_local();
                }
                (
                    s.projects.len(),
                    s.projects.iter().filter(|p| p.local_ok).count(),
                )
            };
            self.log(
                LogLevel::Info,
                "系统",
                format!("已加载 {count} 个项目（本地 {local} 个）"),
            );
            if self.draft.check_on_start {
                self.send_action(Cmd::CheckAll);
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

        if let Some(tray) = &self.tray {
            let behind = {
                let s = self.shared.lock().unwrap();
                s.projects
                    .iter()
                    .filter(|p| {
                        p.enabled && matches!(p.state, CheckState::Behind | CheckState::Diverged)
                    })
                    .count()
            };
            tray.set_alert(behind);
        }

        for action in crate::tray::poll() {
            match action {
                crate::tray::Action::Show => self.show_main(ctx),
                crate::tray::Action::JumpToDirty => self.jump_to_dirty(ctx),
                crate::tray::Action::CheckNow => {
                    let busy = self.shared.lock().unwrap().busy;
                    if !busy {
                        self.manual_check_all();
                    }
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

        let stored = { self.shared.lock().unwrap().settings.clone() };
        if self.draft != stored {
            // 拖动滑杆时先攒着，松手后一次写入，避免每帧写配置文件、反复重排定时器
            if self.show_settings && ctx.input(|i| i.pointer.any_down()) {
                ctx.request_repaint_after(Duration::from_millis(120));
            } else {
                self.push_settings();
            }
        }

        // 事件驱动：空闲/隐藏时不定期重绘；托盘菜单线程、检查线程和
        // 单实例监听线程都会在有事时主动唤醒界面。
        let busy_now = { self.shared.lock().unwrap().busy };
        if busy_now {
            ctx.request_repaint_after(Duration::from_millis(400));
        } else if self.toast.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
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
        let dark = match self.draft.theme_mode {
            1 => false,
            2 => true,
            _ => ctx
                .system_theme()
                .map(|t| t == egui::Theme::Dark)
                .unwrap_or(false),
        };
        apply_argus_style(&ctx, dark);
        if let Some(m) = ctx.input(|i| i.viewport().monitor_size) {
            self.screen = Some(m);
        }
        // 界面缩放跟着设置走
        if (ctx.zoom_factor() - self.draft.zoom.clamp(0.8, 1.4)).abs() > 0.001 {
            ctx.set_zoom_factor(self.draft.zoom.clamp(0.8, 1.4));
        }
        // 记住窗口大小与位置：只在松手后记一次，别每帧写配置
        if ctx.input(|i| !i.pointer.any_down()) {
            if let Some(r) = ctx.input(|i| i.viewport().outer_rect) {
                if (r.width() - self.draft.win_w).abs() > 1.0
                    || (r.height() - self.draft.win_h).abs() > 1.0
                    || (r.min.x - self.draft.win_x).abs() > 1.0
                    || (r.min.y - self.draft.win_y).abs() > 1.0
                {
                    self.draft.win_w = r.width();
                    self.draft.win_h = r.height();
                    self.draft.win_x = r.min.x;
                    self.draft.win_y = r.min.y;
                }
            }
        }
        // 快捷键
        let ctrl = ctx.input(|i| i.modifiers.command || i.modifiers.ctrl);
        let plain = !ctrl && ctx.input(|i| !i.modifiers.shift);
        let is_busy = self.shared.lock().unwrap().busy;
        // Esc 关闭最上层浮窗；下拉弹层打开时先让弹层自己消费
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && !ctx.any_popup_open() {
            if self.meta_edit.is_some() {
                self.meta_edit = None;
                self.meta_focus = false;
            } else if self.confirm_delete.is_some() {
                self.confirm_delete = None;
                self.delete_ack = false;
            } else if self.confirm_reset.is_some() {
                self.confirm_reset = None;
                self.reset_ack = false;
            } else if self.confirm_batch_delete {
                self.confirm_batch_delete = false;
                self.batch_delete_ack = false;
            } else if self.show_settings {
                self.show_settings = false;
            } else if self.show_add {
                self.show_add = false;
                self.add_focus = false;
            } else if self.show_project_releases {
                self.show_project_releases = false;
            } else if self.show_releases {
                self.show_releases = false;
            }
        }
        if !is_busy && ctx.input(|i| i.key_pressed(egui::Key::F5)) {
            self.manual_check_all();
        }
        if ctrl && ctx.input(|i| i.key_pressed(egui::Key::F)) {
            self.focus_filter = true;
        }
        let step = if plain && ctx.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
            1i32
        } else if plain && ctx.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
            -1i32
        } else {
            0
        };

        let (mut projects, busy, stars_progress, check_progress, check_stage) = {
            let s = self.shared.lock().unwrap();
            (
                s.projects.clone(),
                s.busy,
                s.stars_progress,
                s.check_progress,
                s.check_stage.clone(),
            )
        };
        // 日志面板最多 500 条：只有真的多了日志才重建快照，然后借出去用完再放回
        {
            let s = self.shared.lock().unwrap();
            if s.logs_seq != self.logs_seq {
                self.logs_cache.clear();
                self.logs_cache
                    .extend(s.logs[s.logs.len().saturating_sub(500)..].iter().cloned());
                self.logs_seq = s.logs_seq;
            }
        }
        let logs = std::mem::take(&mut self.logs_cache);
        sort_projects(&mut projects, self.draft.sort_mode, self.draft.sort_desc);
        if step != 0 {
            let f = self.filter.trim().to_lowercase();
            let ids: Vec<u64> = projects
                .iter()
                .filter(|x| self.project_visible(x, &f))
                .map(|x| x.id)
                .collect();
            if !ids.is_empty() {
                let pos = self.selected.and_then(|s| ids.iter().position(|&x| x == s));
                let next = match pos {
                    Some(i) if step > 0 => (i + 1).min(ids.len() - 1),
                    Some(i) => i.saturating_sub(1),
                    None => 0,
                };
                self.selected = Some(ids[next]);
                self.scroll_selected = true;
            }
        }

        let pal = palette_for(ui.visuals().dark_mode);
        egui::Panel::top("top")
            .frame(
                egui::Frame::NONE
                    .fill(pal.window)
                    .inner_margin(egui::Margin::symmetric(12, 6)),
            )
            .show(ui, |ui| self.top_bar(ui, busy, &projects));

        egui::Panel::bottom("statusbar")
            .exact_size(26.0)
            .frame(
                egui::Frame::NONE
                    .fill(pal.panel)
                    .inner_margin(egui::Margin::symmetric(12, 4)),
            )
            .show(ui, |ui| {
                self.bottom_status_bar(
                    ui,
                    &pal,
                    &projects,
                    busy,
                    stars_progress,
                    check_progress,
                    &check_stage,
                );
            });

        egui::Panel::left("list")
            .resizable(true)
            .default_size(330.0)
            .frame(
                egui::Frame::NONE
                    .fill(pal.panel)
                    .inner_margin(egui::Margin::symmetric(12, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("仓库")
                            .size(16.0)
                            .strong()
                            .color(pal.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button("扫描目录")
                            .on_hover_text("按「扫描深度」递归找出该目录下的仓库")
                            .clicked()
                        {
                            if let Some(dir) = pick_folder() {
                                self.scan_dir(dir);
                            }
                        }
                        if ui
                            .button("＋ 添加")
                            .on_hover_text("也可以直接把文件夹拖进窗口")
                            .clicked()
                        {
                            self.show_add = true;
                            self.add_focus = true;
                            self.add_error.clear();
                        }
                    });
                });
                ui.add_space(2.0);
                // 搜索放最上面，独占整行
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !self.filter.is_empty()
                            && ui.button("✕").on_hover_text("清空筛选").clicked()
                        {
                            self.filter.clear();
                        }
                        let w = (ui.available_width() - 2.0).max(40.0);
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.filter)
                                .hint_text("筛选项目（Ctrl+F）")
                                .desired_width(w),
                        );
                        if self.focus_filter {
                            resp.request_focus();
                            self.focus_filter = false;
                        }
                    });
                });
                ui.add_space(2.0);
                let active_kind = self.kind_filter;
                ui.horizontal(|ui| {
                    let gap = 8.0;
                    let tab_w = 42.0;
                    ui.spacing_mut().item_spacing.x = gap;
                    for (v, label) in [(0u8, "全部"), (1, "本地"), (2, "URL")] {
                        if argus_tab_fixed(ui, label, active_kind == v, &pal, tab_w).clicked() {
                            self.kind_filter = v;
                        }
                    }
                    ui.add_space(10.0);
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let arrow = if self.draft.sort_desc { "↓" } else { "↑" };
                        let reserve = 30.0;
                        let combo_w = (ui.available_width() - reserve).clamp(72.0, 104.0);
                        let sort_combo = egui::ComboBox::from_id_salt("sort_mode")
                            .selected_text(sort_label(self.draft.sort_mode))
                            .width(combo_w)
                            .show_ui(ui, |ui| {
                                for (v, label) in [
                                    (0u8, "添加顺序"),
                                    (1, "名称"),
                                    (2, "远程更新时间"),
                                    (3, "Star 数"),
                                    (4, "落后提交数"),
                                    (5, "最近检查"),
                                ] {
                                    ui.selectable_value(&mut self.draft.sort_mode, v, label);
                                }
                            });
                        sort_combo.response.on_hover_text("列表排序方式");
                        if ui
                            .add(egui::Button::new(arrow).min_size(egui::vec2(24.0, 0.0)))
                            .on_hover_text(if self.draft.sort_desc {
                                "当前降序（新的 / 大的在前），点击切成升序"
                            } else {
                                "当前升序（旧的 / 小的在前），点击切成降序"
                            })
                            .clicked()
                        {
                            self.draft.sort_desc = !self.draft.sort_desc;
                        }
                    });
                });
                let mut tags: Vec<String> = Vec::new();
                for p in projects.iter() {
                    for t in p.tags.iter() {
                        if !t.is_empty() && !tags.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                            tags.push(t.clone());
                        }
                    }
                }
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    let half_w = if tags.is_empty() {
                        92.0
                    } else {
                        ((ui.available_width() - ui.spacing().item_spacing.x) / 2.0).floor()
                    };
                    egui::ComboBox::from_id_salt("state_filter")
                        .selected_text(state_filter_label(self.state_filter))
                        .width(half_w)
                        .show_ui(ui, |ui| {
                            for (v, label) in [(0u8, "全部状态"), (1, "有更新"), (2, "检查失败")]
                            {
                                ui.selectable_value(&mut self.state_filter, v, label);
                            }
                        });
                    if !tags.is_empty() {
                        tags.sort_by_key(|t| t.to_lowercase());
                        let selected_tag = if self.tag_filter.is_empty() {
                            "全部标签".to_string()
                        } else {
                            self.tag_filter.clone()
                        };
                        egui::ComboBox::from_id_salt("tag_filter_combo")
                            .selected_text(selected_tag)
                            .width(half_w)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(self.tag_filter.is_empty(), "全部标签")
                                    .clicked()
                                {
                                    self.tag_filter.clear();
                                }
                                for t in tags {
                                    let on = self.tag_filter.eq_ignore_ascii_case(&t);
                                    if ui.selectable_label(on, &t).clicked() {
                                        self.tag_filter =
                                            if on { String::new() } else { t.clone() };
                                    }
                                }
                            });
                    }
                });
                if !self.multi.is_empty() {
                    ui.add_space(2.0);
                    let can_update_selected = projects
                        .iter()
                        .any(|p| self.multi.contains(&p.id) && p.can_pull());
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!("已选 {}", self.multi.len()))
                                .size(12.0)
                                .color(pal.muted),
                        );
                        if busy_button(ui, busy, !busy, "检查").clicked() {
                            let ids = self.multi.clone();
                            if !ids.is_empty() {
                                self.send_action(Cmd::CheckMany(ids.clone()));
                                for id in ids {
                                    let _ = self.tx.send(Cmd::LoadStars(id));
                                }
                            }
                        }
                        if ui
                            .add_enabled(!busy && can_update_selected, egui::Button::new("更新"))
                            .on_disabled_hover_text(if can_update_selected {
                                "正在处理中，请稍候"
                            } else {
                                "所选项目没有可拉取的更新"
                            })
                            .clicked()
                        {
                            let ids: Vec<u64> = self
                                .multi
                                .iter()
                                .copied()
                                .filter(|id| projects.iter().any(|p| p.id == *id && p.can_pull()))
                                .collect();
                            if !ids.is_empty() {
                                self.send_action(Cmd::UpdateMany(ids));
                            }
                        }
                        if busy_button(ui, busy, !busy, "删除本地").clicked() {
                            self.confirm_batch_delete = true;
                            self.batch_delete_ack = false;
                        }
                        if ui.button("清除").clicked() {
                            self.multi.clear();
                        }
                    });
                }
                ui.add_space(4.0);
                // 只构建视口内的行：每行高度固定，项目再多也只画看得见的那些
                let f = self.filter.trim().to_lowercase();
                let visible: Vec<&Project> = projects
                    .iter()
                    .filter(|p| self.project_visible(p, &f))
                    .collect();
                // 行间距要在 show_rows 之前定好：它按 row_h + item_spacing 算每行偏移
                ui.spacing_mut().item_spacing.y = 2.0;
                let row_h = ui.spacing().interact_size.y.max(26.0);
                let scroll_idx = if self.scroll_selected {
                    self.scroll_selected = false;
                    visible.iter().position(|p| Some(p.id) == self.selected)
                } else {
                    None
                };
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, visible.len(), |ui, range| {
                        if let Some(idx) = scroll_idx {
                            let step = row_h + 2.0;
                            let delta = idx as isize - range.start as isize;
                            let y = ui.max_rect().top() + delta as f32 * step;
                            let rect = egui::Rect::from_min_size(
                                egui::pos2(ui.max_rect().left(), y),
                                egui::vec2(ui.max_rect().width(), row_h),
                            );
                            ui.scroll_to_rect(rect, Some(egui::Align::Center));
                        }
                        for p in &visible[range] {
                            let is_local = p.local_ok;
                            let sel = self.selected == Some(p.id);
                            let multi_on = self.multi.contains(&p.id);
                            // 整行可点：先占一整行矩形，点行内任何位置都算选中
                            let row_h = ui.spacing().interact_size.y.max(26.0);
                            let (row_rect, row_resp) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), row_h),
                                egui::Sense::click(),
                            );
                            let row_resp = row_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                            if sel || multi_on || row_resp.hovered() {
                                let bg = if sel || multi_on {
                                    pal.selected
                                } else {
                                    pal.hover
                                };
                                ui.painter().rect_filled(row_rect, 5.0, bg);
                            }
                            if sel || multi_on {
                                ui.painter().rect_filled(
                                    egui::Rect::from_min_size(
                                        egui::pos2(row_rect.left(), row_rect.top() + 5.0),
                                        egui::vec2(3.0, row_rect.height() - 10.0),
                                    ),
                                    1.5,
                                    pal.accent,
                                );
                            }
                            let mut tip = if p.path.is_empty() {
                                p.url.clone()
                            } else {
                                p.path.clone()
                            };
                            if !p.last_error.is_empty() {
                                tip = format!("{tip}\n\n最近错误：{}", p.last_error);
                            }
                            if p.dirty > 0 {
                                tip = format!("{tip}\n\n有 {} 处未提交改动，更新会被跳过", p.dirty);
                            }
                            let row_resp = if tip.is_empty() {
                                row_resp
                            } else {
                                row_resp.on_hover_text(tip)
                            };
                            if row_resp.clicked() {
                                let (mod_multi, shift) = ui.input(|i| {
                                    (i.modifiers.command || i.modifiers.ctrl, i.modifiers.shift)
                                });
                                if mod_multi || shift {
                                    if shift {
                                        // 范围选择只按当前可见顺序算
                                        let ids: Vec<u64> = projects
                                            .iter()
                                            .filter(|x| self.project_visible(x, &f))
                                            .map(|x| x.id)
                                            .collect();
                                        let from = self
                                            .last_selected
                                            .and_then(|l| ids.iter().position(|&x| x == l));
                                        let to = ids.iter().position(|&x| x == p.id);
                                        if let (Some(a0), Some(b0)) = (from, to) {
                                            let (lo, hi) =
                                                if a0 <= b0 { (a0, b0) } else { (b0, a0) };
                                            for id in &ids[lo..=hi] {
                                                if !self.multi.contains(id) {
                                                    self.multi.push(*id);
                                                }
                                            }
                                        }
                                    } else if let Some(pos) =
                                        self.multi.iter().position(|&x| x == p.id)
                                    {
                                        self.multi.remove(pos);
                                    } else {
                                        self.multi.push(p.id);
                                    }
                                    self.selected = Some(p.id);
                                } else {
                                    self.multi.clear();
                                    self.selected = Some(p.id);
                                }
                            }
                            row_resp.context_menu(|ui| {
                                if ui
                                    .button(if p.pinned { "取消置顶" } else { "置顶" })
                                    .clicked()
                                {
                                    self.save_project(p.id, |x| x.pinned = !x.pinned);
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("复制名称").clicked() {
                                    ui.ctx().copy_text(p.name.clone());
                                    ui.close();
                                }
                                if ui.button("复制路径").clicked() {
                                    ui.ctx().copy_text(p.path.clone());
                                    ui.close();
                                }
                                if ui.button("复制远程地址").clicked() {
                                    ui.ctx().copy_text(p.url.clone());
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button("在详情页打开").clicked() {
                                    self.selected = Some(p.id);
                                    ui.close();
                                }
                            });
                            // 状态文字单独占右侧一块，长名字只会被截断，压不到状态
                            // 「已是最新」重复几十行却没信息量，安静的项目不占右侧宽度
                            let quiet =
                                !p.is_checking() && p.state == CheckState::UpToDate && p.dirty == 0;
                            let (status_text, status_color) = if quiet {
                                (String::new(), egui::Color32::TRANSPARENT)
                            } else if p.is_checking() {
                                (p.activity.clone(), pal.accent)
                            } else if p.dirty > 0
                                && matches!(p.state, CheckState::Behind | CheckState::Diverged)
                            {
                                (
                                    format!("{} · {} 处改动", p.state.label(), p.dirty),
                                    pal.warn,
                                )
                            } else {
                                (p.state.label().to_string(), p.state.color())
                            };
                            let status_w = if status_text.is_empty() {
                                0.0
                            } else {
                                (text_width(ui, &status_text, 12.0) + 4.0)
                                    .min(row_rect.width() * 0.4)
                            };
                            let mut tail = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(egui::Rect::from_min_max(
                                        egui::pos2(
                                            row_rect.right() - 6.0 - status_w,
                                            row_rect.top(),
                                        ),
                                        egui::pos2(row_rect.right() - 6.0, row_rect.bottom()),
                                    ))
                                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
                            );
                            tail.style_mut().interaction.selectable_labels = false;
                            if !status_text.is_empty() {
                                tail.label(
                                    egui::RichText::new(status_text)
                                        .size(12.0)
                                        .color(status_color),
                                );
                            }

                            let mut row = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(egui::Rect::from_min_max(
                                        egui::pos2(row_rect.left() + 6.0, row_rect.top()),
                                        egui::pos2(
                                            row_rect.right() - 6.0 - status_w - 6.0,
                                            row_rect.bottom(),
                                        ),
                                    ))
                                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                            );
                            // 行内文字不参与文本选择，否则悬停会变成 I 形光标
                            row.style_mut().interaction.selectable_labels = false;
                            project_status_icon(&mut row, p.state, p.is_checking(), &pal);
                            if p.pinned {
                                row.label(egui::RichText::new("置顶").size(12.0).color(pal.warn));
                            }
                            let kind = p.kind_label();
                            // 本地 Git 占绝大多数，标签省掉，宽度让给名字；SVN / URL / 无效才提示
                            let (tag, tag_color) = if is_local && kind == "SVN" {
                                ("SVN".to_string(), pal.success)
                            } else if is_local {
                                (String::new(), egui::Color32::TRANSPARENT)
                            } else if !p.url.is_empty() {
                                (format!("URL·{kind}"), pal.accent)
                            } else {
                                ("无效".to_string(), pal.danger)
                            };
                            let star_text = if p.stars > 0 {
                                Some(format!("★{}", fmt_stars(p.stars)))
                            } else {
                                None
                            };
                            // 先量出副标签的宽度，剩下的宽度才留给名字
                            let tag_w = if tag.is_empty() {
                                0.0
                            } else {
                                text_width(&row, &tag, 12.0) + 8.0
                            };
                            let star_w = star_text
                                .as_ref()
                                .map(|s| text_width(&row, s, 12.0) + 8.0)
                                .unwrap_or(0.0);
                            let name_w = (row.available_width() - tag_w - star_w).max(36.0);
                            let title = if p.name.is_empty() {
                                "(未命名)"
                            } else {
                                p.name.as_str()
                            };
                            let title_color = pal.text;
                            // 用 scope + set_max_width 限定宽度：add_sized 内部是居中布局，
                            // 会把名字画在框中间，这里保持左对齐并截断超长名字
                            row.scope(|ui| {
                                ui.set_max_width(name_w);
                                ui.add(
                                    egui::Label::new(egui::RichText::new(title).color(title_color))
                                        .truncate(),
                                );
                            });
                            if !tag.is_empty() {
                                row.label(egui::RichText::new(tag).size(12.0).color(tag_color));
                            }
                            if let Some(star) = star_text {
                                row.label(egui::RichText::new(star).size(12.0).color(pal.star));
                            }
                        }
                        if visible.is_empty() {
                            ui.add_space(10.0);
                            let hint = if projects.is_empty() {
                                "还没有项目：点「＋ 添加」，或把文件夹拖进来"
                            } else {
                                "没有匹配的项目，试试清空筛选或换个类型"
                            };
                            ui.label(egui::RichText::new(hint).size(12.0).color(pal.muted));
                        }
                    });
            });

        let log_panel = egui::Panel::bottom("logs")
            .resizable(true)
            .default_size(self.draft.log_panel_h.clamp(70.0, 900.0))
            .frame(
                egui::Frame::NONE
                    .fill(pal.panel)
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ui, |ui| {
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new("运行日志")
                            .size(13.0)
                            .strong()
                            .color(pal.text),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.log_filter)
                            .hint_text("过滤关键字…")
                            .desired_width(190.0),
                    );
                    if ui
                        .button("复制全部")
                        .on_hover_text("按当前的级别与关键字筛选结果复制")
                        .clicked()
                    {
                        let mut text = String::new();
                        let kw = self.log_filter.trim().to_lowercase();
                        for e in logs.iter() {
                            if !log_visible(e, &kw, self.log_level) {
                                continue;
                            }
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
                        {
                            let mut s = self.shared.lock().unwrap();
                            s.logs.clear();
                            s.logs_seq = s.logs_seq.wrapping_add(1);
                        }
                    }
                    ui.separator();
                    egui::ComboBox::from_id_salt("log_level")
                        .selected_text(log_level_label(self.log_level))
                        .width(84.0)
                        .show_ui(ui, |ui| {
                            for (v, label) in [
                                (0u8, "全部级别"),
                                (1, "信息"),
                                (2, "成功"),
                                (3, "警告"),
                                (4, "错误"),
                            ] {
                                ui.selectable_value(&mut self.log_level, v, label);
                            }
                        });
                    ui.checkbox(&mut self.draft.log_autoscroll, "自动滚动")
                        .on_hover_text("新日志进来自动停在最新一条；取消后可以往回翻看更早的记录");
                });
                ui.separator();
                let log_area = egui::ScrollArea::vertical()
                    .id_salt("global_log")
                    .auto_shrink([false, false]);
                let log_area = if self.draft.log_autoscroll {
                    log_area.vertical_scroll_offset(0.0)
                } else {
                    log_area
                };
                log_area.show(ui, |ui| {
                    let f = self.log_filter.trim().to_lowercase();
                    let mut n = 0;
                    for e in logs.iter().rev() {
                        if !log_visible(e, &f, self.log_level) {
                            continue;
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new(&e.ts).size(12.0).color(pal.muted));
                            ui.label(
                                egui::RichText::new(format!("[{}]", e.scope))
                                    .size(12.0)
                                    .color(pal.muted),
                            );
                            ui.label(
                                egui::RichText::new(e.level.tag())
                                    .size(12.0)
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
        let log_h = log_panel.response.rect.height();
        if !ctx.input(|i| i.pointer.any_down()) && (self.draft.log_panel_h - log_h).abs() > 1.0 {
            self.draft.log_panel_h = log_h.clamp(70.0, 900.0);
        }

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
        let selected_filtered_out = selected_project.as_ref().is_some_and(|p| {
            let f = self.filter.trim().to_lowercase();
            !self.project_visible(p, &f)
        });
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(pal.window)
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("detail_page")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
            match &selected_project {
                None => {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new("左侧选择一个项目，或点击“＋ 添加项目”")
                                .size(14.0)
                                .color(pal.secondary),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new("支持任意 git 远程地址（GitHub / Gitee / GitLab…），也支持本地已 clone 的目录")
                                .size(12.0)
                                .color(pal.muted),
                        );
                    });
                }
                Some(p) => {
                    let state_color = p.state.color();
                    let display_name = if p.name.is_empty() {
                        "(未命名)"
                    } else {
                        p.name.as_str()
                    };
                    let state_text = p.state.label();
                    let mut reserve = ui.spacing().item_spacing.x + status_pill_width(ui, state_text);
                    if p.pinned {
                        reserve += ui.spacing().item_spacing.x + status_pill_width(ui, "置顶");
                    }
                    let title_max = (ui.available_width() - reserve).max(80.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), 32.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            let title_resp = ui
                                .scope(|ui| {
                                    ui.set_max_width(title_max);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(display_name)
                                                .size(21.0)
                                                .strong()
                                                .color(pal.text),
                                        )
                                        .truncate(),
                                    )
                                })
                                .inner;
                            title_resp.on_hover_text(display_name);
                            status_pill(ui, &pal, state_text, state_color);
                            if p.pinned {
                                status_pill(ui, &pal, "置顶", pal.warn);
                            }
                        },
                    );
                    ui.add_space(4.0);
                    if selected_filtered_out {
                        ui.label(
                            egui::RichText::new("当前项目不在左侧筛选结果中")
                                .size(12.0)
                                .color(pal.warn),
                        );
                        ui.add_space(2.0);
                    }
                    let is_svn = matches!(p.kind, RepoKind::Svn);
                    let mut detail_fields = vec![DetailField::Type, DetailField::Url];
                    if !is_svn {
                        detail_fields.push(DetailField::Star);
                    }
                    if !p.path.is_empty() {
                        detail_fields.push(DetailField::Path);
                    }
                    detail_fields.extend([
                        DetailField::Branch,
                        DetailField::Schedule,
                        DetailField::Meta,
                    ]);
                    if !is_svn {
                        detail_fields.push(DetailField::Releases);
                    }
                    if p.behind != 0 || p.ahead != 0 {
                        detail_fields.push(DetailField::BehindAhead);
                    }
                    if p.ahead > 0 {
                        detail_fields.push(DetailField::Divergence);
                    }
                    detail_fields.push(DetailField::Commits);
                    if !p.remote_time.is_empty() {
                        detail_fields.push(DetailField::RemoteCommit);
                    }
                    if !p.last_update.is_empty() {
                        detail_fields.push(DetailField::LastUpdate);
                    }
                    detail_fields.push(DetailField::LastCheck);
                    if !p.last_error.is_empty() {
                        detail_fields.push(DetailField::Error);
                    }
                    argus_card(ui, &pal, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        let inner_w = ui.available_width();
                        let wide = inner_w >= 840.0;
                        let field_w = if wide {
                            ((inner_w - 14.0) / 2.0).floor().max(200.0)
                        } else {
                            inner_w.max(200.0)
                        };
                        for pair in detail_fields.chunks(if wide { 2 } else { 1 }) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 14.0;
                                self.detail_field(ui, &pal, p, busy, pair[0], field_w);
                                if let Some(&second) = pair.get(1) {
                                    self.detail_field(ui, &pal, p, busy, second, field_w);
                                } else if wide {
                                    ui.allocate_space(egui::vec2(field_w, 1.0));
                                }
                            });
                        }
                        ui.add_space(5.0);
                        ui.separator();
                    ui.add_space(1.0);
                    ui.horizontal_wrapped(|ui| {
                        if busy_button(ui, busy, !busy, "检查此项目").clicked() {
                            self.send_action(Cmd::CheckOne(p.id));
                            let _ = self.tx.send(Cmd::LoadStars(p.id));
                        }
                        if ui
                            .button(if p.pinned { "取消置顶" } else { "置顶" })
                            .on_hover_text("置顶的项目始终排在列表最前面，不受排序影响")
                            .clicked()
                        {
                            self.save_project(p.id, |x| x.pinned = !x.pinned);
                        }
                        let can_update = p.local_ok;
                        let can_clone = !p.local_ok && !p.url.trim().is_empty();
                        // 只显示当下真能用的动作，别摆一排灰按钮
                        if can_update {
                            if primary_button(ui, !busy && p.can_pull(), "更新（git pull）")
                                .on_disabled_hover_text(if p.can_pull() {
                                    "正在处理中，请稍候"
                                } else {
                                    "当前没有可拉取的更新"
                                })
                                .clicked()
                            {
                                self.send_action(Cmd::Update(p.id));
                            }
                            if ui.button("打开目录").clicked() {
                                let _ = open::that(&p.path);
                            }
                        }
                        if can_clone
                            && busy_button(ui, busy, !busy, "克隆到本地")
                                .on_hover_text(if p.path.trim().is_empty() {
                                    "把这个 URL 跟踪项目克隆成本地工作副本"
                                } else if p.has_local() {
                                    "已有本地工作副本，无需克隆"
                                } else if std::path::Path::new(p.path.trim()).exists() {
                                    "当前本地目录不是有效仓库；会克隆到默认目录，不覆盖原目录"
                                } else {
                                    "把这个 URL 跟踪项目克隆到原来的本地目录"
                                })
                                .clicked()
                        {
                            self.send_action(Cmd::CloneRemote(p.id));
                        }
                        if p.url.starts_with("http") && ui.button("打开网页").clicked() {
                            let _ = open::that(&p.url);
                        }
                        if ui.button("移除").clicked() {
                            self.remove(p.id);
                        }
                        let delete_resp = busy_button(
                            ui,
                            busy,
                            can_update && !busy,
                            egui::RichText::new("删除本地文件夹")
                                .color(pal.danger),
                        )
                        .on_hover_text(
                            "整个删掉磁盘上的工作副本；项目仍留在列表里，需要时可以重新克隆",
                        );
                        let delete_resp = if !busy && !can_update {
                            delete_resp.on_disabled_hover_text("这个项目没有本地工作副本")
                        } else {
                            delete_resp
                        };
                        if delete_resp.clicked() {
                            self.confirm_delete = Some(p.id);
                            self.delete_ack = false;
                        }
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if argus_tab(ui, "最近的提交 / 版本", self.detail_tab == 0, &pal)
                            .clicked()
                        {
                            self.detail_tab = 0;
                        }
                        if argus_tab(ui, "该项目最近日志", self.detail_tab == 1, &pal)
                            .clicked()
                        {
                            self.detail_tab = 1;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.detail_tab == 0
                                && busy_button(ui, busy, !busy, "刷新")
                                    .on_hover_text("重新读取该仓库最近的提交 / 版本记录")
                                    .clicked()
                            {
                            self.send_action(Cmd::RefreshLog(p.id));
                            }
                        });
                    });
                    ui.add_space(2.0);
                    if self.detail_tab == 0 {
                        if p.recent_log.is_empty() {
                            ui.label(
                                egui::RichText::new("（加载中或暂无记录）")
                                    .size(12.0)
                                    .color(pal.muted),
                            );
                        } else {
                            // 只看不 clone：每帧都克隆一次译文表会白白分配
                            let tr = self.shared.lock().unwrap();
                            for line in p.recent_log.iter() {
                                let resp = ui.label(
                                    egui::RichText::new(line)
                                        .monospace()
                                        .size(12.0)
                                        .color(pal.secondary),
                                );
                                if !self.draft.translate_logs {
                                    continue;
                                }
                                match tr.translations.get(line) {
                                    Some(t) => {
                                        let _ = resp.on_hover_text(t.clone());
                                    }
                                    None => {
                                        if resp.hovered() {
                                            let _ = self
                                                .tx
                                                .send(Cmd::Translate(line.clone()));
                                        }
                                        let _ = resp.on_hover_text("悬停后自动翻译成中文");
                                    }
                                }
                            }
                        }
                    } else {
                        let mut count = 0;
                        for e in logs.iter().rev() {
                            if e.scope != p.name {
                                continue;
                            }
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    egui::RichText::new(&e.ts)
                                        .size(12.0)
                                        .color(pal.muted),
                                );
                                ui.label(
                                    egui::RichText::new(e.level.tag())
                                        .size(12.0)
                                        .color(e.level.color()),
                                );
                                ui.label(egui::RichText::new(&e.msg).size(12.0));
                            });
                            count += 1;
                            if count >= 200 {
                                break;
                            }
                        }
                        if count == 0 {
                            ui.label(
                                egui::RichText::new("暂无日志")
                                    .size(12.0)
                                    .color(pal.muted),
                            );
                        }
                    }
                    });
                }
            }
                    });
        });

        self.logs_cache = logs;

        self.settings_window(&ctx);
        self.add_window(&ctx);
        self.delete_window(&ctx);
        self.batch_delete_window(&ctx);
        self.releases_window(&ctx);
        self.project_releases_window(&ctx);
        self.meta_window(&ctx);
        self.reset_window(&ctx);
        self.toast_window(&ctx);
    }
}

const SETTINGS_TABS: [&str; 4] = ["定时检查", "通知", "Git 行为", "外观与数据"];

fn sort_label(mode: u8) -> &'static str {
    match mode {
        1 => "名称",
        2 => "远程更新时间",
        3 => "Star 数",
        4 => "落后提交数",
        5 => "最近检查",
        _ => "添加顺序",
    }
}

/// 排序项目列表；没有值的（从未检查、没读到 Star）永远垫底，方向只影响有值的项
fn sort_projects(list: &mut [Project], mode: u8, desc: bool) {
    fn cmp_opt<T: Ord>(a: Option<T>, b: Option<T>, desc: bool) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (a, b) {
            (Some(x), Some(y)) => {
                if desc {
                    y.cmp(&x)
                } else {
                    x.cmp(&y)
                }
            }
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
    }
    let key = |a: &Project, b: &Project| -> std::cmp::Ordering {
        match mode {
            0 => {
                if desc {
                    b.id.cmp(&a.id)
                } else {
                    a.id.cmp(&b.id)
                }
            }
            1 => cmp_text_opt(&a.name, &b.name, desc),
            2 => cmp_text_opt(&a.remote_time, &b.remote_time, desc),
            3 => cmp_opt(
                (a.stars > 0).then_some(a.stars),
                (b.stars > 0).then_some(b.stars),
                desc,
            ),
            4 => cmp_opt(Some(a.behind), Some(b.behind), desc),
            5 => cmp_text_opt(&a.last_check, &b.last_check, desc),
            _ => std::cmp::Ordering::Equal,
        }
    };
    // 置顶项永远在最前；同一组内按所选规则排（sort_by 稳定，默认顺序不会被搅乱）
    list.sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| key(a, b)));
}

/// 从 "YYYY-MM-DD HH:MM" 算到今天过了多少天；解析不了返回 -1
fn days_since(ts: &str) -> i64 {
    match chrono::NaiveDateTime::parse_from_str(ts.trim(), "%Y-%m-%d %H:%M") {
        Ok(t) => (chrono::Local::now().naive_local() - t).num_days(),
        Err(_) => -1,
    }
}

fn fmt_remote_time(ts: &str) -> String {
    let days = days_since(ts);
    if days > 0 {
        format!("{}（{} 天前）", ts, days)
    } else if days == 0 {
        format!("{}（今天）", ts)
    } else {
        ts.to_string()
    }
}

fn fmt_next_check(remaining_secs: u64) -> String {
    if remaining_secs < 60 {
        return "即将检查".to_string();
    }
    let now = chrono::Local::now();
    let when = now + chrono::Duration::seconds(remaining_secs as i64);
    if when.date_naive() == now.date_naive() {
        format!("下次检查 {}", when.format("%H:%M"))
    } else {
        format!("下次检查 {}", when.format("%m-%d %H:%M"))
    }
}

fn fmt_size(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1.0 {
        format!("{mb:.1} MB")
    } else {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    }
}

fn state_filter_label(filter: u8) -> &'static str {
    match filter {
        1 => "有更新",
        2 => "检查失败",
        _ => "全部状态",
    }
}

fn state_matches(state: CheckState, filter: u8) -> bool {
    match filter {
        1 => matches!(state, CheckState::Behind | CheckState::Diverged),
        2 => state == CheckState::Error,
        _ => true,
    }
}

fn log_level_label(level: u8) -> &'static str {
    match level {
        1 => "信息",
        2 => "成功",
        3 => "警告",
        4 => "错误",
        _ => "全部级别",
    }
}

fn log_visible(e: &LogEntry, keyword: &str, level: u8) -> bool {
    if level != 0 {
        let idx = match e.level {
            LogLevel::Info => 1,
            LogLevel::Ok => 2,
            LogLevel::Warn => 3,
            LogLevel::Error => 4,
        };
        if idx != level {
            return false;
        }
    }
    if keyword.is_empty() {
        return true;
    }
    e.msg.to_lowercase().contains(keyword) || e.scope.to_lowercase().contains(keyword)
}

/// 按字节比较、只折叠 ASCII 大小写，不分配字符串（排序每帧要比较几百次）
fn cmp_text(a: &str, b: &str) -> std::cmp::Ordering {
    a.bytes()
        .zip(b.bytes())
        .find_map(|(x, y)| {
            let (x, y) = (x.to_ascii_lowercase(), y.to_ascii_lowercase());
            (x != y).then(|| x.cmp(&y))
        })
        .unwrap_or_else(|| a.len().cmp(&b.len()))
}

/// 空值永远垫底，方向只影响有值的两项
fn cmp_text_opt(a: &str, b: &str, desc: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (a, b) = (a.trim(), b.trim());
    match (a.is_empty(), b.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            let o = cmp_text(a, b);
            if desc {
                o.reverse()
            } else {
                o
            }
        }
    }
}

#[cfg(test)]
#[test]
fn cmp_text_ignores_ascii_case_and_keeps_empty_last() {
    use std::cmp::Ordering;
    assert_eq!(cmp_text("Alpha", "alpha"), Ordering::Equal);
    assert_eq!(cmp_text("alpha", "Beta"), Ordering::Less);
    assert_eq!(cmp_text("abc", "abcd"), Ordering::Less);
    assert_eq!(cmp_text("中文", "中文x"), Ordering::Less);
    assert_eq!(cmp_text_opt("", "x", true), Ordering::Greater);
    assert_eq!(cmp_text_opt("  ", "", false), Ordering::Equal);
    assert_eq!(cmp_text_opt("b", "A", false), Ordering::Greater);
}

/// 忽略 ASCII 大小写、不分配字符串的包含判断：列表每帧要跑几十次
fn has(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    hay.len() >= needle.len()
        && hay
            .as_bytes()
            .windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

#[cfg(test)]
#[test]
fn has_is_case_insensitive_and_allocation_free() {
    assert!(has("GitWatch", "watch"));
    assert!(has("D:\\work\\gitea", "GITEA"));
    assert!(has("中文项目", "中文"));
    assert!(has("abc", ""));
    assert!(!has("abc", "abcd"));
    assert!(!has("abc", "xyz"));
}

#[test]
fn pull_is_enabled_only_for_local_behind_or_diverged() {
    let mut p = Project {
        local_ok: true,
        state: CheckState::UpToDate,
        ..Default::default()
    };
    assert!(!p.can_pull());
    p.state = CheckState::Behind;
    assert!(p.can_pull());
    p.state = CheckState::Diverged;
    assert!(p.can_pull());
    p.state = CheckState::Ahead;
    assert!(!p.can_pull());
    p.local_ok = false;
    p.state = CheckState::Behind;
    assert!(!p.can_pull());
}

#[test]
fn sort_by_added_order_uses_id_and_honors_direction() {
    let mut list = vec![
        Project {
            id: 145,
            ..Default::default()
        },
        Project {
            id: 139,
            ..Default::default()
        },
        Project {
            id: 140,
            ..Default::default()
        },
    ];
    sort_projects(&mut list, 0, false);
    assert_eq!(
        list.iter().map(|p| p.id).collect::<Vec<_>>(),
        vec![139, 140, 145]
    );
    sort_projects(&mut list, 0, true);
    assert_eq!(
        list.iter().map(|p| p.id).collect::<Vec<_>>(),
        vec![145, 140, 139]
    );
}

#[test]
fn remote_time_shows_today_instead_of_zero_days() {
    let now = chrono::Local::now();
    let today = now.format("%Y-%m-%d %H:%M").to_string();
    assert!(fmt_remote_time(&today).ends_with("（今天）"));
    let yesterday = (now - chrono::Duration::days(1))
        .format("%Y-%m-%d %H:%M")
        .to_string();
    assert!(fmt_remote_time(&yesterday).contains("1 天前"));
    assert_eq!(fmt_remote_time("bad"), "bad");
}

#[test]
fn next_check_formats_soon_and_clock_time() {
    assert_eq!(fmt_next_check(30), "即将检查");
    let text = fmt_next_check(3600);
    assert!(text.starts_with("下次检查 "));
}

fn handle_border_resize(ctx: &egui::Context) {
    if ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
        return;
    }
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let rect = ctx.content_rect();
    let b = 5.0;
    let left = pos.x <= rect.left() + b;
    let right = pos.x >= rect.right() - b;
    let top = pos.y <= rect.top() + b;
    let bottom = pos.y >= rect.bottom() - b;
    let hit = match (left, right, top, bottom) {
        (true, _, true, _) => Some((
            egui::ResizeDirection::NorthWest,
            egui::CursorIcon::ResizeNwSe,
        )),
        (_, true, true, _) => Some((
            egui::ResizeDirection::NorthEast,
            egui::CursorIcon::ResizeNeSw,
        )),
        (true, _, _, true) => Some((
            egui::ResizeDirection::SouthWest,
            egui::CursorIcon::ResizeNeSw,
        )),
        (_, true, _, true) => Some((
            egui::ResizeDirection::SouthEast,
            egui::CursorIcon::ResizeNwSe,
        )),
        (true, _, _, _) => Some((
            egui::ResizeDirection::West,
            egui::CursorIcon::ResizeHorizontal,
        )),
        (_, true, _, _) => Some((
            egui::ResizeDirection::East,
            egui::CursorIcon::ResizeHorizontal,
        )),
        (_, _, true, _) => Some((
            egui::ResizeDirection::North,
            egui::CursorIcon::ResizeVertical,
        )),
        (_, _, _, true) => Some((
            egui::ResizeDirection::South,
            egui::CursorIcon::ResizeVertical,
        )),
        _ => None,
    };
    if let Some((dir, cursor)) = hit {
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
        }
    }
}

#[derive(Clone, Copy)]
enum TitleButton {
    Minimize,
    Maximize,
    Restore,
    Close,
}

fn title_button(ui: &mut egui::Ui, kind: TitleButton, pal: &ArgusPalette) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(34.0, 28.0), egui::Sense::click());
    let hovered = resp.hovered();
    let is_close = matches!(kind, TitleButton::Close);
    let bg = if hovered && is_close {
        egui::Color32::from_rgb(196, 43, 28)
    } else if hovered {
        pal.hover
    } else {
        pal.window
    };
    if hovered {
        ui.painter()
            .rect_filled(rect.shrink2(egui::vec2(1.0, 2.0)), 4, bg);
    }
    let color = if hovered && is_close {
        egui::Color32::WHITE
    } else {
        pal.text
    };
    let c = rect.center();
    let stroke = egui::Stroke::new(1.3, color);
    let painter = ui.painter();
    match kind {
        TitleButton::Minimize => {
            painter.line_segment(
                [
                    egui::pos2(c.x - 5.0, c.y + 1.0),
                    egui::pos2(c.x + 5.0, c.y + 1.0),
                ],
                stroke,
            );
        }
        TitleButton::Maximize => {
            let r = egui::Rect::from_center_size(c, egui::vec2(10.0, 10.0));
            painter.rect_stroke(r, 0, stroke, egui::StrokeKind::Inside);
        }
        TitleButton::Restore => {
            let back =
                egui::Rect::from_min_size(egui::pos2(c.x - 2.0, c.y - 5.0), egui::vec2(7.0, 7.0));
            let front =
                egui::Rect::from_min_size(egui::pos2(c.x - 5.0, c.y - 2.0), egui::vec2(7.0, 7.0));
            painter.rect_stroke(back, 0, stroke, egui::StrokeKind::Inside);
            painter.rect_filled(front, 0, bg);
            painter.rect_stroke(front, 0, stroke, egui::StrokeKind::Inside);
        }
        TitleButton::Close => {
            let d = 4.5;
            painter.line_segment(
                [egui::pos2(c.x - d, c.y - d), egui::pos2(c.x + d, c.y + d)],
                stroke,
            );
            painter.line_segment(
                [egui::pos2(c.x - d, c.y + d), egui::pos2(c.x + d, c.y - d)],
                stroke,
            );
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn busy_button(
    ui: &mut egui::Ui,
    busy: bool,
    enabled: bool,
    label: impl Into<egui::WidgetText>,
) -> egui::Response {
    let resp = ui.add_enabled(enabled, egui::Button::new(label));
    if busy && !enabled {
        resp.on_disabled_hover_text("正在处理中，请稍候")
    } else {
        resp
    }
}

fn mix_color(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    egui::Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

fn filled_button(
    ui: &mut egui::Ui,
    enabled: bool,
    label: &str,
    base: egui::Color32,
) -> egui::Response {
    let pal = palette_for(ui.visuals().dark_mode);
    if !enabled {
        return ui.add_enabled(false, egui::Button::new(label));
    }
    let dark = ui.visuals().dark_mode;
    let to = if dark {
        egui::Color32::WHITE
    } else {
        egui::Color32::BLACK
    };
    let hover = mix_color(base, to, if dark { 0.16 } else { 0.14 });
    let pressed = mix_color(base, to, if dark { 0.08 } else { 0.22 });
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        w.inactive.weak_bg_fill = base;
        w.inactive.bg_stroke = egui::Stroke::new(1.0, base);
        w.hovered.weak_bg_fill = hover;
        w.hovered.bg_stroke = egui::Stroke::new(1.0, hover);
        w.active.weak_bg_fill = pressed;
        w.active.bg_stroke = egui::Stroke::new(1.0, base);
        ui.add(egui::Button::new(
            egui::RichText::new(label).strong().color(pal.on_filled),
        ))
    })
    .inner
}

fn primary_button(ui: &mut egui::Ui, enabled: bool, label: &str) -> egui::Response {
    let pal = palette_for(ui.visuals().dark_mode);
    filled_button(ui, enabled, label, pal.accent)
}

fn danger_button(ui: &mut egui::Ui, enabled: bool, label: &str) -> egui::Response {
    let pal = palette_for(ui.visuals().dark_mode);
    filled_button(ui, enabled, label, pal.danger)
}

fn text_width(ui: &egui::Ui, text: &str, size: f32) -> f32 {
    ui.painter()
        .layout_no_wrap(
            text.to_owned(),
            egui::FontId::proportional(size),
            egui::Color32::WHITE,
        )
        .size()
        .x
}

fn fmt_stars(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}m", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{}k", n / 1_000)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn settings_hint(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(
        egui::RichText::new(text.into())
            .size(12.0)
            .color(ui.visuals().weak_text_color()),
    );
}

fn settings_section(ui: &mut egui::Ui, title: &str, hint: &str) {
    let pal = palette_for(ui.visuals().dark_mode);
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let (bar, _) = ui.allocate_exact_size(egui::vec2(3.0, 14.0), egui::Sense::hover());
        ui.painter()
            .rect_filled(bar, egui::CornerRadius::same(2), pal.accent);
        ui.label(
            egui::RichText::new(title)
                .strong()
                .size(14.0)
                .color(pal.accent),
        );
    });
    if !hint.is_empty() {
        settings_hint(ui, hint);
    }
    ui.add_space(2.0);
}

fn settings_grid(id: &str) -> egui::Grid {
    egui::Grid::new(id)
        .num_columns(2)
        .spacing([14.0, 8.0])
        .min_col_width(104.0)
}

fn settings_slider_u32(
    ui: &mut egui::Ui,
    value: &mut u32,
    range: std::ops::RangeInclusive<i32>,
    suffix: &str,
) {
    let mut v = (*value).min(i32::MAX as u32) as i32;
    if ui
        .add(egui::Slider::new(&mut v, range).suffix(suffix))
        .changed()
    {
        *value = v.max(0) as u32;
    }
}

fn settings_slider_u64(
    ui: &mut egui::Ui,
    value: &mut u64,
    range: std::ops::RangeInclusive<i32>,
    suffix: &str,
) {
    let mut v = (*value).min(i32::MAX as u64) as i32;
    if ui
        .add(egui::Slider::new(&mut v, range).suffix(suffix))
        .changed()
    {
        *value = v.max(0) as u64;
    }
}

fn settings_slider_usize(
    ui: &mut egui::Ui,
    value: &mut usize,
    range: std::ops::RangeInclusive<i32>,
    suffix: &str,
) {
    let mut v = (*value).min(i32::MAX as usize) as i32;
    if ui
        .add(egui::Slider::new(&mut v, range).suffix(suffix))
        .changed()
    {
        *value = v.max(1) as usize;
    }
}

impl App {
    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut open = true;
        let dark = match self.draft.theme_mode {
            1 => false,
            2 => true,
            _ => ctx
                .system_theme()
                .map(|t| t == egui::Theme::Dark)
                .unwrap_or(false),
        };
        let pal = palette_for(dark);
        egui::Window::new(
            egui::RichText::new("设置")
                .size(17.0)
                .strong()
                .color(pal.accent),
        )
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .min_width(700.0)
        .max_width(700.0)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            // 分类页签：一次只看一屏，不用在长列表里上下找
            let mut tab = self.settings_tab;
            ui.horizontal(|ui| {
                for (i, name) in SETTINGS_TABS.iter().enumerate() {
                    if argus_tab(ui, name, tab == i as u8, &pal).clicked() {
                        tab = i as u8;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    settings_hint(ui, "改动即时生效并保存");
                });
            });
            if tab != self.settings_tab {
                self.settings_tab = tab;
            }
            ui.separator();

            // 内容区上限固定：短页签随内容收起，长页签最多 480 高后滚动
            let body_h = 480.0;
            egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .max_height(body_h)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    match self.settings_tab {
                        0 => self.settings_page_schedule(ui),
                        1 => self.settings_page_notify(ui),
                        2 => self.settings_page_git(ui),
                        _ => self.settings_page_appearance(ui, ctx),
                    }
                    ui.add_space(8.0);
                });

            ui.separator();
            ui.horizontal(|ui| {
                let tab_name = SETTINGS_TABS
                    .get(self.settings_tab as usize)
                    .copied()
                    .unwrap_or("设置");
                if ui
                    .button("恢复本页默认")
                    .on_hover_text(format!("把「{tab_name}」里的设置项恢复为默认值"))
                    .clicked()
                {
                    self.reset_settings_tab(ctx);
                }
                if ui
                    .button("全部恢复默认")
                    .on_hover_text("恢复所有设置项（不影响已添加的项目）")
                    .clicked()
                {
                    self.reset_all_settings(ctx);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("关闭").clicked() {
                        self.show_settings = false;
                    }
                    settings_hint(ui, format!("git: {}", self.git_ver));
                });
            });
        });
        if !open {
            self.show_settings = false;
        }
    }

    fn settings_page_schedule(&mut self, ui: &mut egui::Ui) {
        let summary = match self.draft.interval_minutes {
            0 => "手动模式：只在点「立即检查」或用托盘菜单时检查".to_string(),
            m if m < 60 => format!("每 {m} 分钟自动检查一轮"),
            m if m % 60 == 0 => format!("每 {} 小时自动检查一轮", m / 60),
            m => format!("每 {} 小时 {} 分钟自动检查一轮", m / 60, m % 60),
        };

        settings_section(
            ui,
            "检查节奏",
            "定时器只负责发起检查，单个仓库卡住由「Git 行为」里的命令超时兜底",
        );
        settings_grid("set_schedule").show(ui, |ui| {
            ui.label("检查间隔");
            ui.horizontal(|ui| {
                settings_slider_u32(ui, &mut self.draft.interval_minutes, 0..=1440, " 分钟");
                for (label, value) in [("15 分", 15u32), ("30 分", 30), ("1 小时", 60), ("手动", 0)]
                {
                    let selected = self.draft.interval_minutes == value;
                    if ui
                        .add(egui::Button::new(label).selected(selected))
                        .clicked()
                    {
                        self.draft.interval_minutes = value;
                    }
                }
            });
            ui.end_row();
            ui.label("");
            settings_hint(ui, summary);
            ui.end_row();
            ui.label("并发数");
            ui.horizontal(|ui| {
                settings_slider_u32(ui, &mut self.draft.check_parallelism, 0..=32, " 个");
                settings_hint(ui, "0 = 按 CPU 核数自动（最多 32）");
            });
            ui.end_row();
            ui.label("启动时检查");
            ui.checkbox(&mut self.draft.check_on_start, "立即检查一次");
            ui.end_row();
        });

        settings_section(
            ui,
            "后台常驻",
            "不占窗口也能继续检查，关掉窗口不一定结束进程",
        );
        let tray_ok = self.tray.is_some();
        let close_hint = match self.draft.on_close {
            OnClose::Hide if tray_ok => "关闭窗口后留在托盘，右键托盘图标可立即检查或退出",
            OnClose::Hide => "当前没有托盘图标，关闭窗口会直接退出程序",
            OnClose::Minimize => "关闭窗口后缩到任务栏，点任务栏图标可以回来",
            OnClose::Exit => "关闭窗口即结束进程，定时检查也会停止",
        };
        settings_grid("set_background").show(ui, |ui| {
            ui.label("开机自启");
            let mut autostart = self.draft.autostart;
            if ui
                .checkbox(&mut autostart, "随 Windows 开机启动（带 --background）")
                .changed()
            {
                self.apply_autostart(autostart);
            }
            ui.end_row();
            ui.label("关闭窗口时");
            egui::ComboBox::from_id_salt("set_close")
                .selected_text(self.draft.on_close.label())
                .width(260.0)
                .show_ui(ui, |ui| {
                    for v in [OnClose::Hide, OnClose::Minimize, OnClose::Exit] {
                        ui.selectable_value(&mut self.draft.on_close, v, v.label());
                    }
                });
            ui.end_row();
            ui.label("");
            settings_hint(ui, close_hint);
            ui.end_row();
        });
    }

    fn settings_page_notify(&mut self, ui: &mut egui::Ui) {
        settings_section(
            ui,
            "更新提醒",
            "有仓库落后时在屏幕角落弹一张小卡片，点卡片能直达项目",
        );
        settings_grid("set_notify").show(ui, |ui| {
            ui.label("启用弹窗");
            ui.checkbox(&mut self.draft.toast_enabled, "有更新时弹出提醒");
            ui.end_row();
            ui.label("显示时长");
            settings_slider_u32(ui, &mut self.draft.toast_seconds, 3..=120, " 秒");
            ui.end_row();
            ui.label("弹窗位置");
            egui::ComboBox::from_id_salt("set_toast_corner")
                .selected_text(self.draft.toast_corner.label())
                .width(180.0)
                .show_ui(ui, |ui| {
                    for v in [
                        Corner::BottomRight,
                        Corner::BottomLeft,
                        Corner::TopRight,
                        Corner::TopLeft,
                    ] {
                        ui.selectable_value(&mut self.draft.toast_corner, v, v.label());
                    }
                });
            ui.end_row();
            ui.label("弹窗宽度");
            ui.add(egui::Slider::new(&mut self.draft.toast_width, 260.0..=760.0).suffix(" px"));
            ui.end_row();
            ui.label("最多列出");
            settings_slider_usize(ui, &mut self.draft.toast_max_items, 1..=20, " 项");
            ui.end_row();
            ui.label("测试");
            if ui.button("弹一个测试通知").clicked() {
                self.toast = Some(ToastView {
                    title: "测试通知 · 样式预览".into(),
                    lines: vec![
                        "这是一个示例提醒".into(),
                        "project-x · 落后 3 个提交".into(),
                    ],
                    has_error: false,
                    until: Instant::now()
                        + Duration::from_secs(self.draft.toast_seconds.max(3) as u64),
                });
            }
            ui.end_row();
        });
        ui.add_space(4.0);
        settings_hint(
            ui,
            "弹窗位置与宽度对四个角落都生效，改完可以立刻点「弹一个测试通知」看效果。",
        );
    }

    fn settings_page_git(&mut self, ui: &mut egui::Ui) {
        settings_section(
            ui,
            "同步与更新",
            "fetch / pull 的具体行为，网络不通时优先调这里",
        );
        settings_grid("set_git").show(ui, |ui| {
            ui.label("更新方式");
            egui::ComboBox::from_id_salt("set_pull_mode")
                .selected_text(self.draft.pull_mode.label())
                .width(240.0)
                .show_ui(ui, |ui| {
                    for v in [PullMode::FastForward, PullMode::Rebase, PullMode::Merge] {
                        ui.selectable_value(&mut self.draft.pull_mode, v, v.label());
                    }
                });
            ui.end_row();
            ui.label("fetch 参数");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.draft.fetch_extra_args)
                        .hint_text("--prune")
                        .desired_width(240.0),
                );
                settings_hint(ui, "留空表示不加额外参数");
            });
            ui.end_row();
            ui.label("本地改动");
            ui.checkbox(
                &mut self.draft.auto_stash,
                "更新前自动 stash，pull 完再 pop",
            );
            ui.end_row();
            ui.label("命令超时");
            settings_slider_u64(ui, &mut self.draft.git_timeout_secs, 15..=1800, " 秒");
            ui.end_row();
            ui.label("GitHub Token");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.draft.github_token)
                        .hint_text("ghp_… 或 github_pat_…")
                        .password(true)
                        .desired_width(240.0),
                );
                settings_hint(ui, "只发给 api.github.com，用来突破 60 次/小时限额");
            });
            ui.end_row();
            ui.label("curl 代理");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.draft.curl_proxy)
                        .hint_text("http://127.0.0.1:7890")
                        .desired_width(240.0),
                );
                settings_hint(ui, "Star 与版本列表走 curl，不认上面的 git 代理开关");
            });
            ui.end_row();
            ui.label("忽略 git 代理");
            ui.checkbox(
                &mut self.draft.bypass_proxy,
                "跳过 http.proxy（失效代理会让 fetch 直接失败）",
            );
            ui.end_row();
            ui.label("镜像前缀");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.draft.mirror_prefix)
                        .hint_text("例如 https://gh-proxy.com/")
                        .desired_width(280.0),
                );
                settings_hint(ui, "留空 = 直连");
            });
            ui.end_row();
        });

        settings_section(
            ui,
            "克隆与扫描",
            "URL 项目落地成工作副本、批量扫描目录时用到",
        );
        settings_grid("set_clone").show(ui, |ui| {
            ui.label("克隆目录");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.draft.repos_dir).desired_width(240.0));
                if ui.button("默认").clicked() {
                    self.draft.repos_dir =
                        config::default_repos_dir().to_string_lossy().to_string();
                }
                if ui.button("打开").clicked() {
                    let _ = open::that(&self.draft.repos_dir);
                }
            });
            ui.end_row();
            ui.label("扫描深度");
            ui.horizontal(|ui| {
                settings_slider_u32(ui, &mut self.draft.scan_depth, 1..=6, " 层");
                settings_hint(ui, "扫描目录时最多往下找几层");
            });
            ui.end_row();
            ui.label("添加时克隆");
            ui.checkbox(
                &mut self.draft.auto_clone_on_add,
                "添加 URL 时立即克隆到本地",
            );
            ui.end_row();
        });
    }

    fn settings_page_appearance(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let busy = self.shared.lock().unwrap().busy;
        settings_section(ui, "外观", "只影响本机显示，不影响检查行为");
        settings_grid("set_look").show(ui, |ui| {
            ui.label("主题");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.draft.theme_mode, 0, "跟随系统");
                ui.selectable_value(&mut self.draft.theme_mode, 1, "浅色");
                ui.selectable_value(&mut self.draft.theme_mode, 2, "深色");
            });
            ui.end_row();
            ui.label("中文字体");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.draft.font_path)
                        .hint_text("留空自动探测 (simhei/msyh…)")
                        .desired_width(240.0),
                );
                if ui.button("重新加载").clicked() {
                    let p = self.draft.font_path.clone();
                    install_fonts(ctx, &p);
                }
            });
            ui.end_row();
            ui.label("日志自动滚动");
            ui.checkbox(&mut self.draft.log_autoscroll, "日志面板始终显示最新记录");
            ui.end_row();
            ui.label("提交信息翻译");
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.draft.translate_logs, "鼠标悬停时翻译英文提交信息");
                settings_hint(ui, "走谷歌免费接口，需要能连外网或配好 curl 代理");
            });
            ui.end_row();
            ui.label("翻译密钥");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.draft.translate_key)
                        .hint_text("留空则用谷歌免费接口")
                        .password(true)
                        .desired_width(240.0),
                );
                settings_hint(ui, "填 Bing（Azure Translator）密钥后改用官方接口");
            });
            ui.end_row();
            ui.label("日志上限");
            ui.horizontal(|ui| {
                settings_slider_usize(ui, &mut self.draft.max_logs, 200..=20000, " 条");
                settings_hint(ui, "超出后丢弃最旧的记录");
            });
            ui.end_row();
        });

        settings_section(ui, "界面缩放", "整体放大或缩小，窗口大小和位置会记住");
        settings_grid("set_zoom").show(ui, |ui| {
            ui.label("缩放比例");
            ui.horizontal(|ui| {
                ui.add(
                    egui::Slider::new(&mut self.draft.zoom, 0.8..=1.4)
                        .suffix(" ×")
                        .step_by(0.05),
                );
                settings_hint(ui, "100% = 原始大小；改完立即生效");
            });
            ui.end_row();
            ui.label("窗口记忆");
            ui.horizontal(|ui| {
                settings_hint(
                    ui,
                    if self.draft.win_w >= 1.0 {
                        format!(
                            "{} × {}",
                            self.draft.win_w.round(),
                            self.draft.win_h.round()
                        )
                    } else {
                        "还没记录".to_string()
                    },
                );
                if ui.button("忘掉").clicked() {
                    self.draft.win_w = 0.0;
                    self.draft.win_h = 0.0;
                    self.draft.win_x = 0.0;
                    self.draft.win_y = 0.0;
                }
            });
            ui.end_row();
        });

        settings_section(ui, "数据与关于", "配置和日志都放在这个目录下");
        settings_grid("set_data").show(ui, |ui| {
            ui.label("Star 数");
            ui.horizontal(|ui| {
                let stars_running = self.shared.lock().unwrap().stars_progress.is_some();
                if busy_button(ui, busy, !busy && !stars_running, "补齐所有项目")
                    .on_hover_text("只查没有值或超过 6 小时的项目，已有值的不重复请求")
                    .clicked()
                {
                    let _ = self.tx.send(Cmd::LoadStarsAll);
                }
                settings_hint(ui, "进度见顶部状态栏与运行日志");
            });
            ui.end_row();
            ui.label("配置备份");
            ui.horizontal(|ui| {
                if ui.button("导出…").clicked() {
                    if let Some(path) = pick_save_path("导出 GitWatch 配置", "gitwatch-config.json")
                    {
                        let star_rate_limited_until = {
                            let s = self.shared.lock().unwrap();
                            worker::star_limit_epoch(&s)
                        };
                        let cfg = config::Config {
                            settings: self.draft.clone(),
                            projects: self.shared.lock().unwrap().projects.clone(),
                            next_id: 0,
                            star_rate_limited_until,
                        };
                        match config::export_to(&path, &cfg) {
                            Ok(()) => self.log(
                                LogLevel::Ok,
                                "配置",
                                format!("已导出到 {}", path.display()),
                            ),
                            Err(e) => self.log(LogLevel::Error, "配置", format!("导出失败: {e}")),
                        }
                    }
                }
                if ui.button("导入…").clicked() {
                    if let Some(path) = pick_file("选择要导入的 GitWatch 配置文件") {
                        match config::read_from(&path) {
                            Ok(cfg) => {
                                let (added, skipped) = {
                                    let mut s = self.shared.lock().unwrap();
                                    crate::model::merge_imported(&mut s.projects, cfg.projects)
                                };
                                self.log(
                                    LogLevel::Ok,
                                    "配置",
                                    format!("导入完成：新增 {added} 个，跳过 {skipped} 个已存在"),
                                );
                                self.save_now();
                            }
                            Err(e) => self.log(LogLevel::Error, "配置", format!("导入失败: {e}")),
                        }
                    }
                }
                settings_hint(ui, "导出含设置与项目列表；导入按名称去重，不动已有项目");
            });
            ui.end_row();
            ui.label("配置文件");
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(config::config_path().to_string_lossy().to_string())
                            .size(12.0),
                    )
                    .truncate(),
                );
                if ui.button("打开目录").clicked() {
                    let _ = open::that(config::data_dir());
                }
                if ui.button("打开配置").clicked() {
                    let _ = open::that(config::config_path());
                }
            });
            ui.end_row();
            ui.label("版本与下载");
            ui.horizontal(|ui| {
                if busy_button(ui, busy, !busy, "查看版本列表")
                    .on_hover_text("从 GitHub Releases 读取已发布的版本，一键打开下载页")
                    .clicked()
                {
                    self.show_releases = true;
                    self.send_action(Cmd::LoadReleases);
                }
                settings_hint(ui, format!("当前 {}", env!("CARGO_PKG_VERSION")));
            });
            ui.end_row();
            ui.label("版本");
            settings_hint(
                ui,
                format!("GitWatch {} · {}", env!("CARGO_PKG_VERSION"), self.git_ver),
            );
            ui.end_row();
        });
    }

    /// 开机自启需要同步写注册表，不能只改配置
    fn apply_autostart(&mut self, enabled: bool) {
        if self.draft.autostart == enabled {
            return;
        }
        self.draft.autostart = enabled;
        match crate::autostart::apply(enabled) {
            Ok(()) => self.log(
                LogLevel::Ok,
                "设置",
                if enabled {
                    "已启用开机自启"
                } else {
                    "已关闭开机自启"
                },
            ),
            Err(e) => self.log(LogLevel::Error, "设置", e),
        }
    }

    fn reset_settings_tab(&mut self, ctx: &egui::Context) {
        let d = Settings::default();
        match self.settings_tab {
            0 => {
                self.draft.interval_minutes = d.interval_minutes;
                self.draft.check_parallelism = d.check_parallelism;
                self.draft.check_on_start = d.check_on_start;
                self.draft.on_close = d.on_close;
                self.apply_autostart(d.autostart);
            }
            1 => {
                self.draft.toast_enabled = d.toast_enabled;
                self.draft.toast_seconds = d.toast_seconds;
                self.draft.toast_width = d.toast_width;
                self.draft.toast_corner = d.toast_corner;
                self.draft.toast_max_items = d.toast_max_items;
            }
            2 => {
                self.draft.pull_mode = d.pull_mode;
                self.draft.fetch_extra_args = d.fetch_extra_args;
                self.draft.git_timeout_secs = d.git_timeout_secs;
                self.draft.auto_stash = d.auto_stash;
                self.draft.bypass_proxy = d.bypass_proxy;
                self.draft.mirror_prefix = d.mirror_prefix;
                self.draft.github_token = d.github_token;
                self.draft.curl_proxy = d.curl_proxy;
                self.draft.repos_dir = config::default_repos_dir().to_string_lossy().to_string();
                self.draft.scan_depth = d.scan_depth;
                self.draft.auto_clone_on_add = d.auto_clone_on_add;
            }
            _ => {
                self.draft.theme_mode = d.theme_mode;
                self.draft.zoom = d.zoom;
                self.draft.win_w = d.win_w;
                self.draft.win_h = d.win_h;
                self.draft.win_x = d.win_x;
                self.draft.win_y = d.win_y;
                self.draft.font_path = d.font_path;
                self.draft.log_autoscroll = d.log_autoscroll;
                self.draft.log_panel_h = d.log_panel_h;
                self.draft.max_logs = d.max_logs;
                self.draft.translate_logs = d.translate_logs;
                self.draft.translate_key = d.translate_key.clone();
                install_fonts(ctx, &self.draft.font_path);
            }
        }
        let tab_name = SETTINGS_TABS
            .get(self.settings_tab as usize)
            .copied()
            .unwrap_or("设置");
        self.log(
            LogLevel::Info,
            "设置",
            format!("已恢复「{tab_name}」默认值"),
        );
    }

    fn reset_all_settings(&mut self, ctx: &egui::Context) {
        let d = Settings {
            repos_dir: config::default_repos_dir().to_string_lossy().to_string(),
            ..Default::default()
        };
        self.apply_autostart(d.autostart);
        self.draft = d;
        install_fonts(ctx, &self.draft.font_path);
        self.log(LogLevel::Info, "设置", "已恢复全部默认设置");
    }

    fn project_releases_window(&mut self, ctx: &egui::Context) {
        if !self.show_project_releases {
            return;
        }
        let selected_id = self.selected;
        let (data, release_err) = {
            let s = self.shared.lock().unwrap();
            let data = selected_id
                .and_then(|id| s.projects.iter().find(|p| p.id == id))
                .map(|p| (p.name.clone(), p.url.clone(), p.releases.clone()));
            let err = selected_id
                .and_then(|id| s.release_errors.get(&id).cloned())
                .unwrap_or_default();
            (data, err)
        };
        let Some((name, url, releases)) = data else {
            self.show_project_releases = false;
            return;
        };
        let busy = self.shared.lock().unwrap().busy;
        let mut open = true;
        egui::Window::new(format!("版本与下载 · {name}"))
            .open(&mut open)
            .collapsible(false)
            .default_width(560.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let pal = palette_for(ui.visuals().dark_mode);
                ui.horizontal(|ui| {
                    if busy_button(ui, busy, !busy, "刷新").clicked() {
                        if let Some(id) = self.selected {
                            self.send_action(Cmd::LoadProjectReleases(id));
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !url.is_empty() && ui.button("打开仓库页面").clicked() {
                            let _ = open::that(&url);
                        }
                    });
                });
                ui.separator();
                if releases.is_empty() {
                    if busy {
                        settings_hint(ui, "正在读取版本列表…");
                    } else if !release_err.is_empty() {
                        settings_hint(ui, format!("读取失败：{release_err}"));
                    } else {
                        settings_hint(ui, "还没有数据，点「刷新」读一次");
                    }
                    return;
                }
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| {
                        for r in releases.iter() {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(&r.tag).strong());
                                if r.prerelease {
                                    ui.label(
                                        egui::RichText::new("预览").size(12.0).color(pal.warn),
                                    );
                                }
                                if !r.published.is_empty() {
                                    ui.label(
                                        egui::RichText::new(&r.published)
                                            .size(12.0)
                                            .color(pal.muted),
                                    );
                                }
                                if r.size > 0 {
                                    ui.label(
                                        egui::RichText::new(fmt_size(r.size))
                                            .size(12.0)
                                            .color(pal.muted),
                                    );
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if !r.page.is_empty()
                                            && ui
                                                .button("页面")
                                                .on_hover_text(
                                                    "在浏览器里打开这个版本，能看到全部附件",
                                                )
                                                .clicked()
                                        {
                                            let _ = open::that(&r.page);
                                        }
                                        if r.url.is_empty() {
                                            ui.label(
                                                egui::RichText::new("无附件")
                                                    .size(12.0)
                                                    .color(pal.muted),
                                            );
                                        } else {
                                            if ui
                                                .button("下载")
                                                .on_hover_text(r.url.clone())
                                                .clicked()
                                            {
                                                let _ = open::that(&r.url);
                                            }
                                            if ui
                                                .button("复制")
                                                .on_hover_text("复制下载链接")
                                                .clicked()
                                            {
                                                ui.ctx().copy_text(r.url.clone());
                                            }
                                        }
                                    },
                                );
                            });
                            if r.assets.len() > 1 {
                                egui::CollapsingHeader::new(
                                    egui::RichText::new(format!("{} 个附件", r.assets.len()))
                                        .size(12.0),
                                )
                                .id_salt(format!("assets_{}", r.tag))
                                .show(ui, |ui| {
                                    for a in r.assets.iter() {
                                        ui.horizontal(|ui| {
                                            ui.label(egui::RichText::new(&a.name).size(12.0));
                                            if a.size > 0 {
                                                ui.label(
                                                    egui::RichText::new(fmt_size(a.size))
                                                        .size(12.0)
                                                        .color(pal.muted),
                                                );
                                            }
                                            if ui.button("下载").clicked() {
                                                let _ = open::that(&a.url);
                                            }
                                            if ui
                                                .button("复制")
                                                .on_hover_text("复制这个附件的下载链接")
                                                .clicked()
                                            {
                                                ui.ctx().copy_text(a.url.clone());
                                            }
                                        });
                                    }
                                });
                            }
                        }
                    });
            });
        if !open {
            self.show_project_releases = false;
        }
    }

    fn releases_window(&mut self, ctx: &egui::Context) {
        if !self.show_releases {
            return;
        }
        let (releases, busy, releases_error) = {
            let s = self.shared.lock().unwrap();
            (s.releases.clone(), s.busy, s.releases_error.clone())
        };
        let cur = env!("CARGO_PKG_VERSION");
        let mut open = true;
        egui::Window::new("版本与下载")
            .open(&mut open)
            .collapsible(false)
            .default_width(560.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let pal = palette_for(ui.visuals().dark_mode);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(format!("当前版本 {cur}")).size(12.0));
                    if busy_button(ui, busy, !busy, "刷新").clicked() {
                        self.send_action(Cmd::LoadReleases);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("打开 Releases 页面").clicked() {
                            let _ = open::that("https://github.com/JiGuilin/gitwatch/releases");
                        }
                    });
                });
                ui.separator();
                if releases.is_empty() {
                    if busy {
                        settings_hint(ui, "正在读取版本列表…");
                    } else if !releases_error.is_empty() {
                        settings_hint(ui, format!("读取失败：{releases_error}"));
                    } else {
                        settings_hint(ui, "还没有数据，点「刷新」读一次 GitHub Releases");
                    }
                    return;
                }
                egui::ScrollArea::vertical()
                    .max_height(300.0)
                    .show(ui, |ui| {
                        for r in releases.iter() {
                            ui.horizontal(|ui| {
                                let newer = r.tag.trim_start_matches('v') != cur;
                                ui.label(egui::RichText::new(&r.tag).strong().color(if newer {
                                    pal.warn
                                } else {
                                    pal.secondary
                                }));
                                if r.prerelease {
                                    ui.label(
                                        egui::RichText::new("预览").size(12.0).color(pal.warn),
                                    );
                                }
                                ui.label(
                                    egui::RichText::new(&r.published)
                                        .size(12.0)
                                        .color(pal.muted),
                                );
                                if r.size > 0 {
                                    ui.label(
                                        egui::RichText::new(fmt_size(r.size))
                                            .size(12.0)
                                            .color(pal.muted),
                                    );
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .button("下载")
                                            .on_hover_text(if r.name.is_empty() {
                                                r.url.clone()
                                            } else {
                                                format!("{} · {}", r.name, r.url)
                                            })
                                            .clicked()
                                        {
                                            let _ = open::that(&r.url);
                                        }
                                        if ui.button("复制").on_hover_text("复制下载链接").clicked()
                                        {
                                            ui.ctx().copy_text(r.url.clone());
                                        }
                                    },
                                );
                            });
                        }
                    });
            });
        if !open {
            self.show_releases = false;
        }
    }

    fn meta_window(&mut self, ctx: &egui::Context) {
        // 把草稿从 self 里取出来再写回去：留在 self 里每帧都会被重置，打一个字就丢
        let Some((id, mut tags, mut note)) = self.meta_edit.take() else {
            return;
        };
        let want_focus = self.meta_focus;
        self.meta_focus = false;
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        egui::Window::new("标签与备注")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("标签");
                let tags_resp = ui.add(
                    egui::TextEdit::singleline(&mut tags)
                        .hint_text("空格分隔，例如 工作 学习 待清理")
                        .desired_width(360.0),
                );
                if want_focus {
                    tags_resp.request_focus();
                }
                settings_hint(ui, "标签也会被左上角的筛选框匹配到");
                ui.add_space(6.0);
                ui.label("备注");
                ui.add(
                    egui::TextEdit::multiline(&mut note)
                        .desired_width(360.0)
                        .desired_rows(3),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("保存").clicked() {
                        save = true;
                    }
                    if ui.button("取消").clicked() {
                        cancel = true;
                    }
                });
            });
        if save {
            let list: Vec<String> = tags.split_whitespace().map(|t| t.to_string()).collect();
            self.save_project(id, |x| {
                x.tags = list;
                x.note = note.clone();
            });
        } else if !cancel && open {
            // 输入中的内容写回，下一帧接着用
            self.meta_edit = Some((id, tags, note));
        }
    }

    fn reset_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.confirm_reset else {
            return;
        };
        let target = {
            let s = self.shared.lock().unwrap();
            s.projects
                .iter()
                .find(|x| x.id == id)
                .map(|p| (p.name.clone(), p.path.clone(), p.branch.clone(), p.ahead))
        };
        let Some((name, path, branch, ahead)) = target else {
            self.confirm_reset = None;
            return;
        };
        let busy = self.shared.lock().unwrap().busy;
        let mut open = true;
        let mut cancel = false;
        let mut confirm = false;
        egui::Window::new("重置到远端")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(520.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new("会把本地分支硬重置到远端，本地提交与未提交改动都会丢弃。")
                        .strong(),
                );
                ui.add_space(4.0);
                egui::Grid::new("reset_grid")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("项目");
                        ui.label(if name.is_empty() { "(未命名)" } else { name.as_str() });
                        ui.end_row();
                        ui.label("目录");
                        ui.label(egui::RichText::new(&path).monospace().size(12.0));
                        ui.end_row();
                        ui.label("分支");
                        ui.label(if branch.is_empty() { "自动" } else { branch.as_str() });
                        ui.end_row();
                        ui.label("会丢弃");
                        ui.label(format!("本地 {ahead} 个提交（执行前自动备份成 tag）"));
                        ui.end_row();
                    });
                ui.add_space(6.0);
                settings_hint(
                    ui,
                    "执行前会打一个 gitwatch-backup-<时间> 的 tag，想找回旧提交：git reset --hard <tag>",
                );
                ui.add_space(6.0);
                ui.checkbox(&mut self.reset_ack, "我确认把本地重置到远端");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if danger_button(
                        ui,
                        self.reset_ack && !busy,
                        "重置",
                    )
                    .clicked()
                    {
                        confirm = true;
                    }
                    if ui.button("取消").clicked() {
                        cancel = true;
                    }
                });
            });
        if confirm {
            self.send_action(Cmd::ResetToRemote(id));
            self.log(
                LogLevel::Info,
                name.as_str(),
                format!("开始把 {path} 重置到远端"),
            );
            self.confirm_reset = None;
            self.reset_ack = false;
        } else if cancel || !open {
            self.confirm_reset = None;
            self.reset_ack = false;
        }
    }

    fn delete_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.confirm_delete else {
            return;
        };
        let target = {
            let s = self.shared.lock().unwrap();
            s.projects
                .iter()
                .find(|x| x.id == id)
                .map(|p| (p.name.clone(), p.path.clone()))
        };
        let Some((name, path)) = target else {
            self.confirm_delete = None;
            return;
        };
        let busy = self.shared.lock().unwrap().busy;
        let mut open = true;
        let mut cancel = false;
        let mut confirm = false;
        egui::Window::new("删除本地文件夹")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(520.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new("会把磁盘上的工作副本整个删掉，删了就找不回来。").strong(),
                );
                ui.add_space(4.0);
                egui::Grid::new("del_grid")
                    .num_columns(2)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("项目");
                        ui.label(if name.is_empty() {
                            "(未命名)"
                        } else {
                            name.as_str()
                        });
                        ui.end_row();
                        ui.label("目录");
                        ui.label(egui::RichText::new(&path).monospace().size(12.0));
                        ui.end_row();
                        ui.label("删除后");
                        ui.label("项目仍留在列表里，可以重新克隆或移除");
                        ui.end_row();
                    });
                ui.add_space(6.0);
                settings_hint(ui, "未提交的改动会跟着目录一起删掉，不进回收站。");
                ui.add_space(6.0);
                ui.checkbox(&mut self.delete_ack, "我确认删除这个目录");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if danger_button(ui, self.delete_ack && !busy, "删除").clicked() {
                        confirm = true;
                    }
                    if ui.button("取消").clicked() {
                        cancel = true;
                    }
                });
            });
        if confirm {
            self.send_action(Cmd::DeleteLocal(id));
            self.log(
                LogLevel::Info,
                name.as_str(),
                format!("开始删除本地文件夹 {path}"),
            );
            self.confirm_delete = None;
            self.delete_ack = false;
        } else if cancel || !open {
            self.confirm_delete = None;
            self.delete_ack = false;
        }
    }

    fn add_window(&mut self, ctx: &egui::Context) {
        if !self.show_add {
            return;
        }
        let mut open = true;
        let mut do_add = false;
        let want_focus = self.add_focus;
        self.add_focus = false;
        egui::Window::new("添加项目")
            .open(&mut open)
            .resizable(false)
            .default_width(520.0)
            .show(ctx, |ui| {
                let pal = palette_for(ui.visuals().dark_mode);
                ui.label("填入 git 仓库地址，或本地已 clone 的目录路径：");
                let input_resp = ui.add(
                    egui::TextEdit::singleline(&mut self.add_input)
                        .hint_text("https://github.com/owner/repo  或  D:\\code\\repo")
                        .desired_width(f32::INFINITY),
                );
                if want_focus {
                    input_resp.request_focus();
                }
                if input_resp.changed() {
                    self.add_error.clear();
                }
                if !self.add_error.is_empty() {
                    ui.label(
                        egui::RichText::new(&self.add_error)
                            .size(12.0)
                            .color(pal.danger),
                    );
                }
                if input_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    do_add = true;
                }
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
                    if primary_button(ui, true, "添加").clicked() {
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
                self.add_error = "请先填入地址或路径".to_string();
                self.add_focus = true;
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
                let path = PathBuf::from(&v);
                if !is_repo(&path) {
                    self.add_error =
                        format!("找不到 Git/SVN 仓库：{v}（需要已有 .git 或 .svn 目录）");
                    self.add_focus = true;
                    self.log(LogLevel::Warn, "添加", self.add_error.clone());
                    return;
                }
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
        let dark = match self.draft.theme_mode {
            1 => false,
            2 => true,
            _ => ctx
                .system_theme()
                .map(|t| t == egui::Theme::Dark)
                .unwrap_or(false),
        };
        let pal = palette_for(dark);
        let (bg, accent, title_color, line_color) = if toast.has_error {
            (pal.surface, pal.danger, pal.danger, pal.text)
        } else {
            (pal.surface, pal.accent, pal.text, pal.text)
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
                        ui.label(egui::RichText::new("GitWatch").size(12.0).color(pal.muted));
                        ui.label(
                            egui::RichText::new(&title)
                                .size(15.0)
                                .strong()
                                .color(title_color),
                        );
                    });
                    ui.add_space(4.0);
                    for line in lines.iter() {
                        ui.label(egui::RichText::new(line).size(13.0).color(line_color));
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
