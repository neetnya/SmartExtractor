use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use walkdir::WalkDir;

const WINDOWS_RESERVED_DEVICES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

const GENERIC_PARENT_DIRS: &[&str] = &[
    "video", "videos", "pic", "pics", "picture", "pictures", "img", "imgs", "image", "images",
    "cg", "cgs", "data", "file", "files", "media", "content", "src", "output", "out", "hd", "4k",
    "1080p", "720p", "mp4", "mov", "avi", "mkv", "audio", "sound", "voice", "bgm", "wav", "mp3",
    "psd", "zip", "rar", "7z", "動画", "画像", "音声", "高画質", "原画",
];

const MEANINGLESS_STEMS: &[&str] = &[
    "video", "movie", "clip", "main", "sample", "output", "final", "new", "untitled", "image",
    "img", "pic", "photo", "cg", "audio", "voice", "sound", "track", "file", "data", "demo",
    "preview", "full", "hd", "4k", "1080p", "720p", "uncensored", "無修正", "動画", "本編",
];

/// AI / 录屏 / 相机等机器生成的无语义文件名前缀（拍平时应借用语义父目录名以免丢失作品/角色信息）
const MACHINE_GENERATED_PREFIXES: &[&str] = &[
    "cleaned_",
    "comfyui_",
    "minimax_",
    "xuux",
    "wan2",
    "i2v_",
    "t2v_",
    "kling_",
    "runway_",
    "sora_",
    "img_",
    "vid_",
    "dsc_",
    "dcim_",
    "mov_",
    "pxl_",
    "rec_",
    "capture_",
    "render_",
    "output_",
    "export_",
    "screenrecording",
    "video_",
];

/// 游戏/程序本体特征扩展名：一旦存在即严禁拍平，防止破坏游戏运行目录结构
const GAME_OR_APP_FLATTEN_BLOCK_EXTS: &[&str] = &[
    "exe", "dll", "msi", "rpgmvp", "rpgmvo", "rpgmvm", "xp3", "pfs", "arc", "rpa", "pak",
    "rgssad", "rgss2a", "rgss3a", "wolf", "asar", "unity3d", "vpk", "pck", "swf", "nscr", "nsa",
];

#[derive(Debug, Clone)]
pub struct FinalizeStats {
    pub moved_files: usize,
    pub renamed_files: usize,
    pub stripped_shell_layers: usize,
    /// 若检测到游戏/软件本体而自动跳过拍平保护目录结构，记录原因
    pub skipped_flatten_reason: Option<String>,
    /// 本次实际落盘的目标文件绝对路径列表（用于防误拆二次扫描，避免 `same_dir_direct` 误扫父目录其他包）
    pub moved_destinations: Vec<PathBuf>,
}

/// Windows 文件名/目录段安全清洗：
/// - 替换非法字符 `\ / : * ? " < > |` 与控制字符为 `_`
/// - 剔除首尾空格与末尾点号
/// - 规避 Windows 保留设备名（CON/PRN/AUX/NUL/COM1-9/LPT1-9）
pub fn sanitize_windows_component(raw: &str) -> String {
    let replaced: String = raw
        .chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if (c as u32) < 0x20 => '_',
            _ => c,
        })
        .collect();

    let trimmed = replaced.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        return "unnamed".to_string();
    }

    let stem = trimmed.split('.').next().unwrap_or(trimmed);
    if WINDOWS_RESERVED_DEVICES
        .iter()
        .any(|d| d.eq_ignore_ascii_case(stem))
    {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    }
}

