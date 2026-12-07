use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc() -> Option<PathBuf> {
    // 常见 Windows SDK 路径，取版本号最大的一个
    let base = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in std::fs::read_dir(base).ok()?.flatten() {
        let p = entry.path().join("x64").join("rc.exe");
        if p.is_file() {
            let ver = entry
                .file_name()
                .to_string_lossy()
                .split('.')
                .take(3)
                .filter_map(|s| s.parse::<u64>().ok())
                .fold(0u64, |acc, n| acc * 100 + n);
            if best.as_ref().map(|(v, _)| ver > *v).unwrap_or(true) {
                best = Some((ver, p));
            }
        }
    }
    best.map(|(_, p)| p)
}

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let Some(rc) = find_rc() else {
        println!("cargo:warning=未找到 rc.exe，跳过图标资源嵌入");
        return;
    };
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ico = std::fs::canonicalize("assets/icon.ico").expect("assets/icon.ico 缺失");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let parts: Vec<u64> = version
        .split('.')
        .map(|s| s.parse::<u64>().unwrap_or(0))
        .collect();
    let a = parts.first().copied().unwrap_or(0);
    let b = parts.get(1).copied().unwrap_or(0);
    let c = parts.get(2).copied().unwrap_or(0);

    let rc_src = format!(
        r#"1 ICON "{ico}"
1 VERSIONINFO
FILEVERSION {a},{b},{c},0
PRODUCTVERSION {a},{b},{c},0
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "080404b0"
    BEGIN
      VALUE "CompanyName", "JiGuilin"
      VALUE "FileDescription", "GitWatch - git 仓库更新监视"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "gitwatch"
      VALUE "OriginalFilename", "gitwatch.exe"
      VALUE "ProductName", "GitWatch"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x804, 1200
  END
END
"#,
        ico = ico.display(),
    );
    let rc_path = out.join("gitwatch.rc");
    std::fs::write(&rc_path, rc_src).expect("写 rc 文件失败");
    let res_path = out.join("gitwatch.res");
    let status = Command::new(&rc)
        .arg("/nologo")
        .arg("/c65001")
        .arg(format!("/fo{}", res_path.display()))
        .arg(&rc_path)
        .status()
        .expect("调用 rc.exe 失败");
    if !status.success() {
        println!("cargo:warning=rc.exe 编译资源失败，跳过图标");
        return;
    }
    println!("cargo:rustc-link-arg-bins={}", res_path.display());
}
