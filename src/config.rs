use crate::model::{Project, Settings};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

/// 后台任务和界面可能同时落盘，串行化写入避免临时文件互相覆盖
static WRITE_LOCK: Mutex<()> = Mutex::new(());

pub fn data_dir() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    let d = base.join("GitWatch");
    let _ = fs::create_dir_all(&d);
    d
}

pub fn log_dir() -> PathBuf {
    let d = data_dir().join("logs");
    let _ = fs::create_dir_all(&d);
    d
}

pub fn default_repos_dir() -> PathBuf {
    let d = data_dir().join("repos");
    let _ = fs::create_dir_all(&d);
    d
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

pub struct Config {
    pub settings: Settings,
    pub projects: Vec<Project>,
    pub next_id: u64,
    /// Star API 限流截止时间（Unix 秒）；0 = 未限流
    pub star_rate_limited_until: u64,
}

impl Default for Config {
    fn default() -> Self {
        let settings = Settings {
            repos_dir: default_repos_dir().to_string_lossy().to_string(),
            ..Default::default()
        };
        Self {
            settings,
            projects: Vec::new(),
            next_id: 1,
            star_rate_limited_until: 0,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct FileShape {
    #[serde(default)]
    settings: Settings,
    #[serde(default)]
    projects: Vec<Project>,
    #[serde(default)]
    next_id: u64,
    #[serde(default)]
    star_rate_limited_until: u64,
}

pub fn load() -> Config {
    let path = config_path();
    let mut cfg = match fs::read_to_string(&path) {
        Ok(txt) => match serde_json::from_str::<FileShape>(&txt) {
            Ok(f) => {
                let mut c = Config {
                    settings: f.settings,
                    projects: f.projects,
                    next_id: f.next_id,
                    star_rate_limited_until: f.star_rate_limited_until,
                };
                if c.next_id == 0 {
                    c.next_id = c.projects.iter().map(|p| p.id).max().unwrap_or(0) + 1;
                }
                c
            }
            Err(e) => {
                let _ = fs::rename(&path, path.with_extension("json.bad"));
                eprintln!("配置文件解析失败({e})，已备份并重建");
                Config::default()
            }
        },
        Err(_) => Config::default(),
    };
    if cfg.settings.repos_dir.trim().is_empty() {
        cfg.settings.repos_dir = default_repos_dir().to_string_lossy().to_string();
    }
    cfg
}

pub fn save(cfg: &Config) -> anyhow::Result<()> {
    write_to(&config_path(), cfg)
}

/// 导出到任意路径（备份 / 换机器）
pub fn export_to(path: &std::path::Path, cfg: &Config) -> anyhow::Result<()> {
    write_to(path, cfg)
}

/// 从导出的文件读回来
pub fn read_from(path: &std::path::Path) -> anyhow::Result<Config> {
    let txt = fs::read_to_string(path)?;
    let f: FileShape = serde_json::from_str(&txt)?;
    let mut next_id = f.next_id;
    if next_id == 0 {
        next_id = f.projects.iter().map(|p| p.id).max().unwrap_or(0) + 1;
    }
    Ok(Config {
        settings: f.settings,
        projects: f.projects,
        next_id,
        star_rate_limited_until: f.star_rate_limited_until,
    })
}

fn write_to(path: &std::path::Path, cfg: &Config) -> anyhow::Result<()> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let shape = FileShape {
        settings: cfg.settings.clone(),
        projects: cfg.projects.clone(),
        next_id: cfg.next_id,
        star_rate_limited_until: cfg.star_rate_limited_until,
    };
    let txt = serde_json::to_string_pretty(&shape)?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, txt)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gitwatch-{tag}-{}", std::process::id()));
        let _ = fs::create_dir_all(&d);
        d
    }

    #[test]
    fn write_then_read_round_trips_and_leaves_no_tmp_file() {
        let dir = tmp_dir("cfg");
        let path = dir.join("config.json");
        let cfg = Config {
            next_id: 7,
            star_rate_limited_until: 1_800_000_000,
            settings: Settings {
                interval_minutes: 42,
                ..Default::default()
            },
            ..Default::default()
        };
        write_to(&path, &cfg).expect("write");
        assert!(
            !dir.join("config.json.tmp").exists(),
            "临时文件应当被 rename 掉，不能留在磁盘上"
        );
        let back = read_from(&path).expect("read");
        assert_eq!(back.next_id, 7);
        assert_eq!(back.settings.interval_minutes, 42);
        assert_eq!(back.star_rate_limited_until, 1_800_000_000);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_from_derives_next_id_when_it_is_zero() {
        let dir = tmp_dir("cfg-id");
        let path = dir.join("config.json");
        fs::write(&path, r#"{"projects":[{"id":5,"name":"x"}],"next_id":0}"#).expect("seed");
        let cfg = read_from(&path).expect("read");
        assert_eq!(cfg.next_id, 6);
        assert_eq!(cfg.star_rate_limited_until, 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