/// 对超过 235 UTF-16 字符的 Windows 绝对路径自动规范斜杠并附加 `\\?\` 扩展前缀兜底 MAX_PATH
/// 注意：Windows `\\?\` 禁用路径归一化，因此必须将 `/` 转为 `\` 且仅用于无 `.`/`..` 的绝对路径。
#[cfg(target_os = "windows")]
pub fn to_extended_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if raw.starts_with(r"\\?\") {
        return path.to_path_buf();
    }
    let normalized = raw.replace('/', "\\");
    if normalized.encode_utf16().count() < 235 {
        return PathBuf::from(&normalized);
    }
    let norm_path = Path::new(&normalized);
    if !norm_path.is_absolute()
        || norm_path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return PathBuf::from(&normalized);
    }
    if let Some(unc_rest) = normalized.strip_prefix(r"\\") {
        PathBuf::from(format!(r"\\?\UNC\{unc_rest}"))
    } else {
        PathBuf::from(format!(r"\\?\{normalized}"))
    }
}

#[cfg(not(target_os = "windows"))]
pub fn to_extended_path(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// 判断解压产物是否为游戏/软件程序本体（若为游戏本体，绝对禁止拍平！）
pub fn detect_structured_game_or_app(work_dir: &Path) -> Option<String> {
    let mut has_package_json = false;
    let mut has_index_html = false;
    let mut has_js_or_data_dir = false;

    for entry in WalkDir::new(work_dir).follow_links(false).into_iter().flatten() {
        let name_low = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if entry.file_type().is_dir() {
            if matches!(name_low.as_str(), "www" | "js" | "plugins" | "renpy") {
                has_js_or_data_dir = true;
            }
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        if name_low == "package.json" {
            has_package_json = true;
        } else if name_low == "index.html" {
            has_index_html = true;
        }

        if let Some(ext) = entry.path().extension().and_then(|s| s.to_str()) {
            let ext_low = ext.to_ascii_lowercase();
            if GAME_OR_APP_FLATTEN_BLOCK_EXTS.contains(&ext_low.as_str()) {
                return Some(format!("检测到 .{ext_low} 游戏/程序文件"));
            }
        }
    }

    if (has_package_json || has_index_html) && has_js_or_data_dir {
        return Some("检测到 Web/RPGMV 游戏工程目录结构".to_string());
    }

    None
}

/// 判断某目录是否为“仅含当前这一个压缩包（及其分卷）”的单包空壳子目录（且严格位于用户拖入根目录 `source_root` 之下）
/// 若是，则在拍平模式下可将产物直接上提到其父级合集目录（如 `xss 26.10\26.09\1.mp4` -> `xss 26.10\`），并在清空后自动删除空壳目录。
pub fn is_single_archive_shell_dir(
    archive_path: &Path,
    companion_volumes: &[String],
    source_root: &Path,
) -> bool {
    let Some(parent) = archive_path.parent() else {
        return false;
    };
    // 绝不越过用户拖入的根目录边界
    if parent == source_root || !parent.starts_with(source_root) {
        return false;
    }
    if parent.parent().is_none() {
        return false;
    }

    let mut allowed: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Some(n) = archive_path.file_name().and_then(|s| s.to_str()) {
        allowed.insert(n.to_ascii_lowercase());
    }
    for v in companion_volumes {
        if let Some(n) = Path::new(v).file_name().and_then(|s| s.to_str()) {
            allowed.insert(n.to_ascii_lowercase());
        }
    }

    let Ok(rd) = fs::read_dir(parent) else {
        return false;
    };
    for entry in rd.flatten() {
        let name_low = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name_low.starts_with(".se_tmp")
            || matches!(name_low.as_str(), ".ds_store" | "thumbs.db" | "desktop.ini")
        {
            continue;
        }
        // 目录内若还存在其他文件或子目录，则不是纯单包空壳目录
        if entry.path().is_dir() || !allowed.contains(&name_low) {
            return false;
        }
    }
    true
}

/// 若目录已变空（或仅剩系统垃圾文件），安全清理该空壳目录
pub fn remove_dir_if_effectively_empty(dir: &Path) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    let mut junk_files = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        let name_low = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if p.is_file() && matches!(name_low.as_str(), ".ds_store" | "thumbs.db" | "desktop.ini") {
            junk_files.push(p);
        } else {
            return false;
        }
    }
    for j in junk_files {
        let _ = fs::remove_file(j);
    }
    fs::remove_dir(dir).is_ok()
}

