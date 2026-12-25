use chardetng::EncodingDetector;
use encoding_rs::{BIG5, EUC_KR, GBK, SHIFT_JIS, UTF_8};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const EOCD_SIG: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
const ZIP64_EOCD_LOCATOR_SIG: [u8; 4] = [0x50, 0x4B, 0x06, 0x07];
const ZIP64_EOCD_SIG: [u8; 4] = [0x50, 0x4B, 0x06, 0x06];
const CD_HEADER_SIG: [u8; 4] = [0x50, 0x4B, 0x01, 0x02];
const MAX_CD_READ_BYTES: usize = 16 * 1024 * 1024; // 16 MB 上限防超大包 OOM

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncodingDetection {
    /// "utf8" | "shift_jis" | "gbk" | "big5" | "euc_kr" | "auto"
    pub detected_encoding: String,
    pub display_label: String,
    pub codepage: Option<u32>,
    pub is_utf8_flagged: bool,
    pub has_non_ascii_legacy: bool,
    pub sample_names: Vec<String>,
    pub comment_preview: Option<String>,
}

impl EncodingDetection {
    pub fn default_non_zip() -> Self {
        Self {
            detected_encoding: "utf8".to_string(),
            display_label: "UTF-8 / 默认".to_string(),
            codepage: None,
            is_utf8_flagged: true,
            has_non_ascii_legacy: false,
            sample_names: Vec::new(),
            comment_preview: None,
        }
    }
}

/// 将用户手动下拉选择的编码模式映射到 7z `-mcp=` 代码页
pub fn codepage_for_mode(mode: &str) -> Option<u32> {
    match mode {
        "shift_jis" => Some(932),
        "gbk" => Some(936),
        "big5" => Some(950),
        "euc_kr" => Some(949),
        _ => None, // "utf8" 或 "auto"
    }
}

pub fn label_for_encoding(enc: &str) -> &'static str {
    match enc {
        "shift_jis" => "Shift-JIS (CP932)",
        "gbk" => "GBK (CP936)",
        "big5" => "Big5 (CP950)",
        "euc_kr" => "EUC-KR (CP949)",
        "utf8" => "UTF-8",
        _ => "Auto",
    }
}

/// 解析 ZIP 中央目录（兼容 ZIP64 EOCD 与 Info-ZIP 0x7075 Unicode 扩展头），
/// 剔除纯 ASCII 文件名后拼接所有非 UTF-8 原始字节送入 chardetng 并做解码有效性 + 日文假名二次校验。
pub fn detect_zip_encoding(path: &Path, prefer_cp932: bool) -> Result<EncodingDetection, String> {
    detect_zip_encoding_range(path, prefer_cp932, None)
}

