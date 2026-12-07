use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc() -> Option<PathBuf> {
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
        println!("cargo:warning=未找到 rc.exe，跳过 exe 图标嵌入");
        return;
    };
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());

    // 把 ico 拷进 OUT_DIR，rc 用短文件名工作，避免 \\?\ 前缀与中文路径
    let ico_src = Path::new("assets/icon.ico");
    let ico_dst = out.join("app.ico");
    if std::fs::copy(ico_src, &ico_dst).is_err() {
        println!("cargo:warning=复制 icon.ico 失败，跳过 exe 图标嵌入");
        return;
    }

    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let parts: Vec<u64> = version.split('.').map(|s| s.parse().unwrap_or(0)).collect();
    let a = parts.first().copied().unwrap_or(0);
    let b = parts.get(1).copied().unwrap_or(0);
    let c = parts.get(2).copied().unwrap_or(0);

    let rc_src = format!(
        "1 ICON \"app.ico\"\n\
1 VERSIONINFO\n\
FILEVERSION {a},{b},{c},0\n\
PRODUCTVERSION {a},{b},{c},0\n\
FILEOS 0x40004L\n\
FILETYPE 0x1L\n\
BEGIN\n\
  BLOCK \"StringFileInfo\"\n\
  BEGIN\n\
    BLOCK \"080404b0\"\n\
    BEGIN\n\
      VALUE \"CompanyName\", \"JiGuilin\"\n\
      VALUE \"FileDescription\", \"GitWatch - git repo update watcher\"\n\
      VALUE \"FileVersion\", \"{version}\"\n\
      VALUE \"InternalName\", \"gitwatch\"\n\
      VALUE \"OriginalFilename\", \"gitwatch.exe\"\n\
      VALUE \"ProductName\", \"GitWatch\"\n\
      VALUE \"ProductVersion\", \"{version}\"\n\
    END\n\
  END\n\
  BLOCK \"VarFileInfo\"\n\
  BEGIN\n\
    VALUE \"Translation\", 0x804, 1200\n\
  END\n\
END\n"
    );
    std::fs::write(out.join("app.rc"), rc_src).expect("写 rc 文件失败");

    let res = out.join("app.res");
    let output = Command::new(&rc)
        .current_dir(&out)
        .arg("/nologo")
        .arg("/fo")
        .arg("app.res")
        .arg("app.rc")
        .output();
    match output {
        Ok(o) if o.status.success() => {
            println!("cargo:rustc-link-arg-bins={}", res.display());
        }
        Ok(o) => {
            println!(
                "cargo:warning=rc.exe 失败: {}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
        }
        Err(e) => println!("cargo:warning=无法执行 rc.exe: {e}"),
    }
}
