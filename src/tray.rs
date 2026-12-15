#[cfg(windows)]
mod imp {
    use std::sync::{Mutex, OnceLock};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    static EVENT_QUEUE: OnceLock<Mutex<Vec<Action>>> = OnceLock::new();

    fn queue() -> &'static Mutex<Vec<Action>> {
        EVENT_QUEUE.get_or_init(|| Mutex::new(Vec::new()))
    }

    pub const ID_SHOW: &str = "show";
    pub const ID_JUMP: &str = "jump";
    pub const ID_CHECK: &str = "check";
    pub const ID_QUIT: &str = "quit";

    #[derive(Clone, Copy, Debug)]
    pub enum Action {
        Show,
        JumpToDirty,
        CheckNow,
        Quit,
    }

    pub struct Tray {
        icon: TrayIcon,
        /// 上次显示的数量：只比"有没有"会漏掉 3 → 5 这种变化，tooltip 就一直是旧数
        count: std::sync::atomic::AtomicUsize,
    }

    fn make_icon() -> Icon {
        make_icon_rgb(false)
    }

    fn make_icon_alert() -> Icon {
        make_icon_rgb(true)
    }

    /// 绿色 = 一切正常，琥珀色 = 有项目落后
    fn make_icon_rgb(alert: bool) -> Icon {
        let size = 32u32;
        let mut rgba = vec![0u8; (size * size * 4) as usize];
        let cx = 15.5f32;
        let cy = 15.5f32;
        for y in 0..size {
            for x in 0..size {
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                let d = (dx * dx + dy * dy).sqrt();
                let i = ((y * size + x) * 4) as usize;
                if d <= 15.0 {
                    let edge = d > 13.5;
                    if alert {
                        rgba[i] = if edge { 40 } else { 70 };
                        rgba[i + 1] = if edge { 110 } else { 150 };
                        rgba[i + 2] = if edge { 20 } else { 40 };
                    } else {
                        rgba[i] = if edge { 30 } else { 46 };
                        rgba[i + 1] = if edge { 130 } else { 168 };
                        rgba[i + 2] = if edge { 84 } else { 104 };
                    }
                    rgba[i + 3] = 255;
                    let shaft = dx.abs() < 1.8 && dy > -6.0 && dy < 3.0;
                    let head = (3.0..6.5).contains(&dy) && dx.abs() < (7.0 - dy).max(0.0);
                    if (shaft || head) && d < 13.0 {
                        rgba[i] = 250;
                        rgba[i + 1] = 250;
                        rgba[i + 2] = 250;
                    }
                }
            }
        }
        Icon::from_rgba(rgba, size, size).expect("icon")
    }

    impl Tray {
        pub fn new() -> Option<Tray> {
            let menu = Menu::new();
            let show = MenuItem::with_id(ID_SHOW, "显示主界面", true, None);
            let jump = MenuItem::with_id(ID_JUMP, "显示有更新的项目", true, None);
            let check = MenuItem::with_id(ID_CHECK, "立即检查", true, None);
            let quit = MenuItem::with_id(ID_QUIT, "退出 GitWatch", true, None);
            let sep = PredefinedMenuItem::separator();
            let _ = menu.append(&show);
            let _ = menu.append(&jump);
            let _ = menu.append(&check);
            let _ = menu.append(&sep);
            let _ = menu.append(&quit);
            let icon = TrayIconBuilder::new()
                .with_tooltip("GitWatch · 仓库更新监视")
                .with_icon(make_icon())
                .with_menu(Box::new(menu))
                .build()
                .ok()?;
            Some(Tray {
                icon,
                count: std::sync::atomic::AtomicUsize::new(usize::MAX),
            })
        }

        /// 有更新时把图标换成琥珀色并在 tooltip 里报数；数量没变就不重复设置
        pub fn set_alert(&self, behind: usize) {
            use std::sync::atomic::Ordering;
            let want = behind > 0;
            if self.count.swap(behind, Ordering::Relaxed) == behind {
                return;
            }
            let tip = if want {
                format!("GitWatch · {behind} 个项目有更新")
            } else {
                "GitWatch · 仓库更新监视".to_string()
            };
            let _ = self.icon.set_tooltip(Some(&tip));
            let _ = self
                .icon
                .set_icon(Some(if want { make_icon_alert() } else { make_icon() }));
        }
    }

    pub fn install_waker(ctx: egui::Context) {
        std::thread::spawn(move || {
            let rx = MenuEvent::receiver();
            while let Ok(ev) = rx.recv() {
                let action = match ev.id.0.as_str() {
                    ID_SHOW => Some(Action::Show),
                    ID_JUMP => Some(Action::JumpToDirty),
                    ID_CHECK => Some(Action::CheckNow),
                    ID_QUIT => Some(Action::Quit),
                    _ => None,
                };
                if let Some(action) = action {
                    queue().lock().unwrap().push(action);
                    ctx.request_repaint();
                }
            }
        });
    }

    pub fn poll() -> Vec<Action> {
        std::mem::take(&mut *queue().lock().unwrap())
    }
}

#[cfg(not(windows))]
mod imp {
    #[derive(Clone, Copy, Debug)]
    pub enum Action {
        Show,
        JumpToDirty,
        CheckNow,
        Quit,
    }
    pub struct Tray;
    impl Tray {
        pub fn new() -> Option<Tray> {
            None
        }
        pub fn set_alert(&self, _behind: usize) {}
    }
    pub fn poll() -> Vec<Action> {
        Vec::new()
    }
    pub fn install_waker(_ctx: egui::Context) {}
}

pub use imp::{install_waker, poll, Action, Tray};
