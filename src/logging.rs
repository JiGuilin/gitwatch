use crate::model::LogEntry;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

pub fn log_file_path() -> PathBuf {
    LOG_PATH
        .get_or_init(|| {
            let d = crate::config::log_dir();
            let _ = fs::create_dir_all(&d);
            d.join("gitwatch.log")
        })
        .clone()
}

pub fn append_file(e: &LogEntry) {
    let path = log_file_path();
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{} [{}] [{}] {}", e.ts, e.level.tag(), e.scope, e.msg);
    }
}
