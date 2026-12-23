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

#[derive(Debug, Clone)]
pub struct FinalizeStats {
    pub moved_files: usize,
    pub renamed_files: usize,
    pub stripped_shell_layers: usize,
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

    // 检查保留设备名（含带后缀情况，如 `CON.txt` -> `_CON.txt`）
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

/// 对超过 235 字符的 Windows 路径自动附加 `\\?\` 扩展前缀兜底 MAX_PATH
#[cfg(target_os = "windows")]
pub fn to_extended_path(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if s.starts_with(r"\\?\") || s.len() < 235 {
        return path.to_path_buf();
    }
    if let Some(unc_rest) = s.strip_prefix(r"\\") {
        PathBuf::from(format!(r"\\?\UNC\{unc_rest}"))
    } else {
        PathBuf::from(format!(r"\\?\{s}"))
    }
}

#[cfg(not(target_os = "windows"))]
pub fn to_extended_path(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// 判断文件主干名是否为无意义名（如 `1`、`01`、`001`、`video`、`main`、`p01`）
pub fn is_meaningless_stem(stem: &str) -> bool {
    let s = stem.trim().to_ascii_lowercase();
    if s.is_empty() {
        return true;
    }
    if MEANINGLESS_STEMS.contains(&s.as_str()) {
        return true;
    }
    // 纯数字或简单编号（如 1, 01, 001, 1-2, 01_02, v1, p02, vid_01）
    if s.chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '_' | '-' | ' ' | '.' | '(' | ')'))
    {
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

/// 向上跳过通用目录名（video/pic/img/cg/data/files 等），借用最近的有语义父目录名
pub fn borrow_semantic_parent_name(rel_file_path: &Path, fallback_name: &str) -> String {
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
            return sanitize_windows_component(&dir);
        }
    }
    sanitize_windows_component(fallback_name)
}

/// 将临时工作目录中的解压产物移动整理到最终目标目录：
/// - `flatten == true`：拍平输出 + 无意义文件名/重名自动借用语义父目录名并按 `_01` / `_02` 编号防冲突
/// - `flatten == false`：自动剥离单链空壳目录 + 全路径段 Windows 非法字符清洗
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
    let mut files: Vec<PathBuf> = WalkDir::new(work_dir)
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
        });
    }

    // 第一遍：确定每个文件的期望基础名与后缀，统计同作品多文件冲突组（如同目录下 1.mp4, 2.mp4 -> 作品_01.mp4, 作品_02.mp4）
    struct PlannedMove {
        src: PathBuf,
        rel: PathBuf,
        desired_stem: String,
        ext: String,
        was_renamed: bool,
    }

    let mut plans = Vec::with_capacity(files.len());
    let mut group_totals: HashMap<(String, String), usize> = HashMap::new();

    for src in files {
        let rel = src.strip_prefix(work_dir).unwrap_or(&src).to_path_buf();
        let orig_stem = src
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".to_string());
        let ext = src
            .extension()
            .map(|s| sanitize_windows_component(&s.to_string_lossy()))
            .unwrap_or_default();

        let (desired_stem, was_renamed) = if is_meaningless_stem(&orig_stem) {
            (
                borrow_semantic_parent_name(&rel, fallback_base_name),
                true,
            )
        } else {
            (sanitize_windows_component(&orig_stem), false)
        };

        let key = (
            desired_stem.to_ascii_lowercase(),
            ext.to_ascii_lowercase(),
        );
        *group_totals.entry(key).or_insert(0) += 1;

        plans.push(PlannedMove {
            src,
            rel,
            desired_stem,
            ext,
            was_renamed,
        });
    }

    let mut group_counters: HashMap<(String, String), usize> = HashMap::new();
    let mut moved_files = 0usize;
    let mut renamed_files = 0usize;

    for plan in plans {
        let key = (
            plan.desired_stem.to_ascii_lowercase(),
            plan.ext.to_ascii_lowercase(),
        );
        let group_count = *group_totals.get(&key).unwrap_or(&1);

        let mut candidate_stem = if group_count > 1 {
            // 若原名本身有语义但发生跨目录重名，先尝试借父目录名；若本就是同父目录多文件，加 _01/_02
            if !plan.was_renamed {
                let borrowed = borrow_semantic_parent_name(&plan.rel, fallback_base_name);
                if !borrowed.eq_ignore_ascii_case(&plan.desired_stem) {
                    format!("{}_{}", borrowed, plan.desired_stem)
                } else {
                    let seq = group_counters.entry(key.clone()).or_insert(0);
                    *seq += 1;
                    format!("{}_{:02}", plan.desired_stem, *seq)
                }
            } else {
                let seq = group_counters.entry(key.clone()).or_insert(0);
                *seq += 1;
                format!("{}_{:02}", plan.desired_stem, *seq)
            }
        } else {
            plan.desired_stem.clone()
        };

        candidate_stem = sanitize_windows_component(&candidate_stem);
        let dst = allocate_unique_file_path(target_dir, &candidate_stem, &plan.ext);
        let final_name_changed = plan.was_renamed
            || dst.file_name().map(|n| n.to_string_lossy().to_string())
                != plan.src.file_name().map(|n| n.to_string_lossy().to_string());

        move_file_same_vol_or_copy(&plan.src, &dst)?;
        moved_files += 1;
        if final_name_changed {
            renamed_files += 1;
        }
    }

    Ok(FinalizeStats {
        moved_files,
        renamed_files,
        stripped_shell_layers: 0,
    })
}

fn finalize_structured(
    work_dir: &Path,
    target_dir: &Path,
    max_strip_layers: usize,
) -> Result<FinalizeStats, String> {
    // 沿单链空壳向下剥离（仅当该层只有一个子目录且无普通文件时）
    let mut effective_root = work_dir.to_path_buf();
    let mut stripped = 0usize;
    let strip_limit = if max_strip_layers == 0 {
        // 默认最多自动剥离 1 层与目标文件夹同名的套壳，或纯单链空壳
        8
    } else {
        max_strip_layers
    };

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
            // 若 max_strip_layers == 0，仅当该唯一目录不是唯一内容或与目标名重复/属于多层空壳时剥离
            effective_root = sub_dirs.remove(0);
            stripped += 1;
        } else {
            break;
        }
    }

    let mut moved_files = 0usize;
    let mut renamed_files = 0usize;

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
        moved_files += 1;
    }

    Ok(FinalizeStats {
        moved_files,
        renamed_files,
        stripped_shell_layers: stripped,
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

    dir.join(make_name(&format!("{stem}_{}", &uuid::Uuid::new_v4().to_string()[..6])))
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
    fn flattens_and_borrows_semantic_parent_for_meaningless_video_names() {
        let base = std::env::temp_dir().join(format!("se_flat_test_{}", uuid::Uuid::new_v4()));
        let work = base.join("work");
        let out = base.join("out");
        let deep = work.join("作者名").join("06.21爱丽丝").join("video");
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("1.mp4"), b"v1").unwrap();
        fs::write(deep.join("2.mp4"), b"v2").unwrap();

        let stats = finalize_extracted_output(&work, &out, true, 0, "fallback").unwrap();
        assert_eq!(stats.moved_files, 2);
        assert!(out.join("06.21爱丽丝_01.mp4").exists());
        assert!(out.join("06.21爱丽丝_02.mp4").exists());

        let _ = fs::remove_dir_all(&base);
    }
}