/// 支持从伪装容器（MP4 / PNG / JPEG）的精确字节区间 `[start, end)` 直接预读内部 ZIP 编码与注释（< 1ms 零拷贝）
pub fn detect_zip_encoding_range(
    path: &Path,
    prefer_cp932: bool,
    range: Option<(u64, u64)>,
) -> Result<EncodingDetection, String> {
    let mut file = File::open(path).map_err(|e| format!("无法打开 ZIP 文件: {e}"))?;
    let actual_file_len = file
        .metadata()
        .map_err(|e| format!("无法获取文件大小: {e}"))?
        .len();

    let (base_offset, end_offset) = match range {
        Some((s, e)) if e > s && e <= actual_file_len => (s, e),
        _ => (0, actual_file_len),
    };
    let virtual_len = end_offset - base_offset;

    if virtual_len < 22 {
        return Ok(EncodingDetection::default_non_zip());
    }

    // 1. 从虚拟区间末尾寻找 EOCD (最大注释 65535 + EOCD 22)
    let tail_size = virtual_len.min(65_535 + 22 + 64) as usize;
    let tail_start = end_offset - tail_size as u64;
    file.seek(SeekFrom::Start(tail_start))
        .map_err(|e| format!("定位 ZIP 尾部失败: {e}"))?;
    let mut tail = vec![0u8; tail_size];
    file.read_exact(&mut tail)
        .map_err(|e| format!("读取 ZIP 尾部失败: {e}"))?;

    let eocd_pos_in_tail = find_eocd(&tail).ok_or_else(|| "未找到 ZIP EOCD 结构".to_string())?;
    let eocd = &tail[eocd_pos_in_tail..];
    if eocd.len() < 22 {
        return Err("ZIP EOCD 长度异常".to_string());
    }

    let cd_size_32 = u32::from_le_bytes([eocd[12], eocd[13], eocd[14], eocd[15]]) as u64;
    let cd_offset_32 = u32::from_le_bytes([eocd[16], eocd[17], eocd[18], eocd[19]]) as u64;
    let comment_len = u16::from_le_bytes([eocd[20], eocd[21]]) as usize;
    let comment_bytes: Vec<u8> = if eocd.len() >= 22 + comment_len && comment_len > 0 {
        eocd[22..22 + comment_len].to_vec()
    } else {
        Vec::new()
    };

    // 2. ZIP64 EOCD 兼容解析
    let (cd_offset_rel, cd_size) = if cd_offset_32 == 0xFFFF_FFFF || cd_size_32 == 0xFFFF_FFFF {
        resolve_zip64_cd(
            &mut file,
            tail_start + eocd_pos_in_tail as u64,
            base_offset,
            end_offset,
        )
        .unwrap_or((cd_offset_32, cd_size_32))
    } else {
        (cd_offset_32, cd_size_32)
    };

    let cd_abs_offset = base_offset.saturating_add(cd_offset_rel);

    // 3. 读取中央目录条目
    let mut non_ascii_names: Vec<Vec<u8>> = Vec::new();
    let mut all_flagged_utf8 = true;

    if cd_abs_offset < end_offset && cd_size > 0 {
        let read_len = (cd_size.min(end_offset - cd_abs_offset) as usize).min(MAX_CD_READ_BYTES);
        file.seek(SeekFrom::Start(cd_abs_offset))
            .map_err(|e| format!("定位中央目录失败: {e}"))?;
        let mut cd_buf = vec![0u8; read_len];
        file.read_exact(&mut cd_buf)
            .map_err(|e| format!("读取中央目录失败: {e}"))?;

        let mut offset = 0usize;
        while offset + 46 <= cd_buf.len() {
            if cd_buf[offset..offset + 4] != CD_HEADER_SIG {
                break;
            }
            let flags = u16::from_le_bytes([cd_buf[offset + 8], cd_buf[offset + 9]]);
            let name_len = u16::from_le_bytes([cd_buf[offset + 28], cd_buf[offset + 29]]) as usize;
            let extra_len = u16::from_le_bytes([cd_buf[offset + 30], cd_buf[offset + 31]]) as usize;
            let entry_comment_len =
                u16::from_le_bytes([cd_buf[offset + 32], cd_buf[offset + 33]]) as usize;

            let next_offset = offset + 46 + name_len + extra_len + entry_comment_len;
            if next_offset > cd_buf.len() {
                break;
            }

            let name_bytes = &cd_buf[offset + 46..offset + 46 + name_len];
            let extra_bytes = &cd_buf[offset + 46 + name_len..offset + 46 + name_len + extra_len];

            let is_utf8_bit = (flags & 0x0800) != 0;
            let has_unicode_extra = has_infozip_unicode_path(extra_bytes);

            if !is_utf8_bit && !has_unicode_extra {
                if name_bytes.iter().any(|&b| b >= 0x80) {
                    all_flagged_utf8 = false;
                    non_ascii_names.push(name_bytes.to_vec());
                }
            }

            offset = next_offset;
        }
    }

    let comment_has_non_ascii = comment_bytes.iter().any(|&b| b >= 0x80);

    // 若全部条目均为 UTF-8 标记或纯 ASCII，且无非 ASCII 注释
    if non_ascii_names.is_empty() && !comment_has_non_ascii {
        let comment_preview = if comment_bytes.is_empty() {
            None
        } else {
            Some(String::from_utf8_lossy(&comment_bytes).trim().to_string())
        };
        return Ok(EncodingDetection {
            detected_encoding: "utf8".to_string(),
            display_label: if all_flagged_utf8 {
                "UTF-8".to_string()
            } else {
                "ASCII / UTF-8".to_string()
            },
            codepage: None,
            is_utf8_flagged: all_flagged_utf8,
            has_non_ascii_legacy: false,
            sample_names: Vec::new(),
            comment_preview,
        });
    }

    // 4. 拼接所有含非 ASCII 字节的文件名与注释（用 \n 分隔，剔除纯 ASCII 干扰）
    let mut combined = Vec::new();
    for entry in &non_ascii_names {
        if !combined.is_empty() {
            combined.push(b'\n');
        }
        combined.extend_from_slice(entry);
    }
    if comment_has_non_ascii {
        if !combined.is_empty() {
            combined.push(b'\n');
        }
        combined.extend_from_slice(&comment_bytes);
    }

    let detected = classify_buffer(&combined, prefer_cp932);
    let encoding_ref = match detected {
        "shift_jis" => SHIFT_JIS,
        "gbk" => GBK,
        "big5" => BIG5,
        "euc_kr" => EUC_KR,
        _ => UTF_8,
    };

    let sample_names = non_ascii_names
        .iter()
        .take(5)
        .map(|raw| encoding_ref.decode(raw).0.into_owned())
        .collect();

    let comment_preview = if comment_bytes.is_empty() {
        None
    } else {
        let decoded = encoding_ref.decode(&comment_bytes).0.trim().to_string();
        if decoded.is_empty() {
            None
        } else {
            Some(decoded)
        }
    };

    Ok(EncodingDetection {
        detected_encoding: detected.to_string(),
        display_label: label_for_encoding(detected).to_string(),
        codepage: codepage_for_mode(detected),
        is_utf8_flagged: false,
        has_non_ascii_legacy: !non_ascii_names.is_empty(),
        sample_names,
        comment_preview,
    })
}

