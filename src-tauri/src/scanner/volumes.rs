use crate::pipeline::flatten::sanitize_windows_component;
use crate::scanner::magic::ArchiveFormat;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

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

/// 检测文件头是否为 WinZip 分卷首卷标志（`PK\x07\x08`）
pub fn has_split_zip_header(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut b = [0u8; 4];
    f.read_exact(&mut b).is_ok() && b == [0x50, 0x4B, 0x07, 0x08]
}

/// 读取分卷 ZIP 末卷 EOCD 中的 `disk_number`（0-based；如 7 卷 `.z01..z06 + .zip` 时末卷 `disk_number == 6`）
pub fn read_zip_eocd_disk_number(path: &Path) -> Option<u16> {
    use std::io::{Seek, SeekFrom};
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len < 22 {
        return None;
    }
    let read_len = len.min(65_557) as usize;
    f.seek(SeekFrom::Start(len - read_len as u64)).ok()?;
    let mut buf = vec![0u8; read_len];
    f.read_exact(&mut buf).ok()?;
    for i in (0..=buf.len() - 22).rev() {
        if buf[i..i + 4] == [0x50, 0x4B, 0x05, 0x06] {
            let cmt = u16::from_le_bytes([buf[i + 20], buf[i + 21]]) as usize;
            if i + 22 + cmt == buf.len() {
                return Some(u16::from_le_bytes([buf[i + 4], buf[i + 5]]));
            }
        }
    }
    None
}

