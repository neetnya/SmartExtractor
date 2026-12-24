use crate::inspect::comment::extract_password_hints;
use crate::scanner::magic::ArchiveFormat;
use crate::scanner::{scan_input_paths, ScannedArchive};
use chardetng::EncodingDetector;
use encoding_rs::{GBK, SHIFT_JIS, UTF_8};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

const GAME_OR_STOP_EXTS: &[&str] = &[
    "exe", "dll", "bat", "cmd", "msi", "xp3", "pfs", "arc", "rpa", "pak", "rgssad", "rgss2a",
    "rgss3a", "wolf", "asar", "unity3d", "vpk", "cpk", "nscr", "nsa", "sar", "dat_game",
];

#[derive(Debug)]
pub enum NestedDecision {
    /// .tar.gz / .tar.xz / .tar.bz2 / .tar.zst 组合归档解出的单 .tar，透明解包不消耗套娃深度配额
    UnwrapTransparentTar(PathBuf),
    /// 判定为「真套娃」，自动继续递归解压，并附带外层新解出的 .txt 密码线索
    AutoRecurse {
        archives: Vec<ScannedArchive>,
        extra_txt_passwords: Vec<String>,
    },
    /// 产物含游戏本体/可执行文件/大量图片等，立即停下防误拆，仅提示用户可手动解压子包
    StopWithInnerArchives {
        inner_paths: Vec<String>,
        reason: String,
    },
    /// 无内层压缩包，已是最终内容
    LeafContent,
}

