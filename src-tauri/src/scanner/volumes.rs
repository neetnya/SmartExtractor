use crate::scanner::magic::ArchiveFormat;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RarHeaderVolumeInfo {
    pub is_rar5: bool,
    pub is_volume: bool,
    pub is_first_volume: bool,
    /// RAR5 精确 0-based 分卷序号；RAR4 或 RAR5 加密头为 None
    pub volume_number: Option<u64>,
    pub header_encrypted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeGroupInfo {
    /// 按解压顺序排列的完整分卷路径列表（第 0 项为首卷）
    pub ordered_paths: Vec<String>,
    /// 置信度："high" | "low"（low 时前端可高亮提醒弹出 VolumeReorderModal）
    pub confidence: String,
    /// 是否需要零拷贝硬链接虚拟重组（非标准命名分卷时为 true）
    pub needs_virtual_assembly: bool,
    /// 分组依据说明（如 "RAR5 Header 精确序号" / "同目录等长切片归组"）
    pub reason: String,
    /// 非 NTFS 降级策略："auto" | "copy_temp" | "rename_in_place"
    pub fallback_strategy: String,
}

/// 解析 RAR5 Main Archive Header（读取 Volume 标志与精确 0-based volume_number）
pub fn parse_rar5_volume_info(path: &Path) -> Option<RarHeaderVolumeInfo> {
    let mut file = File::open(path).ok()?;
    let mut buf = [0u8; 256];
    let n = file.read(&mut buf).ok()?;
    if n < 16 || buf[..8] != [0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00] {
        return None;
    }

    // Offset 8..12 is 4-byte HEAD_CRC, then vint HEAD_SIZE, vint HEAD_TYPE, vint HEAD_FLAGS
    let mut pos = 12usize;
    let (_head_size, next) = read_vint(&buf[..n], pos)?;
    pos = next;
    let (head_type, next) = read_vint(&buf[..n], pos)?;
    pos = next;
    let (head_flags, next) = read_vint(&buf[..n], pos)?;
    pos = next;

    // Header type 4 = Archive Encryption Header (-hp)
    if head_type == 4 {
        return Some(RarHeaderVolumeInfo {
            is_rar5: true,
            is_volume: false,
            is_first_volume: false,
            volume_number: None,
            header_encrypted: true,
        });
    }

    // Header type 1 = Main Archive Header
    if head_type != 1 {
        return None;
    }

    // Optional Extra area size (bit 0) & Data size (bit 1)
    if (head_flags & 0x0001) != 0 {
        let (_extra_size, next) = read_vint(&buf[..n], pos)?;
        pos = next;
    }
    if (head_flags & 0x0002) != 0 {
        let (_data_size, next) = read_vint(&buf[..n], pos)?;
        pos = next;
    }

    let (archive_flags, next) = read_vint(&buf[..n], pos)?;
    pos = next;

    let is_volume = (archive_flags & 0x0001) != 0;
    let has_vol_num = (archive_flags & 0x0002) != 0;

    if !is_volume {
        return Some(RarHeaderVolumeInfo {
            is_rar5: true,
            is_volume: false,
            is_first_volume: true,
            volume_number: None,
            header_encrypted: false,
        });
    }

    // 按 RAR5 规范：首卷置 is_volume 但不置 has_vol_num（等价于 0-based volume_number = 0）
    let vol_num = if has_vol_num {
        let (v, _) = read_vint(&buf[..n], pos)?;
        v
    } else {
        0
    };

    Some(RarHeaderVolumeInfo {
        is_rar5: true,
        is_volume: true,
        is_first_volume: vol_num == 0,
        volume_number: Some(vol_num),
        header_encrypted: false,
    })
}

/// 解析 RAR4 Main Header（读取 MHD_VOLUME / MHD_FIRSTVOLUME / MHD_PASSWORD）
pub fn parse_rar4_volume_info(path: &Path) -> Option<RarHeaderVolumeInfo> {
    let mut file = File::open(path).ok()?;
    let mut buf = [0u8; 32];
    let n = file.read(&mut buf).ok()?;
    if n < 14 || buf[..7] != [0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x00] {
        return None;
    }
    // Offset 7..9 = HEAD_CRC, 9 = HEAD_TYPE (0x73 = MAIN_HEAD), 10..12 = HEAD_FLAGS
    if buf[9] != 0x73 {
        return None;
    }
    let flags = u16::from_le_bytes([buf[10], buf[11]]);
    let is_volume = (flags & 0x0001) != 0;
    let header_encrypted = (flags & 0x0080) != 0;
    let is_first_volume = (flags & 0x0100) != 0 || !is_volume;

    Some(RarHeaderVolumeInfo {
        is_rar5: false,
        is_volume,
        is_first_volume,
        volume_number: if is_first_volume && is_volume {
            Some(0)
        } else {
            None
        },
        header_encrypted,
    })
}

fn read_vint(buf: &[u8], mut pos: usize) -> Option<(u64, usize)> {
    let mut val: u64 = 0;
    let mut shift = 0u32;
    for _ in 0..10 {
        let b = *buf.get(pos)?;
        pos += 1;
        val |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            return Some((val, pos));
        }
        shift += 7;
    }
    None
}

