//! 轻量远程探测（只读，不写仓库）。
//!
//! GitHub 的 commits Atom 订阅是稳定可用的公开只读入口，不占 API 配额。
//! 这里只负责把「远程分支当前 SHA」批量取回来；任何解析失败或网络错误都返回
//! 空结果，由调用方回退到原来的 `git ls-remote` / `git fetch` 路径，保证正确性。

use crate::git;
use crate::model::Settings;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn valid_part(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// 只对公开 HTTPS GitHub 仓库生成 Atom 探测地址；其余 URL 一律返回 None。
pub fn github_atom_url(repo_url: &str, branch: &str) -> Option<String> {
    if !valid_part(branch) {
        return None;
    }
    let rest = repo_url.trim().strip_prefix("https://github.com/")?;
    if rest.contains('?') || rest.contains('#') || rest.contains('@') {
        return None;
    }
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let mut parts = rest.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    if parts.next().is_some() || !valid_part(owner) || !valid_part(repo) {
        return None;
    }
    Some(format!(
        "https://github.com/{owner}/{repo}/commits/{branch}.atom"
    ))
}

/// 从 Atom feed 的第一个 entry 读取最新提交 SHA。
pub fn parse_atom_head(body: &str) -> Option<String> {
    let first_entry = body
        .find("<entry>")
        .map(|i| &body[i..])
        .unwrap_or(body);
    let marker = "Grit::Commit/";
    let pos = first_entry.find(marker)? + marker.len();
    let sha = first_entry.get(pos..pos + 40)?;
    if sha.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(sha.to_ascii_lowercase())
    } else {
        None
    }
}

/// 批量探测 GitHub 分支最新 SHA。返回的 key 是项目 id。
/// 未成功探测的项目不会出现在结果里，调用方必须回退原检查逻辑。
pub fn probe_github(
    settings: &Settings,
    targets: &[(u64, String, String)],
    max_conns: usize,
) -> HashMap<u64, String> {
    let mut found = HashMap::new();
    if targets.is_empty() || !settings.mirror_prefix.trim().is_empty() {
        return found;
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "gitwatch-probe-{}-{}",
        std::process::id(),
        stamp
    ));
    if fs::create_dir_all(&dir).is_err() {
        return found;
    }

    let mut args: Vec<String> = vec![
        "-sS".into(),
        "-L".into(),
        "--parallel".into(),
        "--parallel-max".into(),
        max_conns.clamp(2, 16).to_string(),
        "--connect-timeout".into(),
        "10".into(),
        "--max-time".into(),
        "20".into(),
        "-H".into(),
        "User-Agent: gitwatch".into(),
    ];
    let proxy = settings.curl_proxy.trim();
    if !proxy.is_empty() {
        args.push("--proxy".into());
        args.push(proxy.to_string());
    }

    let mut files: Vec<(u64, PathBuf)> = Vec::new();
    for (id, url, branch) in targets {
        let Some(atom) = github_atom_url(url, branch) else {
            continue;
        };
        let path = dir.join(format!("{id}.txt"));
        args.push("-o".into());
        args.push(path.to_string_lossy().to_string());
        args.push(atom);
        files.push((*id, path));
    }
    if files.is_empty() {
        let _ = fs::remove_dir_all(&dir);
        return found;
    }

    let timeout = Duration::from_secs(settings.git_timeout_secs.clamp(10, 60));
    let _ = git::run_cmd("curl", None, &args, timeout);
    for (id, path) in files {
        if let Ok(body) = fs::read_to_string(&path) {
            if let Some(sha) = parse_atom_head(&body) {
                found.insert(id, sha);
            }
        }
    }
    let _ = fs::remove_dir_all(&dir);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atom_url_only_accepts_public_https_github_repos() {
        assert_eq!(
            github_atom_url("https://github.com/mixooo/Soranix.git", "main").as_deref(),
            Some("https://github.com/mixooo/Soranix/commits/main.atom")
        );
        assert_eq!(
            github_atom_url("https://github.com/a/b", "dev").as_deref(),
            Some("https://github.com/a/b/commits/dev.atom")
        );
        assert!(github_atom_url("https://github.com/a/b/c", "main").is_none());
        assert!(github_atom_url("git@github.com:a/b.git", "main").is_none());
        assert!(github_atom_url("https://gitee.com/a/b.git", "main").is_none());
        assert!(github_atom_url("https://github.com/a/b.git", "a/b").is_none());
        assert!(github_atom_url("https://github.com/a/../b.git", "main").is_none());
    }

    #[test]
    fn atom_parser_reads_first_entry_commit_sha() {
        let body = "<feed><entry><id>tag:github.com,2008:Grit::Commit/abcdef0123456789abcdef0123456789abcdef01</id></entry><entry><id>tag:github.com,2008:Grit::Commit/1111111111111111111111111111111111111111</id></entry></feed>";
        assert_eq!(
            parse_atom_head(body).as_deref(),
            Some("abcdef0123456789abcdef0123456789abcdef01")
        );
        assert!(parse_atom_head("<html>login</html>").is_none());
        assert!(parse_atom_head("<feed><entry>oops</entry></feed>").is_none());
    }
}