/// 检查 `work_dir` 内是否仅包含一个有语义的顶层单链目录（用于给 `1.mp4` 这类无意义伪装包名智能推断真实文件夹名）
pub fn detect_single_top_folder_name(work_dir: &Path) -> Option<String> {
    let rd = fs::read_dir(work_dir).ok()?;
    let mut dirs = Vec::new();
    let mut files = 0usize;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let low = name.to_ascii_lowercase();
        if low == "__macosx" || low == ".ds_store" || low == "thumbs.db" {
            continue;
        }
        let p = entry.path();
        if p.is_dir() {
            dirs.push(name);
        } else if p.is_file() {
            files += 1;
        }
    }
    if files == 0 && dirs.len() == 1 {
        let candidate = dirs.remove(0);
        if !is_generic_parent_dir(&candidate) {
            return Some(sanitize_windows_component(&candidate));
        }
    }
    None
}

/// 判断文件主干名是否为无意义名或机器生成名（如 `1`、`01`、`1014(1)`、`video`、`cleaned_MiniMax_H3_00793_`、`ComfyUI_00036_`）
pub fn is_meaningless_stem(stem: &str) -> bool {
    let s = stem.trim().to_ascii_lowercase();
    if s.is_empty() {
        return true;
    }
    if MEANINGLESS_STEMS.contains(&s.as_str()) {
        return true;
    }
    if MACHINE_GENERATED_PREFIXES
        .iter()
        .any(|pref| s.starts_with(pref))
    {
        return true;
    }
    // 纯数字或简单编号（如 1, 01, 001, 1014(1), 1-2, 01_02）
    if s.chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '_' | '-' | ' ' | '.' | '(' | ')' | '[' | ']'))
    {
        return true;
    }
    // 纯十六进制哈希/UUID（长度 >= 16 且全是 hex/连字符）
    if s.len() >= 16 && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-' || c == '_') {
        return true;
    }
    if let Some(rest) = s
        .strip_prefix("vid")
        .or_else(|| s.strip_prefix("img"))
        .or_else(|| s.strip_prefix("pic"))
        .or_else(|| s.strip_prefix("mov"))
        .or_else(|| s.strip_prefix("part"))
        .or_else(|| s.strip_prefix('v'))
        .or_else(|| s.strip_prefix('p'))
    {
        let r = rest.trim_start_matches(['_', '-', ' ']);
        if !r.is_empty() && r.chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    false
}

pub fn is_generic_parent_dir(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    low.is_empty() || GENERIC_PARENT_DIRS.contains(&low.as_str())
}

/// 向上跳过通用目录名（video/pic/img/cg/data/files 等），借用最近的有语义父目录名；若无子目录则返回 None
pub fn find_semantic_parent_dir(rel_file_path: &Path) -> Option<String> {
    let mut dirs: Vec<String> = Vec::new();
    if let Some(parent) = rel_file_path.parent() {
        for comp in parent.components() {
            if let Component::Normal(os) = comp {
                dirs.push(os.to_string_lossy().to_string());
            }
        }
    }
    for dir in dirs.into_iter().rev() {
        if !is_generic_parent_dir(&dir) {
            return Some(sanitize_windows_component(&dir));
        }
    }
    None
}