/// 综合 chardetng（中性优先）与解码有效性 / 全角日文假名特征二次校验
fn classify_buffer(buf: &[u8], prefer_cp932: bool) -> &'static str {
    // 若严格合法 UTF-8 且包含典型多字节 UTF-8 字符，直接判 UTF-8
    if let Ok(s) = std::str::from_utf8(buf) {
        if s.chars().any(|c| c as u32 > 0x7F) {
            return "utf8";
        }
    }

    let mut detector = EncodingDetector::new();
    detector.feed(buf, true);
    let neutral_guess = detector.guess(None, true);

    let (sjis_text, _, sjis_err) = SHIFT_JIS.decode(buf);
    let (gbk_text, _, gbk_err) = GBK.decode(buf);

    let sjis_fullwidth_kana = count_fullwidth_kana(&sjis_text);
    let sjis_halfwidth_kana = count_halfwidth_kana(&sjis_text);
    let sjis_bad = count_replacement_or_ctrl(&sjis_text);
    let gbk_bad = count_replacement_or_ctrl(&gbk_text);

    // 强日文特征：Shift-JIS 无解码错、无异常半角片假名（GBK 字节误解码为 SJIS 极易产生半角片假名）、且含全角平/片假名
    if !sjis_err && sjis_bad == 0 && sjis_halfwidth_kana == 0 && sjis_fullwidth_kana >= 2 {
        return "shift_jis";
    }

    if neutral_guess == SHIFT_JIS {
        if !sjis_err && sjis_bad == 0 {
            return "shift_jis";
        }
        if !gbk_err && gbk_bad == 0 {
            return "gbk";
        }
        return "shift_jis";
    }

    if neutral_guess == GBK {
        if !gbk_err && gbk_bad == 0 {
            return "gbk";
        }
        if !sjis_err && sjis_bad == 0 {
            return "shift_jis";
        }
        return "gbk";
    }

    if neutral_guess == BIG5 {
        return "big5";
    }
    if neutral_guess == EUC_KR {
        return "euc_kr";
    }
    if neutral_guess == UTF_8 {
        return "utf8";
    }

    // 中性判断不确定（如极短文件名落到 windows-1252）时，再用 prefer_cp932 与解码洁净度裁决
    if prefer_cp932 {
        let jp_guess = detector.guess(Some(b"jp"), true);
        if jp_guess == SHIFT_JIS && !sjis_err && sjis_bad == 0 && sjis_halfwidth_kana == 0 {
            return "shift_jis";
        }
    }

    let sjis_clean = !sjis_err && sjis_bad == 0 && sjis_halfwidth_kana == 0;
    let gbk_clean = !gbk_err && gbk_bad == 0;

    match (sjis_clean, gbk_clean) {
        (true, false) => "shift_jis",
        (false, true) => "gbk",
        (true, true) => {
            if prefer_cp932 {
                "shift_jis"
            } else {
                "gbk"
            }
        }
        (false, false) => {
            if prefer_cp932 {
                "shift_jis"
            } else {
                "gbk"
            }
        }
    }
}

fn count_fullwidth_kana(s: &str) -> usize {
    s.chars()
        .filter(|&c| {
            ('\u{3040}'..='\u{309F}').contains(&c) // Hiragana
                || ('\u{30A0}'..='\u{30FF}').contains(&c) // Katakana
        })
        .count()
}

fn count_halfwidth_kana(s: &str) -> usize {
    s.chars()
        .filter(|&c| ('\u{FF65}'..='\u{FF9F}').contains(&c))
        .count()
}

