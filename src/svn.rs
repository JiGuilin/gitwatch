use crate::git::{self, CheckResult, GitOut};
use crate::model::{CheckState, Project, Settings};
use std::path::PathBuf;
use std::time::Duration;

fn timeout_of(s: &Settings) -> Duration {
    Duration::from_secs(s.git_timeout_secs.clamp(10, 3600))
}

fn run(args: &[&str], cwd: Option<&PathBuf>, s: &Settings) -> GitOut {
    let mut v: Vec<String> = Vec::new();
    v.push("--non-interactive".to_string());
    for a in args {
        v.push((*a).to_string());
    }
    git::run_cmd("svn", cwd.map(|p| p.as_path()), &v, timeout_of(s))
}

/// 取 svn info 的某个字段；target 为空表示当前工作副本
fn show_item(cwd: Option<&PathBuf>, item: &str, target: Option<&str>, s: &Settings) -> String {
    let mut args: Vec<String> = vec!["info".into(), "--show-item".into(), item.into()];
    if let Some(t) = target {
        args.push(t.into());
    }
    let refs: Vec<&str> = args.iter().map(|x| x.as_str()).collect();
    let out = run(&refs, cwd, s);
    if out.ok {
        out.stdout.trim().to_string()
    } else {
        String::new()
    }
}

fn xml_unescape(v: &str) -> String {
    v.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// 从 XML 的 `<entry ...>` 起始标签取属性（属性可能换行，所以先截到 `>`）。
fn entry_attr(xml: &str, attr: &str) -> Option<String> {
    let start = xml.find("<entry")?;
    let rest = &xml[start..];
    let end = rest.find('>')?;
    let tag = &rest[..=end];
    let needle = format!("{attr}=\"");
    let p = tag.find(&needle)? + needle.len();
    let q = tag[p..].find('"')?;
    Some(xml_unescape(&tag[p..p + q]))
}

fn tag_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let p = xml.find(&open)? + open.len();
    let q = xml[p..].find(&close)?;
    Some(xml_unescape(xml[p..p + q].trim()))
}

/// 一次 `svn info --xml` 同时拿 revision + url，失败回退旧的逐字段命令。
fn local_info(path: &PathBuf, s: &Settings) -> (String, String) {
    let out = run(&["info", "--xml"], Some(path), s);
    if out.ok {
        if let Some(rev) = entry_attr(&out.stdout, "revision") {
            let url = tag_text(&out.stdout, "url").unwrap_or_default();
            return (rev, url);
        }
    }
    (
        show_item(Some(path), "revision", None, s),
        show_item(Some(path), "url", None, s),
    )
}

/// 一次远程 `svn info --xml -r HEAD` 同时拿 revision + commit date。
fn remote_info(target: &str, s: &Settings) -> (String, String) {
    let out = run(&["info", "--xml", "-r", "HEAD", target], None, s);
    if out.ok {
        if let Some(rev) = entry_attr(&out.stdout, "revision") {
            let date = tag_text(&out.stdout, "date").unwrap_or_default();
            return (rev, date);
        }
    }
    (
        show_item(None, "revision", Some(target), s),
        show_item(None, "last-changed-date", Some(target), s),
    )
}

fn norm_date(raw: &str) -> String {
    // 2026-12-07T11:20:33.123456Z -> 2026-12-07 11:20
    // 用 get(..16) 而不是切片：多字节字符正好压在第 16 字节上时切片会 panic
    let t = raw.trim();
    match t.get(..16) {
        Some(head) => head.replace('T', " "),
        None => t.to_string(),
    }
}

fn new_result(project: &Project) -> CheckResult {
    CheckResult {
        state: CheckState::Error,
        behind: 0,
        ahead: 0,
        local_head: project.local_head.clone(),
        remote_head: project.remote_head.clone(),
        branch: String::new(),
        url: project.url.clone(),
        note: String::new(),
        remote_time: String::new(),
        log_lines: Vec::new(),
        dirty: 0,
    }
}