/// 判断一组 ZIP 分卷是 WinZip Split ZIP（`.z01..zNN + .zip`，入口为末卷 `.zip`）还是 7z 原始二进制切片（`.zip.001..`）
pub fn is_winzip_split_zip(paths: &[PathBuf]) -> bool {
    if paths.len() < 2 {
        return false;
    }
    if has_split_zip_header(&paths[0]) {
        return true;
    }
    if let Some(disk_num) = read_zip_eocd_disk_number(paths.last().unwrap()) {
        return disk_num >= 1 && (disk_num as usize + 1) == paths.len();
    }
    false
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
            static PART_RE: OnceLock<Regex> = OnceLock::new();
            let part_re = PART_RE.get_or_init(|| Regex::new(r"^(.+?)\.part(\d+)\.rar$").unwrap());
            let parsed_parts: Vec<Option<(String, usize)>> = names
                .iter()
                .map(|n| {
                    let caps = part_re.captures(n)?;
                    let stem = caps.get(1)?.as_str().to_string();
                    let idx = caps.get(2)?.as_str().parse::<usize>().ok()?;
                    Some((stem, idx))
                })
                .collect();
            let all_part_rar = if parsed_parts.iter().all(|p| p.is_some()) {
                let first_stem = &parsed_parts[0].as_ref().unwrap().0;
                parsed_parts.iter().enumerate().all(|(i, p)| {
                    let (stem, idx) = p.as_ref().unwrap();
                    stem == first_stem && *idx == i + 1
                })
            } else {
                false
            };

            let old_style = if let Some(stem0) = names[0].strip_suffix(".rar") {
                names[1..].iter().enumerate().all(|(idx, n)| {
                    let expected = format!("{stem0}.r{:02}", idx);
                    n == &expected
                })
            } else {
                false
            };
            all_part_rar || old_style
        }
        ArchiveFormat::Zip => {
            if is_winzip_split_zip(paths) {
                // WinZip Split ZIP 标准命名：同前缀 `.z01..z{N-1}` 且末卷必须为 `.zip`
                let last = &names[names.len() - 1];
                let Some(stem) = last.strip_suffix(".zip") else {
                    return false;
                };
                return names[..names.len() - 1].iter().enumerate().all(|(idx, n)| {
                    let expected = format!("{stem}.z{:02}", idx + 1);
                    n == &expected
                });
            }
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
        ArchiveFormat::SevenZip => {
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
    /// 仅当 `rename_in_place` 生效时记录重命名后的新路径列表（与原顺序一一对应），便于同步更新任务与回收站列表
    pub renamed_paths: Option<Vec<PathBuf>>,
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
    let split_zip = format == ArchiveFormat::Zip && is_winzip_split_zip(ordered_paths);
    let entry_idx = if split_zip {
        ordered_paths.len() - 1
    } else {
        0
    };

    if ordered_paths.len() == 1 || is_standard_volume_naming(ordered_paths, format) {
        return Ok(VirtualVolumeGuard {
            temp_dir: None,
            entry_archive_path: ordered_paths[entry_idx].clone(),
            mode_used: "native".to_string(),
            renamed_paths: None,
        });
    }

    let first_parent = ordered_paths[0]
        .parent()
        .unwrap_or_else(|| Path::new("."));

    // 若用户已明确选择「原地规范化重命名」降级：用首卷主干命名防撞名，预检冲突并在中途失败时完整回滚
    if fallback_strategy == "rename_in_place" {
        let base_prefix = ordered_paths[0]
            .file_stem()
            .and_then(|s| s.to_str())
            .map(sanitize_windows_component)
            .filter(|s| !s.is_empty() && s != "unnamed")
            .unwrap_or_else(|| "volume".to_string());

        let targets: Vec<PathBuf> = (0..ordered_paths.len())
            .map(|idx| {
                let canonical_name =
                    canonical_volume_name(idx, ordered_paths.len(), format, split_zip, &base_prefix);
                first_parent.join(canonical_name)
            })
            .collect();

        // 预检目标冲突（目标若存在且不属于本组待原地重命名的源集合，则拒绝执行）
        let src_set: std::collections::HashSet<&PathBuf> = ordered_paths.iter().collect();
        for (src, dst) in ordered_paths.iter().zip(targets.iter()) {
            if src != dst && dst.exists() && !src_set.contains(dst) {
                return Err(VolumeAssemblyError::Io(format!(
                    "原地重命名冲突，目标已存在: {}",
                    dst.display()
                )));
            }
        }

        // 两阶段重命名避免循环改名覆盖（A->B 且 B->C），任意一步失败自动回滚全部已改动文件
        let tx_tag = &uuid::Uuid::new_v4().to_string()[..6];
        let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
        for (idx, src) in ordered_paths.iter().enumerate() {
            if src == &targets[idx] {
                continue;
            }
            let tmp = first_parent.join(format!(".se_ren_{tx_tag}_{idx}"));
            if let Err(e) = fs::rename(src, &tmp) {
                for (orig, s_tmp) in staged.into_iter().rev() {
                    let _ = fs::rename(s_tmp, orig);
                }
                return Err(VolumeAssemblyError::Io(format!("原地重命名暂存失败: {e}")));
            }
            staged.push((src.clone(), tmp));
        }

        let mut committed: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut stage_iter = staged.into_iter();
        for (idx, src) in ordered_paths.iter().enumerate() {
            let dst = &targets[idx];
            if src == dst {
                continue;
            }
            let (orig, s_tmp) = stage_iter.next().unwrap();
            if let Err(e) = fs::rename(&s_tmp, dst) {
                let _ = fs::rename(&s_tmp, &orig);
                for (c_orig, c_dst) in committed.into_iter().rev() {
                    let _ = fs::rename(c_dst, c_orig);
                }
                for (rem_orig, rem_tmp) in stage_iter {
                    let _ = fs::rename(rem_tmp, rem_orig);
                }
                return Err(VolumeAssemblyError::Io(format!("原地重命名失败（已回滚）: {e}")));
            }
            committed.push((orig, dst.clone()));
        }

        let entry_path = targets[entry_idx].clone();
        return Ok(VirtualVolumeGuard {
            temp_dir: None,
            entry_archive_path: entry_path,
            mode_used: "rename_in_place".to_string(),
            renamed_paths: Some(targets),
        });
    }

    let short_id = &uuid::Uuid::new_v4().to_string()[..8];

    // 若用户已选择「临时复制重组」降级
    if fallback_strategy == "copy_temp" {
        let copy_base = std::env::temp_dir().join(format!(".se_tmp_vol_{short_id}"));
        fs::create_dir_all(&copy_base)
            .map_err(|e| VolumeAssemblyError::Io(format!("创建临时复制目录失败: {e}")))?;
        let mut entry_path = None;
        for (idx, src) in ordered_paths.iter().enumerate() {
            let name =
                canonical_volume_name(idx, ordered_paths.len(), format, split_zip, "archive");
            let dst = copy_base.join(name);
            if let Err(e) = fs::copy(src, &dst) {
                let _ = fs::remove_dir_all(&copy_base);
                return Err(VolumeAssemblyError::Io(format!("复制分卷到临时目录失败: {e}")));
            }
            if idx == entry_idx {
                entry_path = Some(dst);
            }
        }
        return Ok(VirtualVolumeGuard {
            temp_dir: Some(copy_base),
            entry_archive_path: entry_path.unwrap(),
            mode_used: "copy_temp".to_string(),
            renamed_paths: None,
        });
    }

    // 默认首选：源包同卷零拷贝硬链接虚拟重组
    let temp_dir = first_parent.join(format!(".se_tmp_vol_{short_id}"));
    if let Err(e) = fs::create_dir_all(&temp_dir) {
        return Err(VolumeAssemblyError::HardLinkUnsupported(format!(
            "无法在源目录创建硬链接临时目录（可能为只读或网络共享）: {e}"
        )));
    }

    let mut entry_path = None;
    for (idx, src) in ordered_paths.iter().enumerate() {
        let name = canonical_volume_name(idx, ordered_paths.len(), format, split_zip, "archive");
        let dst = temp_dir.join(name);
        if let Err(e) = fs::hard_link(src, &dst) {
            let _ = fs::remove_dir_all(&temp_dir);
            return Err(VolumeAssemblyError::HardLinkUnsupported(format!(
                "当前盘符不支持 NTFS 硬链接（exFAT / FAT32 / SMB / 网盘挂载盘常见）: {e}"
            )));
        }
        if idx == entry_idx {
            entry_path = Some(dst);
        }
    }

    Ok(VirtualVolumeGuard {
        temp_dir: Some(temp_dir),
        entry_archive_path: entry_path.unwrap(),
        mode_used: "hardlink".to_string(),
        renamed_paths: None,
    })
}

fn canonical_volume_name(
    idx: usize,
    total: usize,
    format: ArchiveFormat,
    split_zip: bool,
    prefix: &str,
) -> String {
    match format {
        ArchiveFormat::Rar4 | ArchiveFormat::Rar5 => {
            let width = if total >= 100 { 3 } else { 2 };
            format!("{prefix}.part{:0width$}.rar", idx + 1, width = width)
        }
        ArchiveFormat::SevenZip => format!("{prefix}.7z.{:03}", idx + 1),
        ArchiveFormat::Zip => {
            if split_zip {
                // WinZip 分卷：前 N-1 卷命名为 .z01..zNN，末卷命名为 .zip
                if idx + 1 == total {
                    format!("{prefix}.zip")
                } else {
                    format!("{prefix}.z{:02}", idx + 1)
                }
            } else {
                format!("{prefix}.zip.{:03}", idx + 1)
            }
        }
        _ => format!("{prefix}.{:03}", idx + 1),
    }
}

/// 清理指定目录下崩溃遗留的 `.se_tmp_*` 孤儿临时目录（仅清理超过 `min_age` 的目录，避免误伤并发运行中的任务）
pub fn cleanup_orphan_temp_dirs(dir: &Path, min_age: Duration) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut cleaned = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                if name.starts_with(".se_tmp_") {
                    let is_old_enough = if min_age.is_zero() {
                        true
                    } else {
                        entry
                            .metadata()
                            .and_then(|m| m.modified())
                            .ok()
                            .and_then(|mtime| now.duration_since(mtime).ok())
                            .map(|age| age >= min_age)
                            .unwrap_or(false)
                    };
                    if is_old_enough && fs::remove_dir_all(&path).is_ok() {
                        cleaned += 1;
                    }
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

    #[test]
    fn hardlink_winzip_split_zip_renames_tail_to_zip_and_sets_entry_to_zip() {
        let dir = std::env::temp_dir().join(format!("se_szip_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let z01 = write_temp(&dir, "story.z01", &[0x50, 0x4B, 0x07, 0x08, 0, 0, 0, 0]);
        let z02 = write_temp(&dir, "story.z02", &[1, 2, 3, 4, 5, 6, 7, 8]);
        let mut ebup_bytes = vec![0u8; 32];
        // Valid EOCD with disk_number = 2 (3 volumes total: z01, z02, .zip)
        ebup_bytes.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06, 0x02, 0x00, 0x02, 0x00]);
        ebup_bytes.extend_from_slice(&[0u8; 14]);
        let ebup = write_temp(&dir, "story.EBUP", &ebup_bytes);

        assert!(!is_standard_volume_naming(
            &[z01.clone(), z02.clone(), ebup.clone()],
            ArchiveFormat::Zip
        ));

        let guard = prepare_virtual_volumes(
            &[z01.clone(), z02.clone(), ebup.clone()],
            ArchiveFormat::Zip,
            "auto",
        )
        .unwrap();
        assert_eq!(guard.mode_used, "hardlink");
        let td = guard.temp_dir.clone().unwrap();
        assert!(td.join("archive.z01").exists());
        assert!(td.join("archive.z02").exists());
        assert!(td.join("archive.zip").exists());
        assert_eq!(guard.entry_archive_path, td.join("archive.zip"));

        drop(guard);
        assert!(!td.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validates_rar_standard_naming_prefix_and_sequence() {
        assert!(is_standard_volume_naming(
            &[PathBuf::from("game.part1.rar"), PathBuf::from("game.part2.rar")],
            ArchiveFormat::Rar5
        ));
        // 不同前缀或缺卷号不应判为标准命名
        assert!(!is_standard_volume_naming(
            &[PathBuf::from("a.part1.rar"), PathBuf::from("b.part2.rar")],
            ArchiveFormat::Rar5
        ));
        assert!(!is_standard_volume_naming(
            &[PathBuf::from("a.part1.rar"), PathBuf::from("a.part3.rar")],
            ArchiveFormat::Rar5
        ));
        assert!(is_standard_volume_naming(
            &[PathBuf::from("old.rar"), PathBuf::from("old.r00"), PathBuf::from("old.r01")],
            ArchiveFormat::Rar4
        ));
        assert!(!is_standard_volume_naming(
            &[PathBuf::from("old.rar"), PathBuf::from("other.r00")],
            ArchiveFormat::Rar4
        ));
    }

    #[test]
    fn rename_in_place_rejects_conflict_without_modifying_files() {
        let dir = std::env::temp_dir().join(format!("se_ren_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let a = write_temp(&dir, "myvol_a.bin", b"part1");
        let b = write_temp(&dir, "myvol_b.bin", b"part2");
        // 制造冲突目标
        let blocker = write_temp(&dir, "myvol_a.7z.002", b"existing");

        let res = prepare_virtual_volumes(&[a.clone(), b.clone()], ArchiveFormat::SevenZip, "rename_in_place");
        assert!(res.is_err());
        assert!(a.exists() && b.exists() && blocker.exists());

        let _ = fs::remove_file(&blocker);
        let guard = prepare_virtual_volumes(&[a.clone(), b.clone()], ArchiveFormat::SevenZip, "rename_in_place")
            .expect("rename_in_place should succeed after clearing conflict");
        let renamed = guard.renamed_paths.as_ref().unwrap();
        assert_eq!(renamed.len(), 2);
        assert!(renamed[0].exists() && renamed[1].exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
