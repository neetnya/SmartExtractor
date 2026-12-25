use crate::paths::{atomic_write_json, AppPaths};
use serde::{Deserialize, Serialize};
use std::fs;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppConfig {
    /// 并发解压任务数（默认 2）
    pub concurrency: usize,
    /// 全局编码选择：auto | shift_jis | gbk | big5 | euc_kr | utf8
    pub encoding_mode: String,
    /// 自动识别时优先倾向日文 CP932 (Shift-JIS)
    pub prefer_cp932: bool,
    /// RAR 文件是否直接使用 UnRAR（默认关闭，优先 7z 并在失败时自动 fallback UnRAR）
    pub rar_use_unrar: bool,
    /// 输出位置模式：same_dir_folder | same_dir_direct | custom_dir
    pub output_mode: String,
    /// 自定义输出根目录（output_mode == custom_dir 时生效）
    pub custom_output_dir: Option<String>,
    /// 解压成功后对原包的操作：keep | trash
    pub after_extract_action: String,
    /// 试密链是否读取同目录旁车 .txt（同名.txt / pass.txt / 密码.txt）
    pub try_sidecar_txt: bool,
    /// 手动输对密码后是否自动存入明文 passwords.json
    pub auto_save_password: bool,
    /// 是否启用聪明套娃自动递归解压
    pub smart_nested: bool,
    /// 套娃最大递归深度（默认 3 层，.tar.gz 等组合格式不消耗配额）
    pub max_nested_depth: usize,
    /// 默认是否启用拍平输出（借父目录名防重名）
    pub default_flatten: bool,
    /// 当前默认选中的 WizTree 过滤预设 ID
    pub default_preset_id: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            concurrency: 2,
            encoding_mode: "auto".to_string(),
            prefer_cp932: true,
            rar_use_unrar: false,
            output_mode: "same_dir_folder".to_string(),
            custom_output_dir: None,
            after_extract_action: "keep".to_string(),
            try_sidecar_txt: true,
            auto_save_password: true,
            smart_nested: true,
            max_nested_depth: 3,
            default_flatten: false,
            default_preset_id: "all".to_string(),
        }
    }
}

impl AppConfig {
    pub fn sanitize(&mut self) {
        self.concurrency = self.concurrency.clamp(1, 8);
        self.max_nested_depth = self.max_nested_depth.clamp(1, 8);
        match self.encoding_mode.as_str() {
            "auto" | "shift_jis" | "gbk" | "big5" | "euc_kr" | "utf8" => {}
            _ => self.encoding_mode = "auto".to_string(),
        }
        match self.output_mode.as_str() {
            "same_dir_folder" | "same_dir_direct" | "custom_dir" => {}
            _ => self.output_mode = "same_dir_folder".to_string(),
        }
        match self.after_extract_action.as_str() {
            "keep" | "trash" => {}
            _ => self.after_extract_action = "keep".to_string(),
        }
    }

    pub fn load_or_init(paths: &AppPaths) -> Result<Self, String> {
        if paths.config_file.exists() {
            let content = fs::read_to_string(&paths.config_file)
                .map_err(|e| format!("读取配置文件失败: {e}"))?;
            let mut cfg: AppConfig = serde_json::from_str(&content).unwrap_or_default();
            cfg.sanitize();
            Ok(cfg)
        } else {
            let cfg = Self::default();
            atomic_write_json(&paths.config_file, &cfg)?;
            Ok(cfg)
        }
    }

    pub fn save(&self, paths: &AppPaths) -> Result<(), String> {
        let mut copy = self.clone();
        copy.sanitize();
        atomic_write_json(&paths.config_file, &copy)
    }
}

/// 预留：明文 UTF-8 JSON 本地高频密码本条目（阶段 2 使用，阶段 1 负责路径与初始化）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordEntry {
    pub password: String,
    pub note: String,
    pub hits: u64,
    pub last_used: Option<String>,
}

/// 迷你 WizTree 过滤预设（持久化于 data/presets.json）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilterPreset {
    pub id: String,
    pub name: String,
    pub categories: Vec<String>,
    pub exclude_patterns: Vec<String>,
}

pub fn load_presets(paths: &AppPaths) -> Result<Vec<FilterPreset>, String> {
    if !paths.presets_file.exists() {
        init_portable_data_files(paths)?;
    }
    let content = fs::read_to_string(&paths.presets_file)
        .map_err(|e| format!("读取 presets.json 失败: {e}"))?;
    let mut presets: Vec<FilterPreset> = serde_json::from_str(&content).unwrap_or_default();
    // 兼容旧版 presets.json 中 `"all"` 漏掉 `"junk"` 导致「全部文件」仍静默过滤 .tmp/.bak/.url 的问题
    if let Some(all_preset) = presets.iter_mut().find(|p| p.id == "all") {
        if !all_preset.categories.iter().any(|c| c == "junk") {
            all_preset.categories.push("junk".into());
        }
    }
    Ok(presets)
}

pub fn save_presets(paths: &AppPaths, presets: &[FilterPreset]) -> Result<(), String> {
    atomic_write_json(&paths.presets_file, &presets)
}

pub fn init_portable_data_files(paths: &AppPaths) -> Result<(), String> {
    if !paths.passwords_file.exists() {
        let empty: Vec<PasswordEntry> = Vec::new();
        atomic_write_json(&paths.passwords_file, &empty)?;
    }

    if !paths.presets_file.exists() {
        let defaults = vec![
            FilterPreset {
                id: "all".into(),
                name: "全部文件".into(),
                categories: vec![
                    "video".into(),
                    "image".into(),
                    "audio".into(),
                    "project".into(),
                    "document".into(),
                    "other".into(),
                    "junk".into(),
                ],
                exclude_patterns: vec![],
            },
            FilterPreset {
                id: "video_only".into(),
                name: "只要视频".into(),
                categories: vec!["video".into()],
                exclude_patterns: vec![],
            },
            FilterPreset {
                id: "video_image".into(),
                name: "视频 + 图片".into(),
                categories: vec!["video".into(), "image".into()],
                exclude_patterns: vec![],
            },
            FilterPreset {
                id: "no_junk".into(),
                name: "过滤系统垃圾".into(),
                categories: vec![
                    "video".into(),
                    "image".into(),
                    "audio".into(),
                    "project".into(),
                    "document".into(),
                    "other".into(),
                ],
                exclude_patterns: vec![
                    ".DS_Store".into(),
                    "Thumbs.db".into(),
                    "desktop.ini".into(),
                    "*.url".into(),
                    "__MACOSX/*".into(),
                ],
            },
        ];
        atomic_write_json(&paths.presets_file, &defaults)?;
    }

    Ok(())
}
