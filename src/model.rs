use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Instant;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CheckState {
    #[default]
    Unknown,
    UpToDate,
    Behind,
    Ahead,
    Diverged,
    NoLocal,
    Error,
}

impl CheckState {
    pub fn label(self) -> &'static str {
        match self {
            CheckState::Unknown => "未检查",
            CheckState::UpToDate => "已是最新",
            CheckState::Behind => "有更新",
            CheckState::Ahead => "本地领先",
            CheckState::Diverged => "已分叉",
            CheckState::NoLocal => "仅远程跟踪",
            CheckState::Error => "检查失败",
        }
    }
    pub fn color(self) -> egui::Color32 {
        match self {
            CheckState::UpToDate => egui::Color32::from_rgb(64, 178, 108),
            CheckState::Behind => egui::Color32::from_rgb(232, 146, 44),
            CheckState::Ahead => egui::Color32::from_rgb(76, 154, 232),
            CheckState::Diverged => egui::Color32::from_rgb(196, 108, 214),
            CheckState::NoLocal => egui::Color32::from_rgb(140, 140, 150),
            CheckState::Error => egui::Color32::from_rgb(226, 84, 84),
            CheckState::Unknown => egui::Color32::from_rgb(140, 140, 150),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LogLevel {
    #[default]
    Info,
    Ok,
    Warn,
    Error,
}

impl LogLevel {
    pub fn tag(self) -> &'static str {
        match self {
            LogLevel::Info => "信息",
            LogLevel::Ok => "成功",
            LogLevel::Warn => "警告",
            LogLevel::Error => "错误",
        }
    }
    pub fn color(self) -> egui::Color32 {
        match self {
            LogLevel::Info => egui::Color32::from_rgb(170, 175, 185),
            LogLevel::Ok => egui::Color32::from_rgb(96, 196, 130),
            LogLevel::Warn => egui::Color32::from_rgb(232, 170, 60),
            LogLevel::Error => egui::Color32::from_rgb(232, 96, 96),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct LogEntry {
    pub ts: String,
    pub level: LogLevel,
    pub scope: String,
    pub msg: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Corner {
    BottomRight,
    BottomLeft,
    TopRight,
    TopLeft,
}

impl Corner {
    pub fn label(self) -> &'static str {
        match self {
            Corner::BottomRight => "右下角",
            Corner::BottomLeft => "左下角",
            Corner::TopRight => "右上角",
            Corner::TopLeft => "左上角",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum PullMode {
    FastForward,
    Rebase,
    Merge,
}

impl PullMode {
    pub fn label(self) -> &'static str {
        match self {
            PullMode::FastForward => "仅快进 (-ff-only)",
            PullMode::Rebase => "变基 (--rebase)",
            PullMode::Merge => "合并 (--no-rebase)",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum OnClose {
    Hide,
    Minimize,
    Exit,
}

impl OnClose {
    pub fn label(self) -> &'static str {
        match self {
            OnClose::Hide => "隐藏到托盘（后台继续检查）",
            OnClose::Minimize => "最小化到任务栏",
            OnClose::Exit => "直接退出",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    // 调度
    pub interval_minutes: u32,
    pub check_on_start: bool,
    pub autostart: bool,
    pub on_close: OnClose,

    // 通知
    pub toast_enabled: bool,
    pub toast_seconds: u32,
    pub toast_width: f32,
    pub toast_corner: Corner,
    pub toast_max_items: usize,

    // git
    pub git_timeout_secs: u64,
    pub fetch_extra_args: String,
    pub pull_mode: PullMode,
    /// 更新前自动 stash 本地未提交改动
    pub auto_stash: bool,
    pub bypass_proxy: bool,
    pub mirror_prefix: String,
    /// GitHub API Token（只发给 api.github.com，缓解 60 次/小时限额）
    pub github_token: String,
    /// curl 用的代理（Star / 版本列表走 curl，不认 git 的代理设置）
    pub curl_proxy: String,
    /// 悬停翻译英文提交信息（走 Google 免费接口，需要能连外网或配 curl 代理）
    pub translate_logs: bool,
    /// Bing（Azure Translator）密钥：填了就用官方接口，留空用谷歌免费接口
    pub translate_key: String,

    // 外观 / 数据
    /// 界面缩放，1.0 = 原始大小
    pub zoom: f32,
    /// 上次窗口大小与位置（0 = 不记忆）
    pub win_w: f32,
    pub win_h: f32,
    pub win_x: f32,
    pub win_y: f32,
    pub font_path: String,
    /// 主题模式：0 = 跟随系统，1 = 浅色，2 = 深色
    #[serde(default)]
    pub theme_mode: u8,
    pub max_logs: usize,
    /// 日志面板自动滚动到最新一条（默认开）
    pub log_autoscroll: bool,
    /// 下方运行日志面板高度（像素），拖动后记住
    pub log_panel_h: f32,
    pub repos_dir: String,
    pub auto_clone_on_add: bool,
    pub scan_depth: u32,
    /// 并发检查仓库数，0 = 自动
    pub check_parallelism: u32,
    /// 项目列表排序方式：0 添加顺序 / 1 名称 / 2 远程更新时间 / 3 Star 数 / 4 落后提交数 / 5 最近检查
    #[serde(default)]
    pub sort_mode: u8,
    /// 排序方向：true 降序（新的/大的在前）
    #[serde(default)]
    pub sort_desc: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            interval_minutes: 30,
            check_on_start: true,
            autostart: false,
            on_close: OnClose::Hide,
            toast_enabled: true,
            toast_seconds: 10,
            toast_width: 380.0,
            toast_corner: Corner::BottomRight,
            toast_max_items: 6,
            git_timeout_secs: 180,
            fetch_extra_args: "--prune".into(),
            pull_mode: PullMode::FastForward,
            auto_stash: false,
            bypass_proxy: true,
            mirror_prefix: String::new(),
            github_token: String::new(),
            curl_proxy: String::new(),
            translate_logs: true,
            translate_key: String::new(),
            zoom: 1.0,
            win_w: 0.0,
            win_h: 0.0,
            win_x: 0.0,
            win_y: 0.0,
            font_path: String::new(),
            theme_mode: 0,
            max_logs: 2000,
            log_autoscroll: true,
            log_panel_h: 130.0,
            repos_dir: String::new(),
            auto_clone_on_add: false,
            scan_depth: 3,
            check_parallelism: 8,
            sort_mode: 0,
            sort_desc: true,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RepoKind {
    #[default]
    Git,
    Svn,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Project {
    pub id: u64,
    pub name: String,
    pub url: String,
    pub path: String,
    pub kind: RepoKind,
    pub branch: String,
    pub enabled: bool,
    pub state: CheckState,
    pub behind: i64,
    pub ahead: i64,
    pub local_head: String,
    pub remote_head: String,
    pub last_check: String,
    pub last_error: String,
    /// 仅运行时使用：最近提交/版本日志
    #[serde(skip)]
    pub recent_log: Vec<String>,
    /// 仅运行时使用：当前操作提示（正在检查/更新/克隆/重置）；空 = 空闲
    #[serde(skip)]
    pub activity: String,
    /// 远程分支最新提交时间（YYYY-MM-DD HH:MM）
    #[serde(default)]
    pub remote_time: String,
    /// 最近一次成功拉取更新的时间
    #[serde(default)]
    pub last_update: String,
    /// 上次已通知过的远程 HEAD（用于通知去重）
    #[serde(default)]
    pub notified_remote_head: String,
    /// 上次已通知过的错误文本（用于通知去重）
    #[serde(default)]
    pub notified_error: String,
    /// 远程仓库的 Star 数（0 = 未知/未获取）
    #[serde(default)]
    pub stars: u64,
    /// Star 数的读取时间（YYYY-MM-DD HH:MM:SS）
    #[serde(default)]
    pub stars_at: String,
    /// 手动置顶：列表里始终排在最前
    #[serde(default)]
    pub pinned: bool,
    /// 仅运行时使用：本地副本是否可用（UI 每帧要读，不能每次 stat 磁盘）
    #[serde(skip)]
    pub local_ok: bool,
    /// 上次 Star 读取失败的时间：落盘保存，重启后不会立刻再撞限额
    #[serde(default)]
    pub stars_failed_at: String,
    /// 仅运行时使用：未提交改动的文件数（0 = 没有或没查）
    #[serde(skip)]
    pub dirty: usize,
    /// 仅运行时使用：读到的发布版本列表
    #[serde(skip)]
    pub releases: Vec<ReleaseInfo>,
    /// 标签：用来分类，搜索框也能匹配
    #[serde(default)]
    pub tags: Vec<String>,
    /// 备注
    #[serde(default)]
    pub note: String,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            url: String::new(),
            path: String::new(),
            kind: RepoKind::Git,
            branch: String::new(),
            enabled: true,
            state: CheckState::Unknown,
            behind: 0,
            ahead: 0,
            local_head: String::new(),
            remote_head: String::new(),
            last_check: String::new(),
            last_error: String::new(),
            recent_log: Vec::new(),
            activity: String::new(),
            remote_time: String::new(),
            last_update: String::new(),
            notified_remote_head: String::new(),
            notified_error: String::new(),
            stars: 0,
            stars_at: String::new(),
            pinned: false,
            local_ok: false,
            stars_failed_at: String::new(),
            dirty: 0,
            releases: Vec::new(),
            tags: Vec::new(),
            note: String::new(),
        }
    }
}

impl Project {
    pub fn is_checking(&self) -> bool {
        !self.activity.is_empty()
    }

    pub fn can_pull(&self) -> bool {
        self.local_ok && matches!(self.state, CheckState::Behind | CheckState::Diverged)
    }

    pub fn has_local(&self) -> bool {
        if self.path.is_empty() {
            return false;
        }
        let p = Path::new(&self.path);
        p.join(".git").exists() || p.join(".svn").exists()
    }

    /// 刷新 local_ok 缓存；检查、克隆、删除、加载配置后调用
    pub fn refresh_local(&mut self) {
        self.local_ok = self.has_local();
    }

    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            RepoKind::Git => "Git",
            RepoKind::Svn => "SVN",
        }
    }
}

pub fn detect_kind(dir: &Path) -> RepoKind {
    if dir.join(".git").exists() {
        RepoKind::Git
    } else if dir.join(".svn").exists() {
        RepoKind::Svn
    } else {
        RepoKind::Git
    }
}

pub fn is_any_repo(dir: &Path) -> bool {
    dir.join(".git").exists() || dir.join(".svn").exists()
}

pub fn short_sha(s: &str) -> String {
    let t = s.trim();
    if t.len() > 7 {
        t[..7].to_string()
    } else {
        t.to_string()
    }
}

/// 发布里的一个附件
#[derive(Clone, Debug, Default)]
pub struct AssetInfo {
    pub name: String,
    pub url: String,
    pub size: u64,
}

/// GitHub Releases 里的一条发布（只留界面上要显示的字段）
#[derive(Clone, Debug, Default)]
pub struct ReleaseInfo {
    pub tag: String,
    pub name: String,
    pub published: String,
    /// 默认下载地址（多附件时挑当前平台最合适的一个）
    pub url: String,
    pub size: u64,
    pub prerelease: bool,
    /// 版本页面，能看到全部附件
    pub page: String,
    pub assets: Vec<AssetInfo>,
}

#[derive(Clone, Debug, Default)]
pub struct PendingToast {
    pub title: String,
    pub lines: Vec<String>,
    pub has_error: bool,
}

#[derive(Default)]
pub struct Shared {
    pub settings: Settings,
    pub projects: Vec<Project>,
    pub logs: Vec<LogEntry>,
    pub pending_toast: Option<PendingToast>,
    pub busy: bool,
    /// 已排队或正在执行的后台操作数
    pub busy_count: usize,
    pub last_check_at: Option<Instant>,
    /// Star 补齐进度（已完成, 总数）；None = 没在跑
    pub stars_progress: Option<(usize, usize)>,
    /// 批量检查进度（已完成, 总数）
    pub check_progress: Option<(usize, usize)>,
    /// 批量检查当前阶段说明
    pub check_stage: String,
    /// 下一次自动检查时间
    pub next_check_at: Option<Instant>,
    /// Star API 触发限流后的全局暂停截止时间
    pub star_rate_limited_until: Option<Instant>,
    /// 已读取的发布列表（仅运行时）
    pub releases: Vec<ReleaseInfo>,
    /// GitWatch 发布列表读取失败的原因
    pub releases_error: String,
    /// 各项目版本列表读取失败的原因（项目 id -> 错误）
    pub release_errors: std::collections::HashMap<u64, String>,
    /// 每写一条日志加一：日志环形缓冲满员后长度不再变化，界面靠它判断要不要重建快照
    pub logs_seq: u64,
    /// 提交信息的译文缓存（原文 -> 中文）
    pub translations: std::collections::HashMap<String, String>,
    /// 正在翻译的原文，避免同一句并发请求
    pub translating: std::collections::HashSet<String>,
}

impl Shared {
    pub fn queue_busy(&mut self) {
        self.busy_count += 1;
        self.busy = true;
    }

    pub fn finish_busy(&mut self) {
        self.busy_count = self.busy_count.saturating_sub(1);
        self.busy = self.busy_count > 0;
    }

    pub fn log(&mut self, level: LogLevel, scope: &str, msg: impl Into<String>) {
        let entry = LogEntry {
            ts: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            level,
            scope: scope.to_string(),
            msg: msg.into(),
        };
        crate::logging::append_file(&entry);
        self.logs.push(entry);
        self.logs_seq = self.logs_seq.wrapping_add(1);
        let cap = self.settings.max_logs.max(100);
        if self.logs.len() > cap {
            let drop_n = self.logs.len() - cap;
            self.logs.drain(0..drop_n);
        }
    }
}

/// 导入配置时按名字合并：已存在的跳过，新项目补在后面并分配新 id
pub fn merge_imported(existing: &mut Vec<Project>, incoming: Vec<Project>) -> (usize, usize) {
    let mut added = 0;
    let mut skipped = 0;
    let mut next = existing.iter().map(|p| p.id).max().unwrap_or(0) + 1;
    for mut p in incoming {
        if existing
            .iter()
            .any(|x| !x.name.is_empty() && x.name == p.name)
        {
            skipped += 1;
            continue;
        }
        p.id = next;
        next += 1;
        existing.push(p);
        added += 1;
    }
    (added, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_imported_skips_known_names_and_fixes_ids() {
        let mut existing = vec![Project {
            id: 3,
            name: "a".into(),
            ..Default::default()
        }];
        let incoming = vec![
            Project {
                id: 1,
                name: "a".into(),
                ..Default::default()
            },
            Project {
                id: 2,
                name: "b".into(),
                ..Default::default()
            },
        ];
        let (added, skipped) = merge_imported(&mut existing, incoming);
        assert_eq!((added, skipped), (1, 1));
        assert_eq!(existing.len(), 2);
        assert_eq!(existing[1].name, "b");
        assert_eq!(existing[1].id, 4);
    }

    #[test]
    fn short_sha_truncates_only_long_input() {
        assert_eq!(short_sha("abcdef1234"), "abcdef1");
        assert_eq!(short_sha("abc"), "abc");
        assert_eq!(short_sha("   "), "");
    }

    #[test]
    fn busy_tracks_queued_and_running_actions() {
        let mut s = Shared::default();
        assert!(!s.busy);
        s.queue_busy();
        s.queue_busy();
        assert!(s.busy);
        s.finish_busy();
        assert!(s.busy);
        s.finish_busy();
        assert!(!s.busy);
    }
}
