use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// 魔数探测仅读取文件头前 300 字节（覆盖 TAR 在偏移 257 的 ustar 标识）
const MAGIC_READ_LEN: usize = 300;
/// 尾部 EOCD 搜索窗口（覆盖 65535 字节注释 + 常见网盘尾部 18~64KB 防检测混淆填充）
const TAIL_EOCD_SCAN_LEN: u64 = 128 * 1024;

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

    pub fn canonical_ext(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::SevenZip => "7z",
            Self::Rar5 | Self::Rar4 => "rar",
            Self::Gzip => "gz",
            Self::Xz => "xz",
            Self::Zstd => "zst",
            Self::Bzip2 => "bz2",
            Self::Tar => "tar",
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
    Embedded { container: String, original_ext: String },
}

/// 嵌入在 MP4 / PNG / JPEG 媒体外壳内的真实压缩包字节区间 `[start, end)`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddedPayload {
    pub start: u64,
    pub end: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MagicMatch {
    pub format: ArchiveFormat,
    pub extension_status: ExtensionStatus,
    pub badge: Option<String>,
    /// 若为视频种 / 图种伪装，记录内部真实压缩包精确字节范围
    pub embedded_payload: Option<EmbeddedPayload>,
}

pub fn is_zip_container_blacklisted(ext_lower: &str) -> bool {
    ZIP_CONTAINER_BLACKLIST.contains(&ext_lower)
}

/// 识别压缩包格式：
/// 1) 优先读文件头前 300 字节识别标准/无后缀/假后缀压缩包
/// 2) 若文件头为 MP4/MOV (`ftyp`)、PNG (`89 50 4E 47`) 或 JPEG (`FF D8 FF`)，
///    通过极速结构化块跳转（MP4 atom / PNG chunk / JPEG 尾 EOCD 数学校验，< 0.2ms 无全盘线性扫描）
///    精准识别视频伪装 / 图种并定位精确 `[start, end)` 区间（兼容尾部追加 mdat 混淆字节）
pub fn detect_magic(path: &Path, is_direct_drop: bool) -> Result<Option<MagicMatch>, String> {
    let mut file = File::open(path).map_err(|e| format!("无法打开文件 {}: {e}", path.display()))?;
    let file_len = file
        .metadata()
        .map_err(|e| format!("无法获取文件大小 {}: {e}", path.display()))?
        .len();
    if file_len < 4 {
        return Ok(None);
    }

    let mut buf = [0u8; MAGIC_READ_LEN];
    let n = file
        .read(&mut buf)
        .map_err(|e| format!("读取文件头失败 {}: {e}", path.display()))?;
    if n < 3 {
        return Ok(None);
    }

    let head = &buf[..n];
    let ext_lower = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());

    // 1. 直接魔数命中
    if let Some(format) = match_magic_bytes(head) {
        if format.is_zip() && !is_direct_drop {
            if let Some(ref ext) = ext_lower {
                if is_zip_container_blacklisted(ext) {
                    return Ok(None);
                }
            }
        }
        let (extension_status, badge) = evaluate_extension_status(path, ext_lower.as_deref(), format);
        return Ok(Some(MagicMatch {
            format,
            extension_status,
            badge,
            embedded_payload: None,
        }));
    }

    // 2. 结构化媒体容器伪装探测（MP4 / PNG / JPEG）
    if let Some((format, container, payload)) = detect_embedded_in_media(&mut file, head, file_len) {
        let orig_ext = ext_lower.unwrap_or_else(|| container.to_string());
        let badge = match container {
            "mp4" => format!("[视频伪装 .{orig_ext} → {}]", format.label()),
            _ => format!("[图种伪装 .{orig_ext} → {}]", format.label()),
        };
        return Ok(Some(MagicMatch {
            format,
            extension_status: ExtensionStatus::Embedded {
                container: container.to_string(),
                original_ext: orig_ext,
            },
            badge: Some(badge),
            embedded_payload: Some(payload),
        }));
    }

    Ok(None)
}