/// 将临时工作目录中的解压产物移动整理到最终目标目录：
/// - `flatten == true`：
///   1) 自动检测游戏/程序本体结构，一旦发现（`.exe`/`.dll`/`.rpgmvp`/`.xp3` 等）立即熔断保护，自动跳过拍平保持完整目录树！
///   2) 对视频/图片合集拍平时，剥离单链顶层壳后保留每个子专辑/角色父目录的语义信息（机器生成名如 `cleaned_MiniMax_*` / `1014(1)` / `1.mp4` 统一按 `<语义父目录>_01.mp4` 重命名，有意义名则附 `<语义父目录> - <原名>` 前缀防丢失归属）。
/// - `flatten == false`：自动剥离单链空壳目录 + 全路径段 Windows 非法字符清洗。
pub fn finalize_extracted_output(
    work_dir: &Path,
    target_dir: &Path,
    flatten: bool,
    strip_shell_layers: usize,
    fallback_base_name: &str,
) -> Result<FinalizeStats, String> {
    let target_ext = to_extended_path(target_dir);
    fs::create_dir_all(&target_ext)
        .map_err(|e| format!("创建目标输出目录失败 ({}): {e}", target_dir.display()))?;

    if flatten {
        if let Some(game_reason) = detect_structured_game_or_app(work_dir) {
            // 游戏/软件目录保护：最多剥离 1 层与目标目录同级的外壳，严禁深剥破坏如 `bin/` 等内部子目录
            let safe_strip = if strip_shell_layers == 0 {
                1
            } else {
                strip_shell_layers.min(1)
            };
            let mut stats = finalize_structured(work_dir, target_dir, safe_strip)?;
            stats.skipped_flatten_reason = Some(game_reason);
            return Ok(stats);
        }
        finalize_flattened(work_dir, target_dir, fallback_base_name)
    } else {
        finalize_structured(work_dir, target_dir, strip_shell_layers)
    }
}

