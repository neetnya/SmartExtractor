use crate::engine::sevenzip::apply_no_window_std;
use crate::engine::unrar::decode_unrar_console;
use crate::inspect::comment::{
    build_comment_info, parse_7z_slt_comment, split_7z_slt_header_and_body, CommentInfo,
};
use crate::scanner::magic::ArchiveFormat;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveEntry {
    pub path: String,
    pub size: u64,
    pub is_dir: bool,
    pub encrypted: bool,
    pub block: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryStat {
    pub category: String,
    pub label: String,
    pub file_count: usize,
    pub total_size: u64,
    pub top_extensions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BreadcrumbInfo {
    /// 单链空壳目录路径段（如 ["作者名", "2026", "6月", "06.21爱丽丝", "video"]）
    pub segments: Vec<String>,
    /// 默认智能高亮的索引（跳过 video / pic / img 等通用末层目录）
    pub suggested_indices: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveInspection {
    pub inspected: bool,
    pub header_encrypted: bool,
    pub content_encrypted: bool,
    pub is_solid: bool,
    pub file_count: usize,
    pub total_uncompressed_size: u64,
    /// 单文件快速试密目标：固实包为物理首个加密文件（Block=0），非固实包为最小加密文件
    pub probe_file: Option<String>,
    pub comment: CommentInfo,
    pub sample_entries: Vec<String>,
    /// 迷你 WizTree 按扩展名类别统计
    pub category_stats: Vec<CategoryStat>,
    /// 单链空壳目录面包屑
    pub breadcrumb: BreadcrumbInfo,
    /// 预判是否为真套娃外壳（若是，WizTree 过滤自动延后至最内层生效）
    pub is_likely_nested_shell: bool,
    /// 记录本次预读使用的代码页（若用户后续修改编码设置，管道会比对并自动重新预读防 `@listfile.txt` 失配）
    #[serde(skip_serializing, default)]
    pub inspected_codepage: Option<u32>,
    /// 完整条目仅留存 Rust 内存用于生成 @listfile.txt，不向前端全量序列化避免大包 IPC 卡顿
    #[serde(skip_serializing, default)]
    pub entries: Vec<ArchiveEntry>,
}

pub fn classify_entry_category(rel_path: &str) -> &'static str {
    let normalized = rel_path.replace('\\', "/");
    let lower_full = normalized.to_ascii_lowercase();
    let file_name = lower_full.rsplit('/').next().unwrap_or(&lower_full);

    if lower_full.contains("__macosx/")
        || matches!(file_name, ".ds_store" | "thumbs.db" | "desktop.ini")
        || file_name.starts_with("._")
    {
        return "junk";
    }

    let ext = file_name.rsplit('.').next().unwrap_or("");
    if ext == file_name {
        return "other";
    }

    match ext {
        "url" | "lnk" | "tmp" | "bak" => "junk",
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "ts" | "m2ts" | "mpg"
        | "mpeg" | "rmvb" | "3gp" => "video",
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "avif" | "heic"
        | "jxl" | "svg" | "ico" => "image",
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "wma" | "opus" | "ape" | "alac"
        | "aiff" => "audio",
        "psd" | "psb" | "clip" | "csp" | "sai" | "sai2" | "ai" | "eps" | "blend" | "fbx"
        | "obj" | "pmx" | "vrm" | "aep" | "prproj" | "c4d" | "kra" | "xcf" | "moc3" => "project",
        "txt" | "md" | "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "epub"
        | "rtf" | "csv" | "nfo" | "srt" | "ass" | "vtt" | "lrc" | "html" | "htm" => "document",
        _ => "other",
    }
}

pub fn category_label(cat: &str) -> &'static str {
    match cat {
        "video" => "视频",
        "image" => "图片",
        "audio" => "音频",
        "project" => "工程原稿",
        "document" => "文档",
        "junk" => "系统/杂项垃圾",
        _ => "其他",
    }
}

pub fn build_category_stats(files: &[&ArchiveEntry]) -> Vec<CategoryStat> {
    let mut grouped: BTreeMap<&'static str, (usize, u64, BTreeMap<String, usize>)> =
        BTreeMap::new();

    for f in files {
        let cat = classify_entry_category(&f.path);
        let entry = grouped.entry(cat).or_insert_with(|| (0, 0, BTreeMap::new()));
        entry.0 += 1;
        entry.1 = entry.1.saturating_add(f.size);
        let ext = Path::new(&f.path)
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| format!(".{}", s.to_ascii_lowercase()))
            .unwrap_or_else(|| "(无后缀)".to_string());
        *entry.2.entry(ext).or_insert(0) += 1;
    }

    let order = ["video", "image", "audio", "project", "document", "other", "junk"];
    let mut stats = Vec::new();
    for cat in order {
        if let Some((count, total_size, ext_map)) = grouped.remove(cat) {
            let mut exts: Vec<(String, usize)> = ext_map.into_iter().collect();
            exts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let top_extensions = exts.into_iter().take(4).map(|(e, _)| e).collect();
            stats.push(CategoryStat {
                category: cat.to_string(),
                label: category_label(cat).to_string(),
                file_count: count,
                total_size,
                top_extensions,
            });
        }
    }
    stats
}