fn detect_embedded_in_media(
    file: &mut File,
    head: &[u8],
    file_len: u64,
) -> Option<(ArchiveFormat, &'static str, EmbeddedPayload)> {
    // A. MP4 / MOV / M4V: bytes 4..8 == "ftyp"
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        if let Some(mp4_end) = walk_mp4_atoms_end(file, file_len) {
            if mp4_end < file_len {
                if let Some((fmt, payload)) = inspect_payload_at_offset(file, mp4_end, file_len) {
                    return Some((fmt, "mp4", payload));
                }
            }
        }
        return None;
    }

    // B. PNG: 89 50 4E 47 0D 0A 1A 0A
    if head.len() >= 8 && head[..8] == [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] {
        if let Some(png_end) = walk_png_iend_end(file, file_len) {
            if png_end < file_len {
                if let Some((fmt, payload)) = inspect_payload_at_offset(file, png_end, file_len) {
                    return Some((fmt, "png", payload));
                }
            }
        }
        return None;
    }

    // C. JPEG: FF D8 FF —— 极速尾部 ZIP EOCD 反向数学校验（不扫描图片正文，0 误报）
    if head.len() >= 3 && head[..3] == [0xFF, 0xD8, 0xFF] && file_len > 64 {
        if let Some(payload) = detect_zip_by_verified_tail_eocd(file, file_len) {
            return Some((ArchiveFormat::Zip, "jpeg", payload));
        }
    }

    None
}

/// 沿顶层 ISOBMFF (MP4/MOV) atom 跳转（仅 4~16 次 seek，< 0.1ms）定位正常视频结束偏移
fn walk_mp4_atoms_end(file: &mut File, file_len: u64) -> Option<u64> {
    let mut pos: u64 = 0;
    let mut valid_atoms = 0usize;

    for _ in 0..128 {
        if pos + 8 > file_len {
            break;
        }
        file.seek(SeekFrom::Start(pos)).ok()?;
        let mut hdr = [0u8; 16];
        let to_read = (file_len - pos).min(16) as usize;
        file.read_exact(&mut hdr[..to_read]).ok()?;

        let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let atom_type = &hdr[4..8];

        // 顶层 MP4 box 类型必须为可打印 ASCII（如 ftyp, free, wide, mdat, moov, udta, meta）
        if !atom_type.iter().all(|&b| (0x20..=0x7E).contains(&b)) {
            break;
        }

        let atom_size: u64 = if size32 == 1 {
            if to_read < 16 {
                break;
            }
            u64::from_be_bytes(hdr[8..16].try_into().ok()?)
        } else if size32 == 0 {
            file_len - pos
        } else {
            size32 as u64
        };

        if atom_size < 8 || pos.checked_add(atom_size)? > file_len {
            break;
        }
        pos += atom_size;
        valid_atoms += 1;
    }

    if valid_atoms >= 2 && pos > 0 {
        Some(pos)
    } else {
        None
    }
}

/// 沿 PNG chunk 链表跳转（< 0.2ms）定位 `IEND` 结束偏移
fn walk_png_iend_end(file: &mut File, file_len: u64) -> Option<u64> {
    let mut pos: u64 = 8;
    for _ in 0..4096 {
        if pos + 12 > file_len {
            return None;
        }
        file.seek(SeekFrom::Start(pos)).ok()?;
        let mut ch = [0u8; 8];
        file.read_exact(&mut ch).ok()?;
        let chunk_len = u32::from_be_bytes([ch[0], ch[1], ch[2], ch[3]]) as u64;
        let chunk_type = &ch[4..8];
        if !chunk_type.iter().all(|b| b.is_ascii_alphabetic()) {
            return None;
        }
        let next = pos.checked_add(12)?.checked_add(chunk_len)?;
        if next > file_len {
            return None;
        }
        pos = next;
        if chunk_type == b"IEND" {
            return Some(pos);
        }
    }
    None
}

/// 检查媒体结束偏移处是否紧跟 ZIP / 7Z / RAR 魔数，并精确定位 ZIP 尾部（剥离网盘尾部 mdat 等混淆字节）
fn inspect_payload_at_offset(
    file: &mut File,
    start: u64,
    file_len: u64,
) -> Option<(ArchiveFormat, EmbeddedPayload)> {
    if start + 16 > file_len {
        return None;
    }
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut probe = [0u8; 32];
    let to_read = (file_len - start).min(32) as usize;
    file.read_exact(&mut probe[..to_read]).ok()?;

    let fmt = match_magic_bytes(&probe[..to_read])?;
    match fmt {
        ArchiveFormat::Zip => {
            // 精确定位 ZIP EOCD（兼容尾部追加 ~18KB mdat 混淆字节）
            let end = find_zip_payload_end(file, start, file_len).unwrap_or(file_len);
            if end > start + 22 {
                Some((ArchiveFormat::Zip, EmbeddedPayload { start, end }))
            } else {
                None
            }
        }
        ArchiveFormat::SevenZip | ArchiveFormat::Rar4 | ArchiveFormat::Rar5 => {
            Some((fmt, EmbeddedPayload { start, end: file_len }))
        }
        _ => None,
    }
}