pub fn check_local(project: &Project, s: &Settings) -> CheckResult {
    let mut res = new_result(project);
    let path = PathBuf::from(&project.path);
    if !path.join(".svn").exists() {
        res.note = "本地目录不是 SVN 工作副本".into();
        return res;
    }
    let (local_rev, local_url) = local_info(&path, s);
    if local_rev.is_empty() {
        res.note = "读取工作副本版本失败".into();
        return res;
    }
    if !local_url.is_empty() {
        res.url = local_url.clone();
    }
    let target = if local_url.is_empty() {
        res.url.clone()
    } else {
        local_url
    };
    if target.is_empty() {
        res.note = "无法确定 SVN 地址".into();
        return res;
    }
    let (remote_rev, remote_date) = remote_info(&target, s);
    if remote_rev.is_empty() {
        res.note = "读取远程版本失败（网络或地址不可用）".into();
        return res;
    }
    res.remote_time = norm_date(&remote_date);
    res.local_head = format!("r{}", local_rev.trim());
    res.remote_head = format!("r{}", remote_rev.trim());

    let l: i64 = local_rev.trim().parse().unwrap_or(-1);
    let r: i64 = remote_rev.trim().parse().unwrap_or(-1);
    if l < 0 || r < 0 {
        res.note = "版本号解析失败".into();
        return res;
    }
    if r > l {
        res.state = CheckState::Behind;
        res.behind = r - l;
        res.note = format!("落后 {} 个版本（r{} → r{}）", r - l, l, r);
    } else if r == l {
        res.state = CheckState::UpToDate;
        res.note = format!("已是最新（r{l}）");
    } else {
        res.state = CheckState::Ahead;
        res.note = format!("工作副本版本高于远程（r{l} > r{r}）");
    }
    res
}

pub fn check_remote(project: &Project, s: &Settings) -> CheckResult {
    let mut res = new_result(project);
    if project.url.trim().is_empty() {
        res.note = "缺少仓库地址".into();
        return res;
    }
    let url = project.url.trim().to_string();
    let (remote_rev, remote_date) = remote_info(&url, s);
    if remote_rev.is_empty() {
        res.note = "svn info 失败（网络或地址不可用）".into();
        return res;
    }
    res.remote_head = format!("r{}", remote_rev.trim());
    res.remote_time = norm_date(&remote_date);

    let prev = project.remote_head.trim().to_string();
    if prev.is_empty() {
        res.state = CheckState::UpToDate;
        res.note = format!("已记录基线 {}", res.remote_head);
    } else if prev == res.remote_head {
        res.state = CheckState::UpToDate;
        res.note = "已是最新".into();
    } else {
        res.state = CheckState::Behind;
        res.behind = 1;
        res.note = format!("远程有新提交 {prev} → {}", res.remote_head);
    }
    res
}

/// 读取最近版本日志（-q 只取头部信息）：r2 | admin | 2026-12-07 11:35
pub fn recent_log(target: &str, limit: usize, s: &Settings) -> Vec<String> {
    let n = limit.to_string();
    let out = run(&["log", "-l", &n, "-q", target], None, s);
    if !out.ok {
        return vec![format!(
            "读取版本日志失败: {}",
            git::first_line(&out.combined())
        )];
    }
    let mut lines = Vec::new();
    for raw in out.stdout.lines() {
        let t = raw.trim();
        if t.is_empty() || t.starts_with('-') {
            continue;
        }
        let parts: Vec<&str> = t.splitn(4, '|').map(|x| x.trim()).collect();
        if parts.len() >= 3 {
            let date = parts[2].split('(').next().unwrap_or("").trim();
            let date = date.split('.').next().unwrap_or(date).trim();
            let short: String = date.chars().take(16).collect();
            lines.push(format!("{} | {} | {}", parts[0], parts[1], short.trim()));
        } else {
            lines.push(t.to_string());
        }
    }
    lines
}

pub fn working_copy_url(path: &PathBuf, s: &Settings) -> String {
    show_item(Some(path), "url", None, s)
}

pub fn update(project: &Project, s: &Settings) -> GitOut {
    let path = PathBuf::from(&project.path);
    run(&["update"], Some(&path), s)
}

pub fn checkout(url: &str, dest: &std::path::Path, s: &Settings) -> GitOut {
    let dest_s = dest.to_string_lossy().to_string();
    run(&["checkout", url, &dest_s], None, s)
}

pub fn version() -> String {
    let out = git::run_cmd(
        "svn",
        None,
        &["--version".to_string(), "--quiet".to_string()],
        Duration::from_secs(15),
    );
    if out.ok {
        format!("svn {}", out.stdout.trim())
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::norm_date;

    #[test]
    fn norm_date_trims_to_minutes_and_survives_multibyte() {
        assert_eq!(norm_date("2026-12-07T11:20:33.123456Z"), "2026-12-07 11:20");
        assert_eq!(norm_date(" 2026-12-07T11:20:33Z "), "2026-12-07 11:20");
        assert_eq!(norm_date("2026-12-07"), "2026-12-07");
        assert_eq!(norm_date(""), "");
        // 21 个汉字 = 63 字节，第 16 字节落在字符中间：不能 panic，也不能切一半
        assert_eq!(
            norm_date("二〇二六年十二月七日十一点二十分"),
            "二〇二六年十二月七日十一点二十分"
        );
    }
}