/// 流式计算文件 SHA-256 指纹（用于套娃解压链自引用死循环防护）
pub fn compute_file_sha256(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("计算 SHA-256 失败: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 128 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("读取文件计算 SHA-256 失败: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// 扫描本次新产生的临时解压产物，智能判定「真套娃」还是「游戏本体/正常内容（防误拆）」
pub fn evaluate_nested_layer(layer_dir: &Path, parent_format: ArchiveFormat) -> NestedDecision {
    let mut all_files: Vec<(PathBuf, u64)> = Vec::new();
    for entry in WalkDir::new(layer_dir).follow_links(false).into_iter().flatten() {
        if entry.file_type().is_file() {
            let p = entry.into_path();
            // 仅过滤 layer_dir 内部的 .se_tmp* 子目录，切勿因为 layer_dir 自身位于 .se_tmp_w_* 下而跳过全部文件！
            let rel = p.strip_prefix(layer_dir).unwrap_or(&p);
            if rel
                .components()
                .any(|c| c.as_os_str().to_string_lossy().starts_with(".se_tmp"))
            {
                continue;
            }
            let sz = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            all_files.push((p, sz));
        }
    }

    if all_files.is_empty() {
        return NestedDecision::LeafContent;
    }

    let inner_archives = scan_input_paths(&[layer_dir.to_path_buf()]);
    if inner_archives.is_empty() {
        return NestedDecision::LeafContent;
    }

    // 1. 组合流压缩（.tar.gz / .tar.xz / .tar.bz2 / .tar.zst）解出的单一 .tar 不计入套娃深度
    if matches!(
        parent_format,
        ArchiveFormat::Gzip | ArchiveFormat::Xz | ArchiveFormat::Bzip2 | ArchiveFormat::Zstd
    ) && all_files.len() == 1
        && inner_archives.len() == 1
        && inner_archives[0].format == ArchiveFormat::Tar
    {
        return NestedDecision::UnwrapTransparentTar(inner_archives[0].path.clone());
    }

    // 收集所有被归类为内层压缩包及分卷的路径集合
    let mut archive_file_set: HashSet<PathBuf> = HashSet::new();
    let mut archive_total_bytes: u64 = 0;
    for arc in &inner_archives {
        if archive_file_set.insert(arc.path.clone()) {
            archive_total_bytes = archive_total_bytes.saturating_add(arc.file_size);
        }
        for comp in &arc.companion_volumes {
            if archive_file_set.insert(comp.clone()) {
                let sz = std::fs::metadata(comp).map(|m| m.len()).unwrap_or(0);
                archive_total_bytes = archive_total_bytes.saturating_add(sz);
            }
        }
    }

    let inner_paths: Vec<String> = inner_archives
        .iter()
        .map(|a| a.path.to_string_lossy().to_string())
        .collect();

    // 2. 防误拆检查：检测 .exe / .dll / 游戏封包 / 大量图片或媒体
    let mut txt_files: Vec<PathBuf> = Vec::new();
    let mut small_img_count = 0usize;
    let mut total_img_count = 0usize;
    let mut media_count = 0usize;
    let mut other_main_bytes: u64 = 0;

    for (path, size) in &all_files {
        if archive_file_set.contains(path) {
            continue;
        }
        let name_low = path
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(name_low.as_str(), ".ds_store" | "thumbs.db" | "desktop.ini")
            || path.to_string_lossy().to_ascii_lowercase().contains("__macosx")
        {
            continue;
        }

        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();

        if GAME_OR_STOP_EXTS.contains(&ext.as_str()) {
            return NestedDecision::StopWithInnerArchives {
                inner_paths,
                reason: format!("检测到 .{} 可执行/游戏资源文件，已自动停止套娃防误拆", ext),
            };
        }

        if matches!(ext.as_str(), "txt" | "url" | "nfo" | "md") && *size <= 512 * 1024 {
            if ext == "txt" {
                txt_files.push(path.clone());
            }
            continue;
        }

        if matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp") {
            total_img_count += 1;
            if total_img_count > 5 {
                return NestedDecision::StopWithInnerArchives {
                    inner_paths,
                    reason: "检测到大量图片资源，已自动停止套娃防误拆".to_string(),
                };
            }
            if *size <= 5 * 1024 * 1024 && small_img_count < 2 {
                small_img_count += 1;
                continue;
            }
        }

        if matches!(ext.as_str(), "mp4" | "mkv" | "avi" | "mov" | "mp3" | "wav" | "flac" | "ogg")
        {
            media_count += 1;
            if media_count > 2 {
                return NestedDecision::StopWithInnerArchives {
                    inner_paths,
                    reason: "检测到多个音视频媒体文件，已自动停止套娃防误拆".to_string(),
                };
            }
        }

        other_main_bytes = other_main_bytes.saturating_add(*size);
    }

    if txt_files.len() > 4 {
        return NestedDecision::StopWithInnerArchives {
            inner_paths,
            reason: "包含较多文本文件，停止自动套娃".to_string(),
        };
    }

    let total_main = archive_total_bytes.saturating_add(other_main_bytes);
    let ratio = if total_main == 0 {
        1.0
    } else {
        archive_total_bytes as f64 / total_main as f64
    };

    if ratio >= 0.85 {
        let extra_txt_passwords = extract_passwords_from_txt_files(&txt_files);
        NestedDecision::AutoRecurse {
            archives: inner_archives,
            extra_txt_passwords,
        }
    } else {
        NestedDecision::StopWithInnerArchives {
            inner_paths,
            reason: "内层压缩包体积占比不足 85%，已停止自动套娃".to_string(),
        }
    }
}

fn extract_passwords_from_txt_files(txt_files: &[PathBuf]) -> Vec<String> {
    let mut results = Vec::new();
    let mut seen = HashSet::new();
    for path in txt_files {
        let Ok(mut f) = File::open(path) else {
            continue;
        };
        let mut buf = vec![0u8; 8192];
        let Ok(n) = f.read(&mut buf) else {
            continue;
        };
        buf.truncate(n);
        let text = decode_txt(&buf);
        let (hints, _) = extract_password_hints(&text);
        for h in hints {
            if seen.insert(h.clone()) {
                results.push(h);
            }
        }
        for line in text.lines().take(6) {
            let t = line.trim();
            if !t.is_empty() && t.len() <= 40 && !t.contains("http") && seen.insert(t.to_string()) {
                results.push(t.to_string());
            }
        }
    }
    results
}

fn decode_txt(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.trim_start_matches('\u{feff}').to_string();
    }
    let mut det = EncodingDetector::new();
    det.feed(bytes, true);
    let enc = det.guess(None, true);
    if enc == SHIFT_JIS {
        SHIFT_JIS.decode(bytes).0.into_owned()
    } else if enc == UTF_8 {
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        GBK.decode(bytes).0.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn stops_recursion_when_game_exe_or_xp3_present() {
        let dir = std::env::temp_dir().join(format!("se_nest_game_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("game.exe"), b"MZ\x90\x00").unwrap();
        fs::write(dir.join("data.xp3"), b"XP3\x0d\x0a").unwrap();
        fs::write(dir.join("patch.zip"), &[0x50, 0x4B, 0x03, 0x04, 0, 0, 0, 0]).unwrap();

        match evaluate_nested_layer(&dir, ArchiveFormat::Zip) {
            NestedDecision::StopWithInnerArchives { inner_paths, .. } => {
                assert_eq!(inner_paths.len(), 1);
            }
            other => panic!("Expected StopWithInnerArchives, got {:?}", other),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_recurses_true_nested_archive_and_extracts_txt_password() {
        let dir = std::env::temp_dir().join(format!("se_nest_true_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let mut inner_zip = vec![0x50, 0x4B, 0x03, 0x04];
        inner_zip.resize(4096, 0);
        fs::write(dir.join("inner_pack.zip"), &inner_zip).unwrap();
        fs::write(dir.join("密码.txt"), "解压密码：secret888\n".as_bytes()).unwrap();

        match evaluate_nested_layer(&dir, ArchiveFormat::SevenZip) {
            NestedDecision::AutoRecurse {
                archives,
                extra_txt_passwords,
            } => {
                assert_eq!(archives.len(), 1);
                assert!(extra_txt_passwords.contains(&"secret888".to_string()));
            }
            other => panic!("Expected AutoRecurse, got {:?}", other),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_recurses_png_polyglot_jpg_inside_se_tmp_work_dir() {
        // 回归测试：工作目录祖先含 `.se_tmp_w_*` 时，必须能正常识别内层 PNG 图种 .jpg 并触发自动套娃
        let base = std::env::temp_dir().join(format!(".se_tmp_w_{}", &uuid::Uuid::new_v4().to_string()[..6]));
        let layer_dir = base.join("l0_abcd");
        fs::create_dir_all(&layer_dir).unwrap();

        let mut polyglot = Vec::new();
        polyglot.extend_from_slice(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
        polyglot.extend_from_slice(&0u32.to_be_bytes());
        polyglot.extend_from_slice(b"IEND");
        polyglot.extend_from_slice(&[0xAE, 0x42, 0x60, 0x82]);
        polyglot.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
        polyglot.extend_from_slice(&[0u8; 26]);
        polyglot.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
        polyglot.extend_from_slice(&[0u8; 18]);

        fs::write(layer_dir.join("26.09.jpg"), &polyglot).unwrap();

        match evaluate_nested_layer(&layer_dir, ArchiveFormat::Zip) {
            NestedDecision::AutoRecurse { archives, .. } => {
                assert_eq!(archives.len(), 1);
                assert_eq!(archives[0].format, ArchiveFormat::Zip);
                assert!(archives[0].embedded_payload.is_some());
            }
            other => panic!("Expected AutoRecurse for PNG polyglot inside .se_tmp_w_*, got {:?}", other),
        }

        let _ = fs::remove_dir_all(&base);
    }
}