fn count_replacement_or_ctrl(s: &str) -> usize {
    s.chars()
        .filter(|&c| c == '\u{FFFD}' || (c.is_control() && c != '\n' && c != '\r' && c != '\t'))
        .count()
}

fn find_eocd(tail: &[u8]) -> Option<usize> {
    if tail.len() < 22 {
        return None;
    }
    for i in (0..=tail.len() - 22).rev() {
        if tail[i..i + 4] == EOCD_SIG {
            let comment_len = u16::from_le_bytes([tail[i + 20], tail[i + 21]]) as usize;
            if i + 22 + comment_len == tail.len() {
                return Some(i);
            }
        }
    }
    // 放宽一次（兼容末尾有少量填充字节的异常 ZIP）
    for i in (0..=tail.len() - 22).rev() {
        if tail[i..i + 4] == EOCD_SIG {
            return Some(i);
        }
    }
    None
}

fn resolve_zip64_cd(
    file: &mut File,
    eocd_abs_offset: u64,
    base_offset: u64,
    end_offset: u64,
) -> Option<(u64, u64)> {
    if eocd_abs_offset < base_offset + 20 {
        return None;
    }
    let locator_offset = eocd_abs_offset - 20;
    file.seek(SeekFrom::Start(locator_offset)).ok()?;
    let mut loc = [0u8; 20];
    file.read_exact(&mut loc).ok()?;
    if loc[0..4] != ZIP64_EOCD_LOCATOR_SIG {
        return None;
    }

    let z64_rel = u64::from_le_bytes(loc[8..16].try_into().ok()?);
    let z64_abs = base_offset.checked_add(z64_rel)?;
    if z64_abs + 56 > end_offset {
        return None;
    }
    file.seek(SeekFrom::Start(z64_abs)).ok()?;
    let mut z64 = [0u8; 56];
    file.read_exact(&mut z64).ok()?;
    if z64[0..4] != ZIP64_EOCD_SIG {
        return None;
    }

    let cd_size = u64::from_le_bytes(z64[40..48].try_into().ok()?);
    let cd_offset = u64::from_le_bytes(z64[48..56].try_into().ok()?);
    Some((cd_offset, cd_size))
}