/// 从文件末尾 128KB 窗口定位 ZIP EOCD，计算准确 `zip_end = eocd_abs + 22 + comment_len`
fn find_zip_payload_end(file: &mut File, zip_start: u64, file_len: u64) -> Option<u64> {
    let available = file_len.checked_sub(zip_start)?;
    let scan_len = available.min(TAIL_EOCD_SCAN_LEN) as usize;
    let scan_start = file_len - scan_len as u64;
    file.seek(SeekFrom::Start(scan_start)).ok()?;
    let mut tail = vec![0u8; scan_len];
    file.read_exact(&mut tail).ok()?;

    if tail.len() < 22 {
        return None;
    }

    for i in (0..=tail.len() - 22).rev() {
        if tail[i..i + 4] == [0x50, 0x4B, 0x05, 0x06] {
            let eocd_abs = scan_start + i as u64;
            let cd_size = u32::from_le_bytes([tail[i + 12], tail[i + 13], tail[i + 14], tail[i + 15]]) as u64;
            let cd_off = u32::from_le_bytes([tail[i + 16], tail[i + 17], tail[i + 18], tail[i + 19]]) as u64;
            let cmt_len = u16::from_le_bytes([tail[i + 20], tail[i + 21]]) as u64;
            let Some(end_abs) = eocd_abs.checked_add(22).and_then(|v| v.checked_add(cmt_len)) else {
                continue;
            };
            if end_abs > file_len {
                continue;
            }
            // 校验中央目录偏移一致性（或 ZIP64 标记 0xFFFFFFFF）
            let cd_matches = cd_off == 0xFFFF_FFFF
                || cd_size == 0xFFFF_FFFF
                || zip_start
                    .checked_add(cd_off)
                    .and_then(|v| v.checked_add(cd_size))
                    == Some(eocd_abs);
            if cd_matches {
                return Some(end_abs);
            }
        }
    }
    None
}

