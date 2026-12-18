#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod autostart;
mod config;
mod git;
mod icon;
mod logging;
mod model;
mod probe;
mod svn;
mod tray;
mod worker;

use model::{CheckState, LogLevel, Shared};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let has = |name: &str| args.iter().any(|a| a == name);

    if let Some(i) = args.iter().position(|a| a == "--update") {
        let key = args.get(i + 1).cloned().unwrap_or_default();
        return update_command(&key);
    }

    if let Some(i) = args.iter().position(|a| a == "--log") {
        let key = args.get(i + 1).cloned().unwrap_or_default();
        return log_command(&key);
    }

    if let Some(i) = args.iter().position(|a| a == "--scan") {
        let dir = args.get(i + 1).cloned().unwrap_or_else(|| ".".to_string());
        return scan_command(&dir);
    }

    if has("--selftest") {
        return selftest();
    }
    if has("--check") {
        return headless_check();
    }
    if has("--help") || has("-h") {
        println!("GitWatch {}", env!("CARGO_PKG_VERSION"));
        println!("  (无参数)     启动图形界面");
        println!("  --background 启动并隐藏主窗口，仅在托盘/后台运行");
        println!("  --check      无界面检查一遍所有项目并打印结果");
        println!("  --selftest   自检（不检查网络）");
        println!("  --scan <dir> 扫描目录下所有 git 仓库并打印（不写入配置）");
        println!("  --log <名称> 打印某个项目最近的提交/版本日志");
        println!("  --update <名称> 立即更新该项目（与界面上「更新」等价）");
        return Ok(());
    }

    // 单实例：占住本地端口；已有实例则通知它把窗口唤到前台后退出
    let instance = match std::net::TcpListener::bind(("127.0.0.1", 47913)) {
        Ok(l) => Some(l),
        Err(_) => {
            use std::io::{Read, Write};
            let mut running = false;
            if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", 47913)) {
                let _ = s.write_all(b"show\n");
                let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                let mut buf = [0u8; 16];
                if let Ok(n) = s.read(&mut buf) {
                    running = buf[..n].starts_with(b"gitwatch");
                }
            }
            if running {
                println!("GitWatch 已在运行，已唤出已有窗口");
                return Ok(());
            }
            // 端口被别人占了：放弃单实例检查，照常启动，别让用户打不开程序
            println!("端口 47913 被占用且不是 GitWatch，本次跳过单实例检查");
            None
        }
    };

    let background = has("--background") || has("-b");
    let cfg = config::load();
    // 记住上次的窗口大小与位置
    let mut vb = eframe::egui::ViewportBuilder::default()
        .with_icon(icon::icon_data())
        .with_decorations(false)
        .with_inner_size([1120.0, 740.0])
        .with_min_inner_size([880.0, 560.0])
        .with_title(format!(
            "GitWatch {} · 仓库更新监视 · {}",
            env!("CARGO_PKG_VERSION"),
            chrono::Local::now().format("%Y-%m-%d")
        ));
    if cfg.settings.win_w >= 880.0 && cfg.settings.win_h >= 560.0 {
        vb = vb.with_inner_size([cfg.settings.win_w, cfg.settings.win_h]);
    }
    if cfg.settings.win_x != 0.0 || cfg.settings.win_y != 0.0 {
        vb = vb.with_position([cfg.settings.win_x, cfg.settings.win_y]);
    }
    let options = eframe::NativeOptions {
        viewport: vb,
        ..Default::default()
    };
    let r = eframe::run_native(
        "GitWatch",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, cfg, background, instance)))),
    );
    r.map_err(|e| anyhow::anyhow!("界面启动失败: {e}"))
}

fn selftest() -> anyhow::Result<()> {
    println!("== GitWatch 自检 ==");
    println!("版本       : {}", env!("CARGO_PKG_VERSION"));
    println!("配置目录   : {}", config::data_dir().display());
    println!("配置文件   : {}", config::config_path().display());
    println!("日志文件   : {}", logging::log_file_path().display());
    println!("git 版本   : {}", git::git_version());
    let cfg = config::load();
    println!(
        "已加载项目 : {} 个（间隔 {} 分钟，弹窗 {} 秒，位置 {}）",
        cfg.projects.len(),
        cfg.settings.interval_minutes,
        cfg.settings.toast_seconds,
        cfg.settings.toast_corner.label()
    );
    for p in cfg.projects.iter() {
        let local = p.has_local();
        println!(
            "  - {:<24} local={:<5} branch={:<10} {}",
            p.name,
            local,
            if p.branch.is_empty() {
                "auto"
            } else {
                p.branch.as_str()
            },
            if local {
                p.path.as_str()
            } else {
                p.url.as_str()
            }
        );
    }
    let next_id = cfg.projects.iter().map(|p| p.id).max().unwrap_or(0) + 1;
    config::save(&config::Config {
        settings: cfg.settings.clone(),
        projects: cfg.projects.clone(),
        next_id,
        star_rate_limited_until: cfg.star_rate_limited_until,
    })?;
    println!("配置回写   : OK");
    println!("自检完成");
    Ok(())
}