/// 自然排序键（将文件名中的数字段按数值比较，辅助乱名分卷排序）
pub fn natural_sort_key(path: &Path) -> Vec<(bool, u64, String)> {
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let mut tokens = Vec::new();
    let mut chars = name.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_digit() {
            let mut num_str = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_digit() {
                    num_str.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            let n = num_str.parse::<u64>().unwrap_or(u64::MAX);
            tokens.push((true, n, num_str));
        } else {
            let mut text = String::new();
            while let Some(&c) = chars.peek() {
                if !c.is_ascii_digit() {
                    text.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            tokens.push((false, 0, text));
        }
    }
    tokens
}

/// 检查一组分卷是否已经是引擎可直接识别的标准分卷命名
pub fn is_standard_volume_naming(paths: &[PathBuf], format: ArchiveFormat) -> bool {
    if paths.len() <= 1 {
        return true;
    }
    let names: Vec<String> = paths
        .iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()))
        .collect();
    if names.len() != paths.len() {
        return false;
    }

    match format {
        ArchiveFormat::Rar4 | ArchiveFormat::Rar5 => {
            // 全是同前缀 .partN.rar 或 .rar + .r00/.r01
            let all_part_rar = names.iter().all(|n| n.contains(".part") && n.ends_with(".rar"));
            let old_style = names[0].ends_with(".rar")
                && names[1..].iter().all(|n| {
                    n.len() >= 4
                        && n.as_bytes()[n.len() - 4] == b'.'
                        && n.as_bytes()[n.len() - 3] == b'r'
                        && n[n.len() - 2..].chars().all(|c| c.is_ascii_digit())
                });
            all_part_rar || old_style
        }
        ArchiveFormat::SevenZip | ArchiveFormat::Zip => {
            let all_numeric = names.iter().enumerate().all(|(idx, n)| {
                let expected = format!(".{:03}", idx + 1);
                n.ends_with(&expected)
            });
            if all_numeric {
                let prefix0 = &names[0][..names[0].len() - 4];
                return names.iter().all(|n| &n[..n.len() - 4] == prefix0);
            }
            false
        }
        _ => false,
    }
}

/// 虚拟分卷重组守卫：Drop 时自动清理 `.se_tmp_vol_*` 临时目录（绝不修改/删除原始分卷）
#[derive(Debug)]
pub struct VirtualVolumeGuard {
    pub temp_dir: Option<PathBuf>,
    pub entry_archive_path: PathBuf,
    pub mode_used: String,
}