/// 检测单链空壳目录路径，例如 `作者名/2026/6月/06.21爱丽丝/video/1.mp4`
pub fn detect_single_chain_breadcrumb(files: &[&ArchiveEntry]) -> BreadcrumbInfo {
    // 忽略 __MACOSX / .DS_Store 等系统垃圾再算公共单链目录前缀
    let clean_paths: Vec<Vec<String>> = files
        .iter()
        .filter(|f| classify_entry_category(&f.path) != "junk")
        .map(|f| {
            let norm = f.path.replace('\\', "/");
            let mut parts: Vec<String> = norm
                .split('/')
                .filter(|s| !s.is_empty() && *s != ".")
                .map(|s| s.to_string())
                .collect();
            // 去掉最后的文件名，仅保留目录层级
            if !parts.is_empty() {
                parts.pop();
            }
            parts
        })
        .collect();

    if clean_paths.is_empty() {
        return BreadcrumbInfo::default();
    }

    let min_len = clean_paths.iter().map(|p| p.len()).min().unwrap_or(0);
    let mut common = Vec::new();
    for idx in 0..min_len {
        let candidate = &clean_paths[0][idx];
        if clean_paths.iter().all(|p| &p[idx] == candidate) {
            common.push(candidate.clone());
        } else {
            break;
        }
    }

    if common.is_empty() {
        return BreadcrumbInfo::default();
    }

    // 默认智能高亮最靠近内层且非泛用名（video/pic/img/cg/data/files）的语义目录
    let generic_dirs = [
        "video", "videos", "pic", "pics", "img", "images", "cg", "data", "files", "media",
        "content", "src", "output", "hd", "4k", "1080p", "mp4", "audio", "sound", "voice",
        "動画", "画像", "音声",
    ];
    let suggested_idx = common
        .iter()
        .enumerate()
        .rev()
        .find(|(_, seg)| !generic_dirs.contains(&seg.trim().to_ascii_lowercase().as_str()))
        .map(|(i, _)| i)
        .unwrap_or(common.len() - 1);

    BreadcrumbInfo {
        segments: common,
        suggested_indices: vec![suggested_idx],
    }
}

/// 根据目录树预判是否像是“真套娃外壳”（主要包裹内层压缩包）
pub fn detect_likely_nested_shell(files: &[&ArchiveEntry]) -> bool {
    if files.is_empty() {
        return false;
    }
    let archive_exts = [
        "zip", "7z", "rar", "tar", "gz", "tgz", "xz", "txz", "bz2", "zst", "001", "002", "003",
        "z01", "r00", "cbz", "cbr",
    ];
    let game_or_exec_exts = [
        "exe", "dll", "xp3", "pfs", "arc", "rpa", "pak", "rgssad", "rgss2a", "rgss3a", "wolf",
        "asar", "unity3d", "vpk",
    ];

    let mut archive_size = 0u64;
    let mut archive_count = 0usize;
    let mut main_other_size = 0u64;
    let mut small_txt_count = 0usize;
    let mut small_img_count = 0usize;

    for f in files {
        if classify_entry_category(&f.path) == "junk" {
            continue;
        }
        let ext = Path::new(&f.path)
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();

        if game_or_exec_exts.contains(&ext.as_str()) {
            return false;
        }
        if archive_exts.contains(&ext.as_str()) {
            archive_count += 1;
            archive_size = archive_size.saturating_add(f.size);
        } else if matches!(ext.as_str(), "txt" | "url" | "nfo" | "md") && f.size <= 512 * 1024 {
            small_txt_count += 1;
        } else if matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp")
            && f.size <= 5 * 1024 * 1024
        {
            small_img_count += 1;
            if small_img_count > 2 {
                main_other_size = main_other_size.saturating_add(f.size);
            }
        } else {
            main_other_size = main_other_size.saturating_add(f.size);
        }
    }

    if archive_count == 0 || small_txt_count > 4 {
        return false;
    }
    let total_main = archive_size.saturating_add(main_other_size);
    if total_main == 0 {
        return archive_count > 0 && main_other_size == 0;
    }
    (archive_size as f64 / total_main as f64) >= 0.85
}

