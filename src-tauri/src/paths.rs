use serde::Serialize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppPaths {
    pub exe_dir: PathBuf,
    pub base_dir: PathBuf,
    pub data_dir: PathBuf,
    pub webview2_dir: PathBuf,
    pub config_file: PathBuf,
    pub passwords_file: PathBuf,
    pub presets_file: PathBuf,
    pub tools_dir: PathBuf,
    pub is_debug_override: bool,
}

impl AppPaths {
    pub fn resolve() -> Result<Self, String> {
        let exe_path = std::env::current_exe()
            .map_err(|e| format!("无法获取当前可执行文件路径: {e}"))?;
        let exe_dir = exe_path
            .parent()
            .ok_or_else(|| "无法解析可执行文件所在目录".to_string())?
            .to_path_buf();

        let (base_dir, is_debug_override) = resolve_base_dir(&exe_dir);

        let data_dir = base_dir.join("data");
        let webview2_dir = data_dir.join("webview2");
        let config_file = data_dir.join("config.json");
        let passwords_file = data_dir.join("passwords.json");
        let presets_file = data_dir.join("presets.json");
        let tools_dir = base_dir.join("tools");

        Ok(Self {
            exe_dir,
            base_dir,
            data_dir,
            webview2_dir,
            config_file,
            passwords_file,
            presets_file,
            tools_dir,
            is_debug_override,
        })
    }

    /// 校验基准目录写权限并初始化 data/ 目录结构（禁止回退到 %APPDATA% / %LOCALAPPDATA%）
    pub fn ensure_writable_and_init(&self) -> Result<(), String> {
        if let Err(e) = fs::create_dir_all(&self.base_dir) {
            return Err(format!(
                "程序数据目录不可写（{}）：{e}。\n请将 SmartExtractor 移动到具有写权限的目录（如 D:\\Tools\\SmartExtractor\\），不要放在 Program Files 等只读目录。",
                self.base_dir.display()
            ));
        }

        check_dir_writable(&self.base_dir).map_err(|e| {
            format!(
                "程序所在目录没有写入权限（{}）：{e}。\nSmartExtractor 采用纯绿色便携存储（不写入 %APPDATA%），请将整个文件夹移动到可写目录后再运行。",
                self.base_dir.display()
            )
        })?;

        fs::create_dir_all(&self.data_dir)
            .map_err(|e| format!("创建 data 目录失败 ({}): {e}", self.data_dir.display()))?;
        fs::create_dir_all(&self.webview2_dir).map_err(|e| {
            format!(
                "创建 WebView2 便携缓存目录失败 ({}): {e}",
                self.webview2_dir.display()
            )
        })?;

        Ok(())
    }

    /// 候选外置工具目录（优先 .exe 同级 tools/，其次 base_dir/tools/）
    pub fn tool_search_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        let exe_tools = self.exe_dir.join("tools");
        dirs.push(exe_tools.clone());
        if self.tools_dir != exe_tools {
            dirs.push(self.tools_dir.clone());
        }
        // 同时兼容直接放在 .exe 同级目录的情况
        dirs.push(self.exe_dir.clone());
        if self.base_dir != self.exe_dir {
            dirs.push(self.base_dir.clone());
        }
        dirs
    }
}

#[cfg(debug_assertions)]
fn resolve_base_dir(exe_dir: &Path) -> (PathBuf, bool) {
    if let Ok(custom) = std::env::var("SMART_EXTRACTOR_DATA_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return (PathBuf::from(trimmed), true);
        }
    }
    // Debug 模式下优先使用工程根目录（避免 cargo clean 清理 target/debug/data）
    if let Some(manifest_dir) = option_env!("CARGO_MANIFEST_DIR") {
        let manifest_path = PathBuf::from(manifest_dir);
        if let Some(project_root) = manifest_path.parent() {
            return (project_root.to_path_buf(), true);
        }
    }
    (exe_dir.to_path_buf(), false)
}

#[cfg(not(debug_assertions))]
fn resolve_base_dir(exe_dir: &Path) -> (PathBuf, bool) {
    // Release 便携版严格绑定 .exe 同级目录
    (exe_dir.to_path_buf(), false)
}

pub fn check_dir_writable(dir: &Path) -> Result<(), String> {
    let probe = dir.join(format!(".se_write_probe_{}", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&probe)
        .map_err(|e| e.to_string())?;
    file.write_all(b"ok").map_err(|e| e.to_string())?;
    drop(file);
    let _ = fs::remove_file(&probe);
    Ok(())
}

/// 原子写入 JSON：先写入同目录临时文件并刷盘，再通过 rename 替换，防止崩溃/断电写空文件
pub fn atomic_write_json<T: Serialize>(target: &Path, data: &T) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建目录失败 ({}): {e}", parent.display()))?;
    }

    let json = serde_json::to_string_pretty(data)
        .map_err(|e| format!("序列化 JSON 失败: {e}"))?;

    let tmp_name = format!(
        ".{}.{}.tmp",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("data"),
        uuid::Uuid::new_v4()
    );
    let tmp_path = target
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(tmp_name);

    {
        let mut f = fs::File::create(&tmp_path)
            .map_err(|e| format!("创建临时文件失败 ({}): {e}", tmp_path.display()))?;
        f.write_all(json.as_bytes())
            .map_err(|e| format!("写入临时文件失败 ({}): {e}", tmp_path.display()))?;
        f.sync_all()
            .map_err(|e| format!("刷盘临时文件失败 ({}): {e}", tmp_path.display()))?;
    }

    if let Err(e) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("原子替换文件失败 ({}): {e}", target.display()));
    }

    Ok(())
}

/// 在 WebView2 尚未初始化前弹出原生 Windows 错误提示框（如只读目录启动提示）
#[cfg(target_os = "windows")]
pub fn show_native_error_box(title: &str, message: &str) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut core::ffi::c_void,
            lp_text: *const u16,
            lp_caption: *const u16,
            u_type: u32,
        ) -> i32;
    }

    let text_wide: Vec<u16> = OsStr::new(message).encode_wide().chain(Some(0)).collect();
    let title_wide: Vec<u16> = OsStr::new(title).encode_wide().chain(Some(0)).collect();
    const MB_OK: u32 = 0x0000_0000;
    const MB_ICONERROR: u32 = 0x0000_0010;

    unsafe {
        MessageBoxW(
            core::ptr::null_mut(),
            text_wide.as_ptr(),
            title_wide.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(target_os = "windows"))]
pub fn show_native_error_box(title: &str, message: &str) {
    eprintln!("[{title}] {message}");
}