impl Drop for VirtualVolumeGuard {
    fn drop(&mut self) {
        if let Some(ref dir) = self.temp_dir {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

#[derive(Debug, Clone)]
pub enum VolumeAssemblyError {
    HardLinkUnsupported(String),
    Io(String),
}

/// 在源分卷同卷隐藏临时目录创建零拷贝硬链接规范命名分卷；
/// 若文件系统不支持硬链接（exFAT/FAT32/SMB/网盘挂载盘），根据用户策略降级或返回 HardLinkUnsupported 交由前端确认。
pub fn prepare_virtual_volumes(
    ordered_paths: &[PathBuf],
    format: ArchiveFormat,
    fallback_strategy: &str,
) -> Result<VirtualVolumeGuard, VolumeAssemblyError> {
    if ordered_paths.is_empty() {
        return Err(VolumeAssemblyError::Io("分卷列表为空".to_string()));
    }
    if ordered_paths.len() == 1 || is_standard_volume_naming(ordered_paths, format) {
        return Ok(VirtualVolumeGuard {
            temp_dir: None,
            entry_archive_path: ordered_paths[0].clone(),
            mode_used: "native".to_string(),
        });
    }

    let first_parent = ordered_paths[0]
        .parent()
        .unwrap_or_else(|| Path::new("."));

    // 若用户已明确选择「原地规范化重命名」降级
    if fallback_strategy == "rename_in_place" {
        let mut renamed_first = None;
        for (idx, src) in ordered_paths.iter().enumerate() {
            let canonical_name = canonical_volume_name(idx, ordered_paths.len(), format, "volume");
            let dst = first_parent.join(&canonical_name);
            if src != &dst {
                if dst.exists() {
                    return Err(VolumeAssemblyError::Io(format!(
                        "原地重命名冲突，目标已存在: {}",
                        dst.display()
                    )));
                }
                fs::rename(src, &dst)
                    .map_err(|e| VolumeAssemblyError::Io(format!("原地重命名失败: {e}")))?;
            }
            if idx == 0 {
                renamed_first = Some(dst);
            }
        }
        return Ok(VirtualVolumeGuard {
            temp_dir: None,
            entry_archive_path: renamed_first.unwrap(),
            mode_used: "rename_in_place".to_string(),
        });
    }

    let short_id = &uuid::Uuid::new_v4().to_string()[..8];

    // 若用户已选择「临时复制重组」降级
    if fallback_strategy == "copy_temp" {
        let copy_base = std::env::temp_dir().join(format!(".se_tmp_vol_{short_id}"));
        fs::create_dir_all(&copy_base)
            .map_err(|e| VolumeAssemblyError::Io(format!("创建临时复制目录失败: {e}")))?;
        let mut first_entry = None;
        for (idx, src) in ordered_paths.iter().enumerate() {
            let name = canonical_volume_name(idx, ordered_paths.len(), format, "archive");
            let dst = copy_base.join(name);
            if let Err(e) = fs::copy(src, &dst) {
                let _ = fs::remove_dir_all(&copy_base);
                return Err(VolumeAssemblyError::Io(format!("复制分卷到临时目录失败: {e}")));
            }
            if idx == 0 {
                first_entry = Some(dst);
            }
        }
        return Ok(VirtualVolumeGuard {
            temp_dir: Some(copy_base),
            entry_archive_path: first_entry.unwrap(),
            mode_used: "copy_temp".to_string(),
        });
    }

    // 默认首选：源包同卷零拷贝硬链接虚拟重组
    let temp_dir = first_parent.join(format!(".se_tmp_vol_{short_id}"));
    if let Err(e) = fs::create_dir_all(&temp_dir) {
        return Err(VolumeAssemblyError::HardLinkUnsupported(format!(
            "无法在源目录创建硬链接临时目录（可能为只读或网络共享）: {e}"
        )));
    }

    let mut first_entry = None;
    for (idx, src) in ordered_paths.iter().enumerate() {
        let name = canonical_volume_name(idx, ordered_paths.len(), format, "archive");
        let dst = temp_dir.join(name);
        if let Err(e) = fs::hard_link(src, &dst) {
            let _ = fs::remove_dir_all(&temp_dir);
            return Err(VolumeAssemblyError::HardLinkUnsupported(format!(
                "当前盘符不支持 NTFS 硬链接（exFAT / FAT32 / SMB / 网盘挂载盘常见）: {e}"
            )));
        }
        if idx == 0 {
            first_entry = Some(dst);
        }
    }

    Ok(VirtualVolumeGuard {
        temp_dir: Some(temp_dir),
        entry_archive_path: first_entry.unwrap(),
        mode_used: "hardlink".to_string(),
    })
}

fn canonical_volume_name(idx: usize, total: usize, format: ArchiveFormat, prefix: &str) -> String {
    match format {
        ArchiveFormat::Rar4 | ArchiveFormat::Rar5 => {
            let width = if total >= 100 { 3 } else { 2 };
            format!("{prefix}.part{:0width$}.rar", idx + 1, width = width)
        }
        ArchiveFormat::SevenZip => format!("{prefix}.7z.{:03}", idx + 1),
        ArchiveFormat::Zip => format!("{prefix}.zip.{:03}", idx + 1),
        _ => format!("{prefix}.{:03}", idx + 1),
    }
}

/// 清理指定目录下崩溃遗留的 `.se_tmp_*` 孤儿临时目录
pub fn cleanup_orphan_temp_dirs(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut cleaned = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                if name.starts_with(".se_tmp_") && fs::remove_dir_all(&path).is_ok() {
                    cleaned += 1;
                }
            }
        }
    }
    cleaned
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_temp(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn parses_rar5_volume_numbers_accurately() {
        let dir = std::env::temp_dir().join(format!("se_rar5_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        // RAR5 首卷：sig(8) + crc(4) + head_size(3) + head_type(1=Main) + head_flags(0) + archive_flags(0x01=Volume)
        let vol0 = write_temp(
            &dir,
            "completely_random_a.bin",
            &[
                0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00, 0, 0, 0, 0, 0x03, 0x01, 0x00,
                0x01,
            ],
        );
        // RAR5 第 3 卷（0-based = 2）：archive_flags = 0x03 (Volume | VolNum), vol_num = 2
        let vol2 = write_temp(
            &dir,
            "unrelated_name_c.dat",
            &[
                0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00, 0, 0, 0, 0, 0x04, 0x01, 0x00,
                0x03, 0x02,
            ],
        );

        let info0 = parse_rar5_volume_info(&vol0).unwrap();
        assert!(info0.is_volume);
        assert!(info0.is_first_volume);
        assert_eq!(info0.volume_number, Some(0));

        let info2 = parse_rar5_volume_info(&vol2).unwrap();
        assert!(info2.is_volume);
        assert!(!info2.is_first_volume);
        assert_eq!(info2.volume_number, Some(2));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hardlink_virtual_assembly_creates_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!("se_hl_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let a = write_temp(&dir, "alpha_file", b"part1");
        let b = write_temp(&dir, "beta_file", b"part2");

        let guard = prepare_virtual_volumes(&[a.clone(), b.clone()], ArchiveFormat::SevenZip, "auto")
            .expect("NTFS temp dir should support hardlink");
        assert_eq!(guard.mode_used, "hardlink");
        let temp_dir = guard.temp_dir.clone().unwrap();
        assert!(temp_dir.join("archive.7z.001").exists());
        assert!(temp_dir.join("archive.7z.002").exists());

        drop(guard);
        assert!(!temp_dir.exists());
        // 原始文件必须完好无损
        assert!(a.exists() && b.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