/// 直接从嵌入 ZIP 区间 `[start, end)` 预读文件目录树（< 1ms 零拷贝，无需先切片即可预览注释/加密/WizTree）
pub fn inspect_embedded_zip_entries(
    path: &Path,
    start: u64,
    end: u64,
    enc: &EncodingDetection,
) -> Option<crate::inspect::tree::ArchiveInspection> {
    use crate::inspect::comment::build_comment_info;
    use crate::inspect::tree::{
        build_category_stats, detect_likely_nested_shell, detect_single_chain_breadcrumb,
        select_probe_file, ArchiveEntry, ArchiveInspection,
    };
    use crate::scanner::magic::ArchiveFormat;

    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if end <= start || end > file_len || end - start < 22 {
        return None;
    }

    let virtual_len = end - start;
    let tail_size = virtual_len.min(65_535 + 22 + 64) as usize;
    let tail_start = end - tail_size as u64;
    file.seek(SeekFrom::Start(tail_start)).ok()?;
    let mut tail = vec![0u8; tail_size];
    file.read_exact(&mut tail).ok()?;

    let eocd_pos = find_eocd(&tail)?;
    let eocd = &tail[eocd_pos..];
    let cd_size_32 = u32::from_le_bytes([eocd[12], eocd[13], eocd[14], eocd[15]]) as u64;
    let cd_off_32 = u32::from_le_bytes([eocd[16], eocd[17], eocd[18], eocd[19]]) as u64;

    let (cd_rel, cd_size) = if cd_off_32 == 0xFFFF_FFFF || cd_size_32 == 0xFFFF_FFFF {
        resolve_zip64_cd(&mut file, tail_start + eocd_pos as u64, start, end)
            .unwrap_or((cd_off_32, cd_size_32))
    } else {
        (cd_off_32, cd_size_32)
    };

    let cd_abs = start.checked_add(cd_rel)?;
    if cd_abs >= end || cd_size == 0 {
        return None;
    }
    let read_len = (cd_size.min(end - cd_abs) as usize).min(MAX_CD_READ_BYTES);
    file.seek(SeekFrom::Start(cd_abs)).ok()?;
    let mut cd_buf = vec![0u8; read_len];
    file.read_exact(&mut cd_buf).ok()?;

    let encoding_ref = match enc.detected_encoding.as_str() {
        "shift_jis" => SHIFT_JIS,
        "gbk" => GBK,
        "big5" => BIG5,
        "euc_kr" => EUC_KR,
        _ => UTF_8,
    };

    let mut entries = Vec::new();
    let mut offset = 0usize;
    while offset + 46 <= cd_buf.len() {
        if cd_buf[offset..offset + 4] != CD_HEADER_SIG {
            break;
        }
        let flags = u16::from_le_bytes([cd_buf[offset + 8], cd_buf[offset + 9]]);
        let uncomp_size = u32::from_le_bytes([
            cd_buf[offset + 24],
            cd_buf[offset + 25],
            cd_buf[offset + 26],
            cd_buf[offset + 27],
        ]) as u64;
        let name_len = u16::from_le_bytes([cd_buf[offset + 28], cd_buf[offset + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd_buf[offset + 30], cd_buf[offset + 31]]) as usize;
        let cmt_len = u16::from_le_bytes([cd_buf[offset + 32], cd_buf[offset + 33]]) as usize;
        let next = offset + 46 + name_len + extra_len + cmt_len;
        if next > cd_buf.len() {
            break;
        }
        let name_bytes = &cd_buf[offset + 46..offset + 46 + name_len];
        let is_utf8 = (flags & 0x0800) != 0;
        let decoded = if is_utf8 {
            String::from_utf8_lossy(name_bytes).into_owned()
        } else {
            encoding_ref.decode(name_bytes).0.into_owned()
        };
        let is_dir = decoded.ends_with('/') || decoded.ends_with('\\');
        let encrypted = (flags & 0x0001) != 0;
        entries.push(ArchiveEntry {
            path: decoded,
            size: uncomp_size,
            is_dir,
            encrypted,
            block: None,
        });
        offset = next;
    }

    let file_entries: Vec<&ArchiveEntry> = entries.iter().filter(|e| !e.is_dir).collect();
    let file_count = file_entries.len();
    let total_uncompressed_size: u64 = file_entries.iter().map(|e| e.size).sum();
    let content_encrypted = file_entries.iter().any(|e| e.encrypted);
    let probe_file = select_probe_file(false, &file_entries);
    let sample_entries = file_entries.iter().take(6).map(|e| e.path.clone()).collect();
    let category_stats = build_category_stats(&file_entries);
    let breadcrumb = detect_single_chain_breadcrumb(&file_entries);
    // 媒体伪装包内若仅包含 1 个超大图片（>20MB，常见为双层 MP4->JPG 图种套娃），自动视作套娃外壳延后过滤
    let has_oversized_polyglot_img = file_count == 1
        && file_entries[0].size > 20 * 1024 * 1024
        && matches!(
            Path::new(&file_entries[0].path)
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .as_deref(),
            Some("jpg" | "jpeg" | "png" | "mp4" | "mkv")
        );
    let is_likely_nested_shell =
        detect_likely_nested_shell(&file_entries) || has_oversized_polyglot_img;

    let comment = build_comment_info(
        ArchiveFormat::Zip,
        enc.comment_preview.as_deref(),
        None,
        None,
        path,
        None,
    );

    Some(ArchiveInspection {
        inspected: true,
        header_encrypted: false,
        content_encrypted,
        is_solid: false,
        file_count,
        total_uncompressed_size,
        probe_file,
        comment,
        sample_entries,
        category_stats,
        breadcrumb,
        is_likely_nested_shell,
        inspected_codepage: enc.codepage,
        entries,
    })
}

/// 检查是否存在 Info-ZIP Unicode Path Extra Field (Header ID = 0x7075)
fn has_infozip_unicode_path(extra: &[u8]) -> bool {
    let mut i = 0;
    while i + 4 <= extra.len() {
        let header_id = u16::from_le_bytes([extra[i], extra[i + 1]]);
        let data_size = u16::from_le_bytes([extra[i + 2], extra[i + 3]]) as usize;
        if header_id == 0x7075 && data_size > 5 && i + 4 + data_size <= extra.len() {
            return true;
        }
        i += 4 + data_size;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// 构造一个结构完整的最小 ZIP（Central Directory + EOCD），用于精准验证编码探测
    fn build_synthetic_zip(entries: &[(&[u8], u16)], comment: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut cd = Vec::new();

        for (name, flags) in entries {
            let local_offset = buf.len() as u32;
            // Local file header (30 bytes + name)
            buf.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
            buf.extend_from_slice(&20u16.to_le_bytes()); // version
            buf.extend_from_slice(&flags.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes()); // method
            buf.extend_from_slice(&0u16.to_le_bytes()); // time
            buf.extend_from_slice(&0u16.to_le_bytes()); // date
            buf.extend_from_slice(&0u32.to_le_bytes()); // crc
            buf.extend_from_slice(&0u32.to_le_bytes()); // comp
            buf.extend_from_slice(&0u32.to_le_bytes()); // uncomp
            buf.extend_from_slice(&(name.len() as u16).to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
            buf.extend_from_slice(name);

            // Central directory header (46 bytes + name)
            cd.extend_from_slice(&CD_HEADER_SIG);
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&flags.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes()); // extra
            cd.extend_from_slice(&0u16.to_le_bytes()); // comment
            cd.extend_from_slice(&0u16.to_le_bytes()); // disk
            cd.extend_from_slice(&0u16.to_le_bytes()); // int attr
            cd.extend_from_slice(&0u32.to_le_bytes()); // ext attr
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name);
        }

        let cd_offset = buf.len() as u32;
        let cd_size = cd.len() as u32;
        buf.extend_from_slice(&cd);

        // EOCD (22 bytes + comment)
        buf.extend_from_slice(&EOCD_SIG);
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        buf.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        buf.extend_from_slice(&cd_size.to_le_bytes());
        buf.extend_from_slice(&cd_offset.to_le_bytes());
        buf.extend_from_slice(&(comment.len() as u16).to_le_bytes());
        buf.extend_from_slice(comment);
        buf
    }

    #[test]
    fn detects_shift_jis_zip_mixed_with_many_ascii_entries() {
        let (jp1, _, _) = SHIFT_JIS.encode("アリスと魔法の森/設定資料.txt");
        let (jp2, _, _) = SHIFT_JIS.encode("おまけCG/立ち絵.png");
        let (cmt, _, _) = SHIFT_JIS.encode("パスワード: alice2026");

        let mut entries: Vec<(&[u8], u16)> = vec![
            (b"data/bg/001.png", 0),
            (b"data/bg/002.png", 0),
            (b"data/bgm/track01.ogg", 0),
            (b"data/system/init.ini", 0),
            (jp1.as_ref(), 0),
            (jp2.as_ref(), 0),
        ];
        // 再塞入几十个纯 ASCII 路径验证不会稀释统计
        for _ in 0..30 {
            entries.push((b"assets/common/sprite_01.png", 0));
        }

        let bytes = build_synthetic_zip(&entries, cmt.as_ref());
        let path = std::env::temp_dir().join(format!("se_sjis_{}.zip", uuid::Uuid::new_v4()));
        fs::write(&path, bytes).unwrap();

        let res = detect_zip_encoding(&path, true).unwrap();
        let _ = fs::remove_file(&path);

        assert_eq!(res.detected_encoding, "shift_jis");
        assert_eq!(res.codepage, Some(932));
        assert!(res.sample_names.iter().any(|s| s.contains("アリス")));
        assert!(res.comment_preview.unwrap_or_default().contains("パスワード"));
    }

    #[test]
    fn detects_gbk_zip() {
        let (cn1, _, _) = GBK.encode("合集资源/中文说明文档.txt");
        let (cn2, _, _) = GBK.encode("合集资源/高清视频演示.mp4");
        let bytes = build_synthetic_zip(&[(cn1.as_ref(), 0), (cn2.as_ref(), 0)], b"");
        let path = std::env::temp_dir().join(format!("se_gbk_{}.zip", uuid::Uuid::new_v4()));
        fs::write(&path, bytes).unwrap();

        let res = detect_zip_encoding(&path, true).unwrap();
        let _ = fs::remove_file(&path);

        assert_eq!(res.detected_encoding, "gbk");
        assert_eq!(res.codepage, Some(936));
    }

    #[test]
    fn respects_utf8_bit11_flag() {
        let name = "日本語テスト/中文测试.txt".as_bytes();
        let bytes = build_synthetic_zip(&[(name, 0x0800)], b"");
        let path = std::env::temp_dir().join(format!("se_utf8_{}.zip", uuid::Uuid::new_v4()));
        fs::write(&path, bytes).unwrap();

        let res = detect_zip_encoding(&path, true).unwrap();
        let _ = fs::remove_file(&path);

        assert_eq!(res.detected_encoding, "utf8");
        assert_eq!(res.codepage, None);
        assert!(res.is_utf8_flagged);
    }
}
