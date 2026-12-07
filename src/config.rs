use crate::model::{Project, Settings};
use std::fs;
use std::path::PathBuf;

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
}

impl Default for Config {
    fn default() -> Self {
        let mut s = Settings::default();
        s.repos_dir = default_repos_dir().to_string_lossy().to_string();
        Self {
            settings: s,
            projects: Vec::new(),
            next_id: 1,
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
                };
                if c.next_id == 0 {
                    c.next_id = c.projects.iter().map(|p| p.id).max().unwrap_or(0) + 1;
                }
                c
            }
            Err(e) => {
                let _ = fs::rename(&path, path.with_extension("json.bad"));
                let mut c = Config::default();
                c.settings.max_logs = 2000;
                eprintln!("配置文件解析失败({e})，已备份并重建");
                c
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
    let path = config_path();
    let shape = FileShape {
        settings: cfg.settings.clone(),
        projects: cfg.projects.clone(),
        next_id: cfg.next_id,
    };
    let txt = serde_json::to_string_pretty(&shape)?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, txt)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}