fn update_command(key: &str) -> anyhow::Result<()> {
    let cfg = config::load();
    let p = cfg
        .projects
        .iter()
        .find(|p| p.name == key || p.id.to_string() == key)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("找不到项目 {key}"))?;
    let s = cfg.settings.clone();

    if p.kind == model::RepoKind::Svn {
        let out = svn::update(&p, &s);
        println!(
            "{}",
            if out.ok {
                "svn update 成功"
            } else {
                "svn update 失败"
            }
        );
        println!("{}", out.combined());
        return Ok(());
    }

    // 和界面上的「更新」共用同一条 stash → pull → pop 路径
    let attempt = git::pull_with_stash(&p, &s);
    if let Some((is_error, why)) = attempt.skipped {
        if is_error {
            anyhow::bail!("{why}");
        }
        println!("{why}");
        return Ok(());
    }
    if attempt.stash_pop.is_some() {
        let list = attempt
            .dirty
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        println!("已暂存本地改动: {list}");
    }
    let out = attempt.pull;
    println!("pull {}", if out.ok { "成功" } else { "失败" });
    let text = out.combined();
    if !text.trim().is_empty() {
        println!("{text}");
    }
    if let Some(pop) = attempt.stash_pop {
        println!("恢复暂存: {}", if pop.ok { "成功" } else { "失败" });
    }
    Ok(())
}

fn log_command(key: &str) -> anyhow::Result<()> {
    let cfg = config::load();
    let p = cfg
        .projects
        .iter()
        .find(|p| p.name == key || p.id.to_string() == key)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("找不到项目 {key}"))?;
    let s = cfg.settings.clone();
    let lines = match p.kind {
        model::RepoKind::Svn => {
            let target = if !p.url.trim().is_empty() {
                p.url.clone()
            } else if p.has_local() {
                svn::working_copy_url(&std::path::PathBuf::from(&p.path), &s)
            } else {
                String::new()
            };
            if target.is_empty() {
                vec!["没有可读取的地址".to_string()]
            } else {
                svn::recent_log(&target, 10, &s)
            }
        }
        model::RepoKind::Git => {
            if !p.has_local() {
                vec!["仅 URL 跟踪，读不到提交信息".to_string()]
            } else {
                let path = std::path::PathBuf::from(&p.path);
                let branch = if p.branch.is_empty() {
                    git::current_branch(&path, &s).unwrap_or_default()
                } else {
                    p.branch.clone()
                };
                let range = if p.behind > 0 && !branch.is_empty() {
                    Some(format!("HEAD..origin/{branch}"))
                } else {
                    None
                };
                git::recent_commits(&path, range.as_deref(), 10, &s)
            }
        }
    };
    println!("{} 最近日志：", p.name);
    for l in lines {
        println!("  {l}");
    }
    Ok(())
}

fn scan_command(dir: &str) -> anyhow::Result<()> {
    let root = std::path::PathBuf::from(dir);
    if !root.is_dir() {
        anyhow::bail!("{} 不是目录", root.display());
    }
    let mut found = Vec::new();
    app::collect_repos(&root, 4, &mut found);
    println!("扫描 {} …", root.display());
    for p in &found {
        println!("  - {}", p.display());
    }
    println!("共 {} 个仓库（Git / SVN）", found.len());
    Ok(())
}

fn headless_check() -> anyhow::Result<()> {
    let cfg = config::load();
    let settings = cfg.settings.clone();
    let mut shared = Shared {
        settings: settings.clone(),
        projects: Vec::new(),
        logs: Vec::new(),
        pending_toast: None,
        busy: false,
        busy_count: 0,
        last_check_at: None,
        stars_progress: None,
        check_progress: None,
        check_stage: String::new(),
        next_check_at: None,
        star_rate_limited_until: worker::star_limit_from_epoch(cfg.star_rate_limited_until),
        logs_seq: 0,
        translations: Default::default(),
        translating: Default::default(),
        releases: Vec::new(),
        releases_error: String::new(),
        release_errors: Default::default(),
    };
    let mut changed = 0;
    println!(
        "检查 {} 个项目…",
        cfg.projects.iter().filter(|p| p.enabled).count()
    );
    for p in cfg.projects.iter().filter(|p| p.enabled) {
        let res = if p.has_local() {
            match p.kind {
                model::RepoKind::Svn => svn::check_local(p, &settings),
                model::RepoKind::Git => git::check_local(p, &settings),
            }
        } else if !p.url.is_empty() {
            match p.kind {
                model::RepoKind::Svn => svn::check_remote(p, &settings),
                model::RepoKind::Git => git::check_remote(p, &settings),
            }
        } else {
            continue;
        };
        let tag = match res.state {
            CheckState::Behind | CheckState::Diverged => {
                changed += 1;
                "更新"
            }
            CheckState::UpToDate => "最新",
            CheckState::Error => "错误",
            _ => "其它",
        };
        println!("  [{tag}] {:<24} {}", p.name, res.note);
        shared.log(LogLevel::Info, &p.name, res.note.clone());
    }
    println!("完成：{changed} 个项目有更新");
    Ok(())
}