/// 针对 JPEG：从末尾 128KB 寻找 ZIP EOCD，反向推算 `zip_start` 并严格双校验 `PK\x03\x04` + `PK\x01\x02`
fn detect_zip_by_verified_tail_eocd(file: &mut File, file_len: u64) -> Option<EmbeddedPayload> {
    let scan_len = file_len.min(TAIL_EOCD_SCAN_LEN) as usize;
    let scan_start = file_len - scan_len as u64;
    file.seek(SeekFrom::Start(scan_start)).ok()?;
    let mut tail = vec![0u8; scan_len];
    file.read_exact(&mut tail).ok()?;

    if tail.len() < 22 {
        return None;
    }

    for i in (0..=tail.len() - 22).rev() {
        if tail[i..i + 4] == [0x50, 0x4B, 0x05, 0x06] {
            let eocd_abs = scan_start + i as u64;
            let cd_size = u32::from_le_bytes([tail[i + 12], tail[i + 13], tail[i + 14], tail[i + 15]]) as u64;
            let cd_off = u32::from_le_bytes([tail[i + 16], tail[i + 17], tail[i + 18], tail[i + 19]]) as u64;
            let cmt_len = u16::from_le_bytes([tail[i + 20], tail[i + 21]]) as u64;
            let Some(end_abs) = eocd_abs.checked_add(22).and_then(|v| v.checked_add(cmt_len)) else {
                continue;
            };
            if end_abs > file_len || cd_size == 0 || cd_off == 0xFFFF_FFFF || cd_size == 0xFFFF_FFFF
            {
                continue;
            }
            let Some(cd_abs) = eocd_abs.checked_sub(cd_size) else {
                continue;
            };
            let Some(zip_start) = cd_abs.checked_sub(cd_off) else {
                continue;
            };
            if zip_start == 0 || zip_start >= cd_abs {
                continue;
            }
            // 双签名强校验：zip_start 必为 PK\x03\x04，cd_abs 必为 PK\x01\x02
            let mut sig1 = [0u8; 4];
            let mut sig2 = [0u8; 4];
            if file.seek(SeekFrom::Start(zip_start)).is_err() || file.read_exact(&mut sig1).is_err() {
                continue;
            }
            if file.seek(SeekFrom::Start(cd_abs)).is_err() || file.read_exact(&mut sig2).is_err() {
                continue;
            }
            if sig1 == [0x50, 0x4B, 0x03, 0x04] && sig2 == [0x50, 0x4B, 0x01, 0x02] {
                return Some(EmbeddedPayload {
                    start: zip_start,
                    end: end_abs,
                });
            }
        }
    }
    None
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
        None => true,
        Some(e) => {
            if is_zip_container_blacklisted(e) {
                return false;
            }
            if (e.len() == 3 && e.chars().all(|c| c.is_ascii_digit()))
                || (e.len() == 3
                    && (e.starts_with('z') || e.starts_with('r'))
                    && e[1..].chars().all(|c| c.is_ascii_digit()))
            {
                return true;
            }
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
    fn detects_tar_and_ignores_plain_jpeg_without_real_zip() {
        let mut tar_head = vec![0u8; 300];
        tar_head[257..262].copy_from_slice(b"ustar");
        let tar = temp_file("bundle.bin", &tar_head);
        let m = detect_magic(&tar, false).unwrap().unwrap();
        assert_eq!(m.format, ArchiveFormat::Tar);

        // 仅末尾有孤立 4 字节 PK\x03\x04 的普通图片绝不误报
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 16];
        jpg.extend_from_slice(&[0u8; 400]);
        jpg.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
        let img = temp_file("cover.jpg", &jpg);
        assert!(detect_magic(&img, false).unwrap().is_none());

        let _ = fs::remove_dir_all(tar.parent().unwrap());
        let _ = fs::remove_dir_all(img.parent().unwrap());
    }

    #[test]
    fn detects_mp4_disguised_zip_with_trailing_mdat_pad() {
        let mut data = Vec::new();
        // ftyp atom (20 bytes)
        data.extend_from_slice(&20u32.to_be_bytes());
        data.extend_from_slice(b"ftypisom\x00\x00\x02\x00isom");
        // mdat atom (16 bytes)
        data.extend_from_slice(&16u32.to_be_bytes());
        data.extend_from_slice(b"mdat01234567");
        let zip_start = data.len() as u64;

        // Minimal ZIP: local header (30+5) + CD (46+5) + EOCD (22)
        let name = b"a.txt";
        data.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
        data.extend_from_slice(&[0u8; 22]);
        data.extend_from_slice(&(name.len() as u16).to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(name);
        let cd_off = (data.len() as u64 - zip_start) as u32;
        data.extend_from_slice(&[0x50, 0x4B, 0x01, 0x02]);
        data.extend_from_slice(&[0u8; 24]);
        data.extend_from_slice(&(name.len() as u16).to_le_bytes());
        data.extend_from_slice(&[0u8; 16]);
        data.extend_from_slice(name);
        let cd_size = (data.len() as u64 - zip_start) as u32 - cd_off;
        data.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
        data.extend_from_slice(&[0u8; 8]);
        data.extend_from_slice(&cd_size.to_le_bytes());
        data.extend_from_slice(&cd_off.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        let zip_end = data.len() as u64;

        // 模拟网盘防扫描尾部混淆字节 + 伪造异常 EOCD + mdat（验证不会因伪 EOCD 提前中断）
        data.extend_from_slice(&[0xAA; 64]);
        data.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
        data.extend_from_slice(&[0xFF; 18]);
        data.extend_from_slice(&[0xAA; 64]);
        data.extend_from_slice(&8u32.to_be_bytes());
        data.extend_from_slice(b"mdat");

        let mp4 = temp_file("1.mp4", &data);
        let matched = detect_magic(&mp4, false).unwrap().unwrap();
        assert_eq!(matched.format, ArchiveFormat::Zip);
        assert_eq!(matched.badge.as_deref(), Some("[视频伪装 .mp4 → ZIP]"));
        assert_eq!(
            matched.embedded_payload,
            Some(EmbeddedPayload {
                start: zip_start,
                end: zip_end
            })
        );
        let _ = fs::remove_dir_all(mp4.parent().unwrap());
    }

    #[test]
    fn detects_png_polyglot_zip() {
        let mut data = Vec::new();
        data.extend_from_slice(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
        // IEND chunk (0 bytes payload)
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(b"IEND");
        data.extend_from_slice(&[0xAE, 0x42, 0x60, 0x82]);
        let zip_start = data.len() as u64;

        data.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
        data.extend_from_slice(&[0u8; 26]);
        data.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
        data.extend_from_slice(&[0u8; 18]);

        let img = temp_file("26.09.jpg", &data);
        let matched = detect_magic(&img, false).unwrap().unwrap();
        assert_eq!(matched.format, ArchiveFormat::Zip);
        assert_eq!(matched.badge.as_deref(), Some("[图种伪装 .jpg → ZIP]"));
        assert_eq!(matched.embedded_payload.unwrap().start, zip_start);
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