/// 根据选中的类别与排除模式筛选出要写入 `@listfile.txt` 的确切内部路径；
/// 若全部文件均命中（无需过滤），返回 `None`。
pub fn filter_entries_for_listfile(
    entries: &[ArchiveEntry],
    selected_categories: &[String],
    exclude_patterns: &[String],
) -> Option<Vec<String>> {
    let files: Vec<&ArchiveEntry> = entries.iter().filter(|e| !e.is_dir).collect();
    if files.is_empty() {
        return None;
    }

    let cat_set: HashSet<&str> = selected_categories.iter().map(|s| s.as_str()).collect();
    let mut matched = Vec::new();

    for f in &files {
        let cat = classify_entry_category(&f.path);
        if !cat_set.contains(cat) {
            continue;
        }
        if matches_any_exclude_pattern(&f.path, exclude_patterns) {
            continue;
        }
        matched.push(f.path.clone());
    }

    if matched.len() == files.len() {
        None
    } else {
        Some(matched)
    }
}

fn matches_any_exclude_pattern(rel_path: &str, patterns: &[String]) -> bool {
    let norm = rel_path.replace('\\', "/").to_ascii_lowercase();
    let file_name = norm.rsplit('/').next().unwrap_or(&norm);

    for pat in patterns {
        let p = pat.trim().replace('\\', "/").to_ascii_lowercase();
        if p.is_empty() {
            continue;
        }
        if let Some(prefix) = p.strip_suffix("/*") {
            if norm.starts_with(&format!("{prefix}/")) || norm.contains(&format!("/{prefix}/")) {
                return true;
            }
        } else if let Some(ext) = p.strip_prefix("*.") {
            if file_name.ends_with(&format!(".{ext}")) {
                return true;
            }
        } else if file_name == p || norm == p {
            return true;
        }
    }
    false
}

/// 预读压缩包目录树、加密头/内容状态、固实块信息、注释、迷你 WizTree 统计与面包屑
#[allow(clippy::too_many_arguments)]
pub fn inspect_archive_tree(
    sevenzip_path: Option<&Path>,
    sevenzip_supports_mcp: bool,
    unrar_path: Option<&Path>,
    archive_path: &Path,
    format: ArchiveFormat,
    codepage: Option<u32>,
    password: Option<&str>,
    zip_eocd_comment: Option<&str>,
) -> ArchiveInspection {
    if let Some(sz) = sevenzip_path {
        if let Some(insp) = inspect_via_7z(
            sz,
            sevenzip_supports_mcp,
            unrar_path,
            archive_path,
            format,
            codepage,
            password,
            zip_eocd_comment,
        ) {
            return insp;
        }
    }

    if format.is_rar() {
        if let Some(unrar) = unrar_path {
            return inspect_rar_via_unrar(unrar, archive_path, password);
        }
    }

    let comment = build_comment_info(
        format,
        zip_eocd_comment,
        None,
        unrar_path,
        archive_path,
        password,
    );
    ArchiveInspection {
        inspected: false,
        comment,
        ..Default::default()
    }
}