fn finalize_flattened(
    work_dir: &Path,
    target_dir: &Path,
    fallback_base_name: &str,
) -> Result<FinalizeStats, String> {
    // 先沿纯单链顶层空壳下潜（例如 `26.09/2026.9.2 角色A/1.mp4` 先剥掉外层 `26.09/`）
    let mut effective_root = work_dir.to_path_buf();
    for _ in 0..4 {
        let Ok(rd) = fs::read_dir(&effective_root) else {
            break;
        };
        let mut sub_dirs = Vec::new();
        let mut real_files = 0usize;
        for entry in rd.flatten() {
            let p = entry.path();
            let name_low = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name_low == "__macosx" || name_low == ".ds_store" || name_low == "thumbs.db" {
                continue;
            }
            if p.is_dir() {
                sub_dirs.push(p);
            } else if p.is_file() {
                real_files += 1;
            }
        }
        // 仅当该唯一目录内部还有子目录时才剥离外层容器，避免把“单个作品文件夹”剥光丢失作品名
        if real_files == 0 && sub_dirs.len() == 1 {
            let only_dir = &sub_dirs[0];
            let has_child_dirs = fs::read_dir(only_dir)
                .map(|r| r.flatten().any(|e| e.path().is_dir()))
                .unwrap_or(false);
            if has_child_dirs {
                effective_root = only_dir.clone();
                continue;
            }
        }
        break;
    }

    let mut files: Vec<PathBuf> = WalkDir::new(&effective_root)
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .collect();
    files.sort();

    if files.is_empty() {
        return Ok(FinalizeStats {
            moved_files: 0,
            renamed_files: 0,
            stripped_shell_layers: 0,
            skipped_flatten_reason: None,
            moved_destinations: Vec::new(),
        });
    }

    struct PlannedMove {
        src: PathBuf,
        desired_stem: String,
        ext: String,
        was_renamed: bool,
    }

    let mut plans = Vec::with_capacity(files.len());
    let mut group_totals: HashMap<(String, String), usize> = HashMap::new();

    for src in files {
        let rel = src.strip_prefix(&effective_root).unwrap_or(&src).to_path_buf();
        let orig_stem = src
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".to_string());
        let ext = src
            .extension()
            .map(|s| sanitize_windows_component(&s.to_string_lossy()))
            .unwrap_or_default();

        let semantic_parent = find_semantic_parent_dir(&rel);
        let meaningless = is_meaningless_stem(&orig_stem);

        let (desired_stem, was_renamed) = match (semantic_parent, meaningless) {
            // 来自语义子文件夹（如 `2026.9.2 雛鶴あい`）+ 无意义/AI机器名 -> 直接借父目录名（同组多文件自动 _01/_02）
            (Some(parent), true) => (parent, true),
            // 来自语义子文件夹 + 原名有语义且未含父目录名 -> 保留父目录前缀防丢失归属
            (Some(parent), false) => {
                let clean_orig = sanitize_windows_component(&orig_stem);
                if clean_orig
                    .to_ascii_lowercase()
                    .contains(&parent.to_ascii_lowercase())
                {
                    (clean_orig, false)
                } else {
                    (format!("{parent} - {clean_orig}"), true)
                }
            }
            // 无子文件夹 + 无意义名 -> 借用压缩包/目标基础名
            (None, true) => (sanitize_windows_component(fallback_base_name), true),
            // 无子文件夹 + 原名有语义 -> 保持原名
            (None, false) => (sanitize_windows_component(&orig_stem), false),
        };

        let key = (
            desired_stem.to_ascii_lowercase(),
            ext.to_ascii_lowercase(),
        );
        *group_totals.entry(key).or_insert(0) += 1;

        plans.push(PlannedMove {
            src,
            desired_stem,
            ext,
            was_renamed,
        });
    }

    let mut group_counters: HashMap<(String, String), usize> = HashMap::new();
    let mut moved_files = 0usize;
    let mut renamed_files = 0usize;
    let mut moved_destinations = Vec::with_capacity(plans.len());

    for plan in plans {
        let key = (
            plan.desired_stem.to_ascii_lowercase(),
            plan.ext.to_ascii_lowercase(),
        );
        let group_count = *group_totals.get(&key).unwrap_or(&1);

        let candidate_stem = if group_count > 1 {
            let seq = group_counters.entry(key.clone()).or_insert(0);
            *seq += 1;
            sanitize_windows_component(&format!("{}_{:02}", plan.desired_stem, *seq))
        } else {
            sanitize_windows_component(&plan.desired_stem)
        };

        let dst = allocate_unique_file_path(target_dir, &candidate_stem, &plan.ext);
        let final_name_changed = plan.was_renamed
            || dst.file_name().map(|n| n.to_string_lossy().to_string())
                != plan.src.file_name().map(|n| n.to_string_lossy().to_string());

        move_file_same_vol_or_copy(&plan.src, &dst)?;
        moved_destinations.push(dst);
        moved_files += 1;
        if final_name_changed {
            renamed_files += 1;
        }
    }

    Ok(FinalizeStats {
        moved_files,
        renamed_files,
        stripped_shell_layers: 0,
        skipped_flatten_reason: None,
        moved_destinations,
    })
}

fn finalize_structured(
    work_dir: &Path,
    target_dir: &Path,
    max_strip_layers: usize,
) -> Result<FinalizeStats, String> {
    let mut effective_root = work_dir.to_path_buf();
    let mut stripped = 0usize;
    let strip_limit = max_strip_layers;

    while stripped < strip_limit {
        let Ok(rd) = fs::read_dir(&effective_root) else {
            break;
        };
        let mut sub_dirs = Vec::new();
        let mut real_files = 0usize;
        for entry in rd.flatten() {
            let p = entry.path();
            let name_low = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name_low == "__macosx" || name_low == ".ds_store" || name_low == "thumbs.db" {
                continue;
            }
            if p.is_dir() {
                sub_dirs.push(p);
            } else if p.is_file() {
                real_files += 1;
            }
        }
        if real_files == 0 && sub_dirs.len() == 1 {
            effective_root = sub_dirs.remove(0);
            stripped += 1;
        } else {
            break;
        }
    }

    let mut moved_files = 0usize;
    let mut renamed_files = 0usize;
    let mut moved_destinations = Vec::new();

    for entry in WalkDir::new(&effective_root)
        .follow_links(false)
        .into_iter()
        .flatten()
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let src = entry.path();
        let rel = src.strip_prefix(&effective_root).unwrap_or(src);

        let mut clean_rel = PathBuf::new();
        for comp in rel.components() {
            if let Component::Normal(os) = comp {
                clean_rel.push(sanitize_windows_component(&os.to_string_lossy()));
            }
        }

        let mut dst = target_dir.join(&clean_rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(to_extended_path(parent))
                .map_err(|e| format!("创建子目录失败 ({}): {e}", parent.display()))?;
        }

        if to_extended_path(&dst).exists() {
            let stem = dst
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "file".to_string());
            let ext = dst
                .extension()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let parent = dst.parent().unwrap_or(target_dir);
            dst = allocate_unique_file_path(parent, &stem, &ext);
            renamed_files += 1;
        }

        move_file_same_vol_or_copy(src, &dst)?;
        moved_destinations.push(dst);
        moved_files += 1;
    }

    Ok(FinalizeStats {
        moved_files,
        renamed_files,
        stripped_shell_layers: stripped,
        skipped_flatten_reason: None,
        moved_destinations,
    })
}

