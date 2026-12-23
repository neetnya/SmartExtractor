use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// 魔数探测仅读取文件头前 300 字节（覆盖 TAR 在偏移 257 的 ustar 标识，明确不做图种/视频种尾部扫描）
const MAGIC_READ_LEN: usize = 300;

/// 递归扫描目录时自动跳过的 ZIP 容器办公文档 / 应用包后缀黑名单
const ZIP_CONTAINER_BLACKLIST: &[&str] = &[
    "docx", "xlsx", "pptx", "docm", "xlsm", "pptm", "dotx", "xltx", "potx",
    "apk", "aab", "jar", "war", "ear", "odt", "ods", "odp", "epub", "xpi",
    "vsix", "nupkg", "whl", "ipa", "appx", "msix", "kmz",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveFormat {
    Zip,
    SevenZip,
    Rar5,
    Rar4,
    Gzip,
    Xz,
    Zstd,
    Bzip2,
    Tar,
}

impl ArchiveFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Zip => "ZIP",
            Self::SevenZip => "7Z",
            Self::Rar5 => "RAR5",
            Self::Rar4 => "RAR4",
            Self::Gzip => "GZIP",
            Self::Xz => "XZ",
            Self::Zstd => "ZSTD",
            Self::Bzip2 => "BZIP2",
            Self::Tar => "TAR",
        }
    }

    pub fn is_rar(self) -> bool {
        matches!(self, Self::Rar4 | Self::Rar5)
    }

    pub fn is_zip(self) -> bool {
        matches!(self, Self::Zip)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExtensionStatus {
    Normal,
    Missing,
    Fake { original_ext: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MagicMatch {
    pub format: ArchiveFormat,
    pub extension_status: ExtensionStatus,
    pub badge: Option<String>,
}

pub fn is_zip_container_blacklisted(ext_lower: &str) -> bool {
    ZIP_CONTAINER_BLACKLIST.contains(&ext_lower)
}

/// 仅读文件头前 300 字节识别压缩包格式（不做图种/视频种检测）
pub fn detect_magic(path: &Path, is_direct_drop: bool) -> Result<Option<MagicMatch>, String> {
    let mut file = File::open(path).map_err(|e| format!("无法打开文件 {}: {e}", path.display()))?;
    let mut buf = [0u8; MAGIC_READ_LEN];
    let n = file
        .read(&mut buf)
        .map_err(|e| format!("读取文件头失败 {}: {e}", path.display()))?;
    if n < 3 {
        return Ok(None);
    }

    let head = &buf[..n];
    let format = match match_magic_bytes(head) {
        Some(f) => f,
        None => return Ok(None),
    };

    let ext_lower = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());

    // 递归扫描目录时跳过 ZIP 容器办公/应用包黑名单；用户单独拖入该文件时按需处理
    if format.is_zip() && !is_direct_drop {
        if let Some(ref ext) = ext_lower {
            if is_zip_container_blacklisted(ext) {
                return Ok(None);
            }
        }
    }

    let (extension_status, badge) = evaluate_extension_status(path, ext_lower.as_deref(), format);

    Ok(Some(MagicMatch {
        format,
        extension_status,
        badge,
    }))
}

fn match_magic_bytes(head: &[u8]) -> Option<ArchiveFormat> {
    // RAR5: 52 61 72 21 1A 07 01 00
    if head.len() >= 8 && head[..8] == [0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00] {
        return Some(ArchiveFormat::Rar5);
    }
    // RAR4: 52 61 72 21 1A 07 00
    if head.len() >= 7 && head[..7] == [0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x00] {
        return Some(ArchiveFormat::Rar4);
    }
    // 7Z: 37 7A BC AF 27 1C
    if head.len() >= 6 && head[..6] == [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C] {
        return Some(ArchiveFormat::SevenZip);
    }
    // ZIP: PK\x03\x04 / PK\x05\x06 (empty) / PK\x07\x08 (split)
    if head.len() >= 4
        && head[0] == 0x50
        && head[1] == 0x4B
        && matches!((head[2], head[3]), (0x03, 0x04) | (0x05, 0x06) | (0x07, 0x08))
    {
        return Some(ArchiveFormat::Zip);
    }
    // XZ: FD 37 7A 58 5A 00
    if head.len() >= 6 && head[..6] == [0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00] {
        return Some(ArchiveFormat::Xz);
    }
    // ZSTD: 28 B5 2F FD
    if head.len() >= 4 && head[..4] == [0x28, 0xB5, 0x2F, 0xFD] {
        return Some(ArchiveFormat::Zstd);
    }
    // GZIP: 1F 8B 08
    if head.len() >= 3 && head[..3] == [0x1F, 0x8B, 0x08] {
        return Some(ArchiveFormat::Gzip);
    }
    // BZIP2: BZh[1-9]
    if head.len() >= 4
        && head[0] == b'B'
        && head[1] == b'Z'
        && head[2] == b'h'
        && (b'1'..=b'9').contains(&head[3])
    {
        return Some(ArchiveFormat::Bzip2);
    }
    // TAR: offset 257..262 == "ustar"
    if head.len() >= 262 && &head[257..262] == b"ustar" {
        return Some(ArchiveFormat::Tar);
    }
    None
}

fn evaluate_extension_status(
    path: &Path,
    ext_lower: Option<&str>,
    format: ArchiveFormat,
) -> (ExtensionStatus, Option<String>) {
    let Some(ext) = ext_lower else {
        return (
            ExtensionStatus::Missing,
            Some(format!("[无后缀 → {}]", format.label())),
        );
    };

    let file_name_lower = path
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let is_expected = match format {
        ArchiveFormat::Zip => {
            matches!(ext, "zip" | "cbz" | "z01")
                || file_name_lower.ends_with(".zip.001")
                || (ext == "001" && file_name_lower.contains(".zip."))
        }
        ArchiveFormat::SevenZip => {
            matches!(ext, "7z" | "cb7")
                || file_name_lower.ends_with(".7z.001")
                || ext == "001"
        }
        ArchiveFormat::Rar4 | ArchiveFormat::Rar5 => {
            matches!(ext, "rar" | "cbr" | "r00")
                || file_name_lower.ends_with(".rar.001")
        }
        ArchiveFormat::Gzip => matches!(ext, "gz" | "gzip" | "tgz"),
        ArchiveFormat::Xz => matches!(ext, "xz" | "txz"),
        ArchiveFormat::Zstd => matches!(ext, "zst" | "zstd" | "tzst"),
        ArchiveFormat::Bzip2 => matches!(ext, "bz2" | "bzip2" | "tbz" | "tbz2"),
        ArchiveFormat::Tar => matches!(ext, "tar"),
    };

    if is_expected {
        (ExtensionStatus::Normal, None)
    } else {
        (
            ExtensionStatus::Fake {
                original_ext: ext.to_string(),
            },
            Some(format!("[假后缀 .{} → {}]", ext, format.label())),
        )
    }
}

/// 判断一个未匹配到魔数的文件是否可能是分卷后续切片（供目录级扫描保留，避免误杀 .7z.002 / .zip.002 / 乱名分卷）
pub fn is_candidate_volume_slice(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());

    match ext.as_deref() {
        // 无后缀文件保留为潜在乱名分卷
        None => true,
        Some(e) => {
            if is_zip_container_blacklisted(e) {
                return false;
            }
            // 纯数字后缀（.002 ~ .999）或经典分卷后缀（.z01, .r00）
            if (e.len() == 3 && e.chars().all(|c| c.is_ascii_digit()))
                || (e.len() == 3
                    && (e.starts_with('z') || e.starts_with('r'))
                    && e[1..].chars().all(|c| c.is_ascii_digit()))
            {
                return true;
            }
            // 常见无关媒体/文本/可执行文件不视为无魔数切片，其余未知后缀保留
            !matches!(
                e,
                "txt" | "md" | "nfo" | "url" | "lnk" | "ini" | "json" | "xml" | "html" | "htm"
                    | "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "ico" | "svg"
                    | "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm"
                    | "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac"
                    | "exe" | "dll" | "sys" | "msi" | "bat" | "cmd" | "ps1" | "pdf" | "log"
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("se_magic_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn detects_fake_and_missing_extensions() {
        let no_ext = temp_file("mystery_archive", &[0x50, 0x4B, 0x03, 0x04, 0, 0, 0, 0]);
        let m1 = detect_magic(&no_ext, false).unwrap().unwrap();
        assert_eq!(m1.format, ArchiveFormat::Zip);
        assert_eq!(m1.badge.as_deref(), Some("[无后缀 → ZIP]"));

        let fake_dat = temp_file("pack.dat", &[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0, 0]);
        let m2 = detect_magic(&fake_dat, false).unwrap().unwrap();
        assert_eq!(m2.format, ArchiveFormat::SevenZip);
        assert_eq!(m2.badge.as_deref(), Some("[假后缀 .dat → 7Z]"));

        let _ = fs::remove_dir_all(no_ext.parent().unwrap());
        let _ = fs::remove_dir_all(fake_dat.parent().unwrap());
    }

    #[test]
    fn skips_zip_office_blacklist_on_dir_scan_but_allows_direct_drop() {
        let docx = temp_file("report.docx", &[0x50, 0x4B, 0x03, 0x04, 0, 0, 0, 0]);
        assert!(detect_magic(&docx, false).unwrap().is_none());
        let direct = detect_magic(&docx, true).unwrap().unwrap();
        assert_eq!(direct.format, ArchiveFormat::Zip);
        let _ = fs::remove_dir_all(docx.parent().unwrap());
    }

    #[test]
    fn detects_tar_and_ignores_jpeg_polyglot() {
        let mut tar_head = vec![0u8; 300];
        tar_head[257..262].copy_from_slice(b"ustar");
        let tar = temp_file("bundle.bin", &tar_head);
        let m = detect_magic(&tar, false).unwrap().unwrap();
        assert_eq!(m.format, ArchiveFormat::Tar);

        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 16];
        jpg.extend_from_slice(&[0u8; 400]);
        jpg.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
        let img = temp_file("cover.jpg", &jpg);
        assert!(detect_magic(&img, false).unwrap().is_none());

        let _ = fs::remove_dir_all(tar.parent().unwrap());
        let _ = fs::remove_dir_all(img.parent().unwrap());
    }

    #[test]
    fn retains_non_magic_volume_slices() {
        assert!(is_candidate_volume_slice(Path::new("game.7z.002")));
        assert!(is_candidate_volume_slice(Path::new("random_part_b")));
        assert!(!is_candidate_volume_slice(Path::new("readme.txt")));
        assert!(!is_candidate_volume_slice(Path::new("doc.docx")));
    }
}