#[allow(clippy::too_many_arguments)]
fn inspect_via_7z(
    sevenzip_path: &Path,
    supports_mcp: bool,
    unrar_path: Option<&Path>,
    archive_path: &Path,
    format: ArchiveFormat,
    codepage: Option<u32>,
    password: Option<&str>,
    zip_eocd_comment: Option<&str>,
) -> Option<ArchiveInspection> {
    let mut cmd = Command::new(sevenzip_path);
    apply_no_window_std(&mut cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    cmd.arg("l")
        .arg("-slt")
        .arg("-sccUTF-8")
        .arg("-y")
        .arg(format!("-p{}", password.unwrap_or("")));

    if supports_mcp && matches!(format, ArchiveFormat::Zip | ArchiveFormat::Tar) {
        if let Some(cp) = codepage {
            cmd.arg(format!("-mcp={cp}"));
        }
    }

    cmd.arg("--").arg(archive_path);

    let output = cmd.output().ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    let combined_lower = format!("{}\n{}", stderr, stdout).to_ascii_lowercase();
    let slt_comment = parse_7z_slt_comment(&stdout);

    let header_encrypted = !output.status.success()
        && (combined_lower.contains("wrong password")
            || combined_lower.contains("cannot open encrypted archive")
            || combined_lower.contains("can not open encrypted archive"));

    let comment = build_comment_info(
        format,
        zip_eocd_comment,
        slt_comment.as_deref(),
        unrar_path,
        archive_path,
        password,
    );

    if header_encrypted {
        return Some(ArchiveInspection {
            inspected: true,
            header_encrypted: true,
            content_encrypted: true,
            comment,
            inspected_codepage: codepage,
            ..Default::default()
        });
    }

    let (is_solid, entries) = parse_7z_slt_entries(&stdout);
    let file_entries: Vec<&ArchiveEntry> = entries.iter().filter(|e| !e.is_dir).collect();
    let file_count = file_entries.len();

    // 若 7z 执行失败且未解析出任何条目（如旧版 7z 无法打开 RAR5），返回 None 让调用方回退至 UnRAR
    if !output.status.success() && file_count == 0 {
        return None;
    }

    let total_uncompressed_size: u64 = file_entries.iter().map(|e| e.size).sum();
    let content_encrypted = file_entries.iter().any(|e| e.encrypted);
    let probe_file = select_probe_file(is_solid, &file_entries);
    let sample_entries = file_entries
        .iter()
        .take(6)
        .map(|e| e.path.clone())
        .collect();
    let category_stats = build_category_stats(&file_entries);
    let breadcrumb = detect_single_chain_breadcrumb(&file_entries);
    let is_likely_nested_shell = detect_likely_nested_shell(&file_entries);

    Some(ArchiveInspection {
        inspected: output.status.success() || file_count > 0,
        header_encrypted: false,
        content_encrypted,
        is_solid,
        file_count,
        total_uncompressed_size,
        probe_file,
        comment,
        sample_entries,
        category_stats,
        breadcrumb,
        is_likely_nested_shell,
        inspected_codepage: codepage,
        entries,
    })
}

fn inspect_rar_via_unrar(
    unrar_path: &Path,
    archive_path: &Path,
    password: Option<&str>,
) -> ArchiveInspection {
    let mut cmd = Command::new(unrar_path);
    apply_no_window_std(&mut cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    cmd.arg("lt").arg("-y");
    if let Some(pwd) = password.filter(|p| !p.is_empty()) {
        cmd.arg(format!("-p{pwd}"));
    } else {
        cmd.arg("-p-");
    }
    cmd.arg("--").arg(archive_path);

    let comment = build_comment_info(
        ArchiveFormat::Rar5,
        None,
        None,
        Some(unrar_path),
        archive_path,
        password,
    );

    let Ok(output) = cmd.output() else {
        return ArchiveInspection {
            inspected: false,
            comment,
            ..Default::default()
        };
    };

    let stdout = decode_unrar_console(&output.stdout);
    let stderr = decode_unrar_console(&output.stderr);
    let combined = format!("{stderr}\n{stdout}");
    let lower = combined.to_ascii_lowercase();

    let header_encrypted = !output.status.success()
        && (output.status.code() == Some(11)
            || lower.contains("encrypted")
            || lower.contains("incorrect password")
            || combined.contains("密码")
            || combined.contains("加密"));

    if header_encrypted {
        return ArchiveInspection {
            inspected: true,
            header_encrypted: true,
            content_encrypted: true,
            comment,
            ..Default::default()
        };
    }

    let is_solid = lower.contains("solid") || combined.contains("固实");
    let mut entries = Vec::new();
    let mut cur_name: Option<String> = None;
    let mut cur_size: u64 = 0;
    let mut cur_dir = false;
    let mut cur_enc = false;

    for line in stdout.lines() {
        let t = line.trim();
        if t.is_empty() {
            if let Some(name) = cur_name.take() {
                entries.push(ArchiveEntry {
                    path: name,
                    size: cur_size,
                    is_dir: cur_dir,
                    encrypted: cur_enc,
                    block: None,
                });
                cur_size = 0;
                cur_dir = false;
                cur_enc = false;
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("Name:").or_else(|| t.strip_prefix("名称:")) {
            cur_name = Some(rest.trim().to_string());
        } else if let Some(rest) = t.strip_prefix("Type:").or_else(|| t.strip_prefix("类型:")) {
            let v = rest.trim().to_ascii_lowercase();
            cur_dir = v.contains("dir") || rest.contains("目录");
        } else if let Some(rest) = t.strip_prefix("Size:").or_else(|| t.strip_prefix("大小:")) {
            cur_size = rest.trim().parse::<u64>().unwrap_or(0);
        } else if let Some(rest) = t.strip_prefix("Flags:").or_else(|| t.strip_prefix("标志:")) {
            if rest.to_ascii_lowercase().contains("encrypted") || rest.contains("加密") {
                cur_enc = true;
            }
        }
    }
    if let Some(name) = cur_name.take() {
        entries.push(ArchiveEntry {
            path: name,
            size: cur_size,
            is_dir: cur_dir,
            encrypted: cur_enc,
            block: None,
        });
    }

    let file_entries: Vec<&ArchiveEntry> = entries.iter().filter(|e| !e.is_dir).collect();
    let content_encrypted = file_entries.iter().any(|e| e.encrypted);
    let probe_file = select_probe_file(is_solid, &file_entries);
    let category_stats = build_category_stats(&file_entries);
    let breadcrumb = detect_single_chain_breadcrumb(&file_entries);
    let is_likely_nested_shell = detect_likely_nested_shell(&file_entries);
    let file_count = file_entries.len();
    let total_uncompressed_size = file_entries.iter().map(|e| e.size).sum();
    let sample_entries = file_entries.iter().take(6).map(|e| e.path.clone()).collect();

    ArchiveInspection {
        inspected: true,
        header_encrypted: false,
        content_encrypted,
        is_solid,
        file_count,
        total_uncompressed_size,
        probe_file,
        comment,
        sample_entries,
        category_stats,
        breadcrumb,
        is_likely_nested_shell,
        inspected_codepage: None,
        entries,
    }
}

pub fn parse_7z_slt_entries(slt_output: &str) -> (bool, Vec<ArchiveEntry>) {
    let (header, body) = split_7z_slt_header_and_body(slt_output);

    let is_solid = header
        .lines()
        .any(|l| l.trim().eq_ignore_ascii_case("Solid = +"));

    let mut entries = Vec::new();
    let mut cur_path: Option<String> = None;
    let mut cur_size: u64 = 0;
    let mut cur_dir = false;
    let mut cur_enc = false;
    let mut cur_block: Option<u32> = None;

    let flush = |entries: &mut Vec<ArchiveEntry>,
                 cur_path: &mut Option<String>,
                 cur_size: &mut u64,
                 cur_dir: &mut bool,
                 cur_enc: &mut bool,
                 cur_block: &mut Option<u32>| {
        if let Some(path) = cur_path.take() {
            entries.push(ArchiveEntry {
                path,
                size: *cur_size,
                is_dir: *cur_dir,
                encrypted: *cur_enc,
                block: *cur_block,
            });
        }
        *cur_size = 0;
        *cur_dir = false;
        *cur_enc = false;
        *cur_block = None;
    };

    for raw_line in body.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            flush(
                &mut entries,
                &mut cur_path,
                &mut cur_size,
                &mut cur_dir,
                &mut cur_enc,
                &mut cur_block,
            );
            continue;
        }
        // `Path = ` 严禁做 trim()，保留压缩包内部文件名首尾可能存在的合法空格
        if let Some(v) = line.strip_prefix("Path = ") {
            cur_path = Some(v.to_string());
        } else if let Some(v) = line.trim().strip_prefix("Size = ") {
            cur_size = v.trim().parse::<u64>().unwrap_or(0);
        } else if let Some(v) = line.trim().strip_prefix("Folder = ") {
            cur_dir = v.trim() == "+";
        } else if let Some(v) = line.trim().strip_prefix("Attributes = ") {
            if v.starts_with('D') {
                cur_dir = true;
            }
        } else if let Some(v) = line.trim().strip_prefix("Encrypted = ") {
            cur_enc = v.trim() == "+";
        } else if let Some(v) = line.trim().strip_prefix("Block = ") {
            cur_block = v.trim().parse::<u32>().ok();
        }
    }

    flush(
        &mut entries,
        &mut cur_path,
        &mut cur_size,
        &mut cur_dir,
        &mut cur_enc,
        &mut cur_block,
    );

    (is_solid, entries)
}

pub fn select_probe_file(is_solid: bool, files: &[&ArchiveEntry]) -> Option<String> {
    let encrypted_files: Vec<&ArchiveEntry> = files.iter().copied().filter(|e| e.encrypted).collect();
    if encrypted_files.is_empty() {
        return None;
    }

    if is_solid {
        encrypted_files
            .iter()
            .find(|e| e.block == Some(0) && e.size > 0)
            .or_else(|| encrypted_files.iter().find(|e| e.size > 0))
            .or_else(|| encrypted_files.first())
            .map(|e| e.path.clone())
    } else {
        encrypted_files
            .iter()
            .filter(|e| e.size > 0)
            .min_by_key(|e| e.size)
            .or_else(|| encrypted_files.first())
            .map(|e| e.path.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_first_entry_for_solid_and_smallest_for_non_solid() {
        let slt = "\
Path = game.7z
Type = 7z
Solid = +
----------
Path = data/first_big.bin
Folder = -
Size = 5000000
Encrypted = +
Block = 0

Path = data/tiny_last.txt
Folder = -
Size = 32
Encrypted = +
Block = 0
";
        let (is_solid, entries) = parse_7z_slt_entries(slt);
        assert!(is_solid);
        let refs: Vec<&ArchiveEntry> = entries.iter().collect();
        assert_eq!(
            select_probe_file(true, &refs).as_deref(),
            Some("data/first_big.bin")
        );
        assert_eq!(
            select_probe_file(false, &refs).as_deref(),
            Some("data/tiny_last.txt")
        );
    }

    #[test]
    fn detects_breadcrumb_and_skips_generic_video_folder() {
        let entries = vec![
            ArchiveEntry {
                path: "作者名/2026/6月/06.21爱丽丝/video/1.mp4".into(),
                size: 100_000,
                is_dir: false,
                encrypted: false,
                block: None,
            },
            ArchiveEntry {
                path: "作者名/2026/6月/06.21爱丽丝/video/2.mp4".into(),
                size: 200_000,
                is_dir: false,
                encrypted: false,
                block: None,
            },
            ArchiveEntry {
                path: "__MACOSX/._1.mp4".into(),
                size: 200,
                is_dir: false,
                encrypted: false,
                block: None,
            },
        ];
        let refs: Vec<&ArchiveEntry> = entries.iter().collect();
        let bc = detect_single_chain_breadcrumb(&refs);
        assert_eq!(bc.segments, vec!["作者名", "2026", "6月", "06.21爱丽丝", "video"]);
        // 智能高亮索引 3 ("06.21爱丽丝") 而跳过末尾通用目录 "video"
        assert_eq!(bc.suggested_indices, vec![3]);
    }

    #[test]
    fn parses_7z_slt_with_dashes_in_comment_and_trailing_space_in_path() {
        let slt = "\
Path = pack.rar
Comment =
{
----------
密码: 123
----------
}
Solid = +
----------
Path = dir/file with space 
Folder = -
Size = 100
Encrypted = +
";
        let (is_solid, entries) = parse_7z_slt_entries(slt);
        assert!(is_solid);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "dir/file with space ");
    }
}
