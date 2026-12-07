#[cfg(windows)]
mod imp {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
    use winreg::RegKey;

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE: &str = "GitWatch";

    fn exe_line() -> String {
        let exe = std::env::current_exe().unwrap_or_default();
        format!("\"{}\" --background", exe.display())
    }

    pub fn apply(enabled: bool) -> Result<(), String> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = hkcu
            .create_subkey_with_flags(RUN_KEY, KEY_READ | KEY_WRITE)
            .map_err(|e| format!("无法打开注册表启动项: {e}"))?;
        if enabled {
            key.set_value(VALUE, &exe_line())
                .map_err(|e| format!("写入开机启动失败: {e}"))?;
        } else {
            let _ = key.delete_value(VALUE);
        }
        Ok(())
    }

    pub fn enabled() -> bool {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        match hkcu.open_subkey_with_flags(RUN_KEY, KEY_READ) {
            Ok(key) => key.get_value::<String, _>(VALUE).is_ok(),
            Err(_) => false,
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn apply(_enabled: bool) -> Result<(), String> {
        Err("当前平台未实现开机自启".into())
    }
    pub fn enabled() -> bool {
        false
    }
}

pub use imp::{apply, enabled};

#[allow(dead_code)]
pub fn registry_state() -> bool {
    enabled()
}