fn allocate_unique_file_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let make_name = |s: &str| {
        if ext.is_empty() {
            sanitize_windows_component(s)
        } else {
            format!("{}.{}", sanitize_windows_component(s), ext)
        }
    };

    let first = dir.join(make_name(stem));
    if !to_extended_path(&first).exists() {
        return first;
    }

    for i in 1..10_000usize {
        let candidate = dir.join(make_name(&format!("{stem}_{i:02}")));
        if !to_extended_path(&candidate).exists() {
            return candidate;
        }
    }

    dir.join(make_name(&format!(
        "{stem}_{}",
        &uuid::Uuid::new_v4().to_string()[..6]
    )))
}

fn move_file_same_vol_or_copy(src: &Path, dst: &Path) -> Result<(), String> {
    let src_ext = to_extended_path(src);
    let dst_ext = to_extended_path(dst);
    match fs::rename(&src_ext, &dst_ext) {
        Ok(()) => Ok(()),
        Err(_) => {
            fs::copy(&src_ext, &dst_ext).map_err(|e| {
                format!(
                    "移动文件失败 ({} -> {}): {e}",
                    src.display(),
                    dst.display()
                )
            })?;
            let _ = fs::remove_file(&src_ext);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_windows_illegal_chars_and_reserved_devices() {
        assert_eq!(sanitize_windows_component("a:b*c?d<e>f|g. "), "a_b_c_d_e_f_g");
        assert_eq!(sanitize_windows_component("CON"), "_CON");
        assert_eq!(sanitize_windows_component("nul.txt"), "_nul.txt");
        assert_eq!(sanitize_windows_component("COM1"), "_COM1");
    }

    #[test]
    fn flattens_and_borrows_semantic_parent_for_meaningless_and_ai_video_names() {
        let base = std::env::temp_dir().join(format!("se_flat_test_{}", uuid::Uuid::new_v4()));
        let work = base.join("work");
        let out = base.join("out");
        let deep1 = work.join("26.09").join("2026.9.2 雛鶴あい");
        let deep2 = work.join("26.09").join("2026.9.20 アリス").join("video");
        fs::create_dir_all(&deep1).unwrap();
        fs::create_dir_all(&deep2).unwrap();
        fs::write(deep1.join("cleaned_MiniMax_H3_00793_.mp4"), b"v1").unwrap();
        fs::write(deep1.join("1014(1).mp4"), b"v2").unwrap();
        fs::write(deep2.join("1.mp4"), b"v3").unwrap();

        let stats = finalize_extracted_output(&work, &out, true, 0, "fallback").unwrap();
        assert_eq!(stats.moved_files, 3);
        assert!(stats.skipped_flatten_reason.is_none());
        assert!(out.join("2026.9.2 雛鶴あい_01.mp4").exists());
        assert!(out.join("2026.9.2 雛鶴あい_02.mp4").exists());
        assert!(out.join("2026.9.20 アリス.mp4").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn protects_game_directory_structure_from_flattening() {
        let base = std::env::temp_dir().join(format!("se_game_guard_{}", uuid::Uuid::new_v4()));
        let work = base.join("work");
        let out = base.join("out");
        let game_root = work.join("MyRPGGame");
        fs::create_dir_all(game_root.join("www").join("img")).unwrap();
        fs::write(game_root.join("Game.exe"), b"MZ").unwrap();
        fs::write(game_root.join("www").join("img").join("hero.rpgmvp"), b"data").unwrap();

        let stats = finalize_extracted_output(&work, &out, true, 0, "MyRPGGame").unwrap();
        assert!(stats.skipped_flatten_reason.is_some());
        // 目录结构完整保留，未被拍平毁坏
        assert!(out.join("Game.exe").exists());
        assert!(out.join("www").join("img").join("hero.rpgmvp").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn detects_single_archive_shell_dir_within_source_root_only() {
        let root = std::env::temp_dir().join(format!("se_shell_test_{}", uuid::Uuid::new_v4()));
        let col = root.join("xss 26.10");
        let sub = col.join("26.09");
        fs::create_dir_all(&sub).unwrap();
        let arc_in_sub = sub.join("1.mp4");
        let arc_in_root = root.join("1.mp4");
        fs::write(&arc_in_sub, b"zip").unwrap();
        fs::write(&arc_in_root, b"zip").unwrap();

        // 26.09 位于 source_root (root) 之下且仅含 1.mp4 -> 应识别为单包空壳目录
        assert!(is_single_archive_shell_dir(&arc_in_sub, &[], &root));
        // root 下的 1.mp4 位于 source_root 边界 -> 绝不上提越界
        assert!(!is_single_archive_shell_dir(&arc_in_root, &[], &root));

        // 模拟原包移走后清理空壳目录
        fs::remove_file(&arc_in_sub).unwrap();
        assert!(remove_dir_if_effectively_empty(&sub));
        assert!(!sub.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn preserves_nested_bin_dir_under_game_protection_and_respects_zero_strip() {
        let base = std::env::temp_dir().join(format!("se_game_bin_{}", uuid::Uuid::new_v4()));
        let work = base.join("work");
        let out = base.join("out");
        let bin_dir = work.join("MyGame").join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::write(bin_dir.join("Game.exe"), b"MZ").unwrap();

        let stats = finalize_extracted_output(&work, &out, true, 0, "MyGame").unwrap();
        assert!(stats.skipped_flatten_reason.is_some());
        // 仅剥离外层 MyGame，保留内部 bin/ 目录结构
        assert!(out.join("bin").join("Game.exe").exists());
        assert!(!out.join("Game.exe").exists());

        // strip_shell_layers == 0 且 flatten == false 时不剥离任何目录
        let work2 = base.join("work2");
        let out2 = base.join("out2");
        fs::create_dir_all(work2.join("TopFolder")).unwrap();
        fs::write(work2.join("TopFolder").join("note.txt"), b"hi").unwrap();
        let stats2 = finalize_extracted_output(&work2, &out2, false, 0, "TopFolder").unwrap();
        assert_eq!(stats2.stripped_shell_layers, 0);
        assert!(out2.join("TopFolder").join("note.txt").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn extended_path_normalizes_slashes_and_skips_relative_paths() {
        let long_abs = format!("D:/a/{}/file.txt", "sub/".repeat(70));
        let ext = to_extended_path(Path::new(&long_abs));
        let ext_s = ext.to_string_lossy();
        assert!(ext_s.starts_with(r"\\?\D:\"));
        assert!(!ext_s.contains('/'));

        let long_rel = format!("relative/{}/file.txt", "sub/".repeat(70));
        let rel_res = to_extended_path(Path::new(&long_rel));
        assert!(!rel_res.to_string_lossy().starts_with(r"\\?\"));
    }
}
