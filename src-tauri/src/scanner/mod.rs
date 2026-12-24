pub mod magic;
pub mod volumes;

use magic::{detect_magic, is_candidate_volume_slice, ArchiveFormat, EmbeddedPayload, MagicMatch};
use regex::Regex;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use volumes::{
    is_standard_volume_naming, is_winzip_split_zip, natural_sort_key, parse_rar4_volume_info,
    parse_rar5_volume_info, read_zip_eocd_disk_number, VolumeGroupInfo,
};
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannedArchive {
    pub path: PathBuf,
    pub file_name: String,
    pub parent_dir: String,
    /// 用户拖入时的顶层根目录（文件直拖为其父目录，目录拖入为该目录），拍平剥离单包壳目录时绝不越过此边界
    pub source_root: PathBuf,
    pub file_size: u64,
    pub format: ArchiveFormat,
    pub badge: Option<String>,
    /// 若为视频种 / 图种伪装，记录真实压缩包在原文件中的精确字节区间 `[start, end)`
    pub embedded_payload: Option<EmbeddedPayload>,
    /// 同目录下已归并的后续分卷（不含首卷本身）
    pub companion_volumes: Vec<PathBuf>,
    /// 完整分卷组元数据（含顺序、置信度、是否需硬链接虚拟重组）
    pub volume_group: Option<VolumeGroupInfo>,
    /// 同目录下未归属但等长的疑似分卷切片数量
    pub suspected_slice_count: usize,
}

#[derive(Debug)]
struct DirEntryCandidate {
    path: PathBuf,
    size: u64,
    magic: MagicMatch,
}

/// 目录级递归扫描输入文件/文件夹：
/// - 识别魔数与无后缀/假后缀（跳过黑名单 ZIP 容器）
/// - 解析 RAR5 精确 volume_number、RAR4 MHD_FIRSTVOLUME 与 7z/ZIP 等长切片
/// - 归并分卷组并标记低置信度乱名分卷（供零拷贝硬链接虚拟重组与手动排序兜底）
pub fn scan_input_paths(inputs: &[PathBuf]) -> Vec<ScannedArchive> {
    let mut by_dir: BTreeMap<PathBuf, Vec<(PathBuf, bool, PathBuf)>> = BTreeMap::new();
    let mut seen_files: HashSet<PathBuf> = HashSet::new();

    for input in inputs {
        if !input.exists() {
            continue;
        }
        if input.is_file() {
            let parent = input
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            if seen_files.insert(input.clone()) {
                by_dir
                    .entry(parent.clone())
                    .or_default()
                    .push((input.clone(), true, parent));
            }
        } else if input.is_dir() {
            for entry in WalkDir::new(input).follow_links(false).into_iter().flatten() {
                if !entry.file_type().is_file() {
                    continue;
                }
                let path = entry.into_path();
                // 仅跳过扫描根目录“内部”的隐藏临时子目录，切勿误伤根目录本身位于 .se_tmp_w_* 下的套娃层！
                let rel = path.strip_prefix(input).unwrap_or(&path);
                if rel
                    .components()
                    .any(|c| c.as_os_str().to_string_lossy().starts_with(".se_tmp"))
                {
                    continue;
                }
                let parent = path
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .to_path_buf();
                if seen_files.insert(path.clone()) {
                    by_dir
                        .entry(parent)
                        .or_default()
                        .push((path, false, input.clone()));
                }
            }
        }
    }

    let mut results = Vec::new();
    for (dir, files) in by_dir {
        let mut dir_results = scan_single_directory(&dir, files);
        results.append(&mut dir_results);
    }

    results.sort_by(|a, b| a.path.cmp(&b.path));
    results
}

fn scan_single_directory(dir: &Path, files: Vec<(PathBuf, bool, PathBuf)>) -> Vec<ScannedArchive> {
    let mut candidates = Vec::new();
    let mut retained_slices: Vec<(PathBuf, u64)> = Vec::new();
    let mut source_roots: BTreeMap<PathBuf, PathBuf> = BTreeMap::new();

    for (path, is_direct, src_root) in files {
        let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if size == 0 {
            continue;
        }
        source_roots.insert(path.clone(), src_root);
        match detect_magic(&path, is_direct) {
            Ok(Some(m)) => candidates.push(DirEntryCandidate {
                path,
                size,
                magic: m,
            }),
            Ok(None) => {
                if is_candidate_volume_slice(&path) {
                    retained_slices.push((path, size));
                }
            }
            Err(_) => {}
        }
    }

    if candidates.is_empty() {
        return Vec::new();
    }

    let mut suppressed: HashSet<PathBuf> = HashSet::new();
    let mut volume_groups: BTreeMap<PathBuf, VolumeGroupInfo> = BTreeMap::new();
    let mut claimed_slices: HashSet<PathBuf> = HashSet::new();

    // 1) 标准命名 RAR .partN.rar 归组
    let mut rar_part_groups: BTreeMap<String, Vec<(u32, PathBuf)>> = BTreeMap::new();
    for c in &candidates {
        if c.magic.format.is_rar() {
            if let Some((prefix, idx)) = parse_rar_part_name(&c.path) {
                rar_part_groups
                    .entry(prefix)
                    .or_default()
                    .push((idx, c.path.clone()));
            }
        }
    }
    for (_prefix, mut group) in rar_part_groups {
        if group.len() > 1 {
            group.sort_by_key(|(idx, _)| *idx);
            let ordered: Vec<PathBuf> = group.into_iter().map(|(_, p)| p).collect();
            let primary = ordered[0].clone();
            for p in ordered.iter().skip(1) {
                suppressed.insert(p.clone());
            }
            volume_groups.insert(
                primary,
                VolumeGroupInfo {
                    ordered_paths: ordered
                        .iter()
                        .map(|p| p.to_string_lossy().to_string())
                        .collect(),
                    confidence: "high".to_string(),
                    needs_virtual_assembly: false,
                    reason: "标准 RAR .partN 分卷".to_string(),
                    fallback_strategy: "auto".to_string(),
                },
            );
        }
    }

    // 2) RAR5 乱名分卷解析（直接读 Main Archive Header 的精确 0-based volume_number）
    let mut rar5_numbered: Vec<(u64, u64, PathBuf)> = Vec::new();
    let mut rar5_encrypted_hdr: Vec<(u64, PathBuf)> = Vec::new();
    for c in &candidates {
        if suppressed.contains(&c.path) || volume_groups.contains_key(&c.path) {
            continue;
        }
        if c.magic.format == ArchiveFormat::Rar5 {
            if let Some(info) = parse_rar5_volume_info(&c.path) {
                if info.header_encrypted {
                    rar5_encrypted_hdr.push((c.size, c.path.clone()));
                } else if info.is_volume {
                    if let Some(vnum) = info.volume_number {
                        rar5_numbered.push((vnum, c.size, c.path.clone()));
                    }
                }
            }
        }
    }
    if rar5_numbered.len() > 1 {
        // 检查是否全为不重复序号的同一组 RAR5 分卷
        let unique_nums: HashSet<u64> = rar5_numbered.iter().map(|(n, _, _)| *n).collect();
        if unique_nums.len() == rar5_numbered.len() {
            rar5_numbered.sort_by_key(|(n, _, _)| *n);
            let contiguous = rar5_numbered
                .iter()
                .enumerate()
                .all(|(i, (n, _, _))| *n == i as u64);
            let ordered: Vec<PathBuf> = rar5_numbered.into_iter().map(|(_, _, p)| p).collect();
            let primary = ordered[0].clone();
            let standard = is_standard_volume_naming(&ordered, ArchiveFormat::Rar5);
            for p in ordered.iter().skip(1) {
                suppressed.insert(p.clone());
            }
            volume_groups.insert(
                primary,
                VolumeGroupInfo {
                    ordered_paths: ordered
                        .iter()
                        .map(|p| p.to_string_lossy().to_string())
                        .collect(),
                    confidence: if contiguous {
                        "high".to_string()
                    } else {
                        "low".to_string()
                    },
                    needs_virtual_assembly: !standard,
                    reason: if contiguous {
                        "RAR5 Header 精确序号归组".to_string()
                    } else {
                        "RAR5 Header 序号不连续（请核对缺卷或顺序）".to_string()
                    },
                    fallback_strategy: "auto".to_string(),
                },
            );
        }
    }
    // RAR5 -hp 加密头无法读取 volume_number，回退至同目录等长特征归组
    if rar5_encrypted_hdr.len() > 1 {
        let mut by_size: BTreeMap<u64, Vec<PathBuf>> = BTreeMap::new();
        for (sz, p) in &rar5_encrypted_hdr {
            by_size.entry(*sz).or_default().push(p.clone());
        }
        if let Some((&major_sz, group_paths)) = by_size.iter().max_by_key(|(_, v)| v.len()) {
            if group_paths.len() >= 2 {
                let mut ordered = group_paths.clone();
                // 查找可能的末卷（小于等于等长大小的剩余加密头 RAR5）
                for (sz, p) in &rar5_encrypted_hdr {
                    if *sz < major_sz && !ordered.contains(p) {
                        ordered.push(p.clone());
                    }
                }
                ordered.sort_by(|a, b| natural_sort_key(a).cmp(&natural_sort_key(b)));
                let primary = ordered[0].clone();
                let standard = is_standard_volume_naming(&ordered, ArchiveFormat::Rar5);
                for p in ordered.iter().skip(1) {
                    suppressed.insert(p.clone());
                }
                volume_groups.insert(
                    primary,
                    VolumeGroupInfo {
                        ordered_paths: ordered
                            .iter()
                            .map(|p| p.to_string_lossy().to_string())
                            .collect(),
                        confidence: "low".to_string(),
                        needs_virtual_assembly: !standard,
                        reason: "RAR5 加密头等长归组（建议点击确认排序）".to_string(),
                        fallback_strategy: "auto".to_string(),
                    },
                );
            }
        }
    }

    // 3) RAR4 乱名分卷解析（读取 MHD_VOLUME / MHD_FIRSTVOLUME）
    let mut rar4_vols: Vec<(bool, u64, PathBuf)> = Vec::new();
    for c in &candidates {
        if suppressed.contains(&c.path) || volume_groups.contains_key(&c.path) {
            continue;
        }
        if c.magic.format == ArchiveFormat::Rar4 {
            if let Some(info) = parse_rar4_volume_info(&c.path) {
                if info.is_volume {
                    rar4_vols.push((info.is_first_volume, c.size, c.path.clone()));
                }
            }
        }
    }
    if rar4_vols.len() > 1 {
        let mut firsts: Vec<PathBuf> = rar4_vols
            .iter()
            .filter(|(is_first, _, _)| *is_first)
            .map(|(_, _, p)| p.clone())
            .collect();
        let mut rest: Vec<(u64, PathBuf)> = rar4_vols
            .iter()
            .filter(|(is_first, _, _)| !*is_first)
            .map(|(_, sz, p)| (*sz, p.clone()))
            .collect();
        if firsts.len() == 1 {
            rest.sort_by(|a, b| natural_sort_key(&a.1).cmp(&natural_sort_key(&b.1)));
            // 若有明显更小的末卷，放到最后
            let max_sz = rar4_vols.iter().map(|(_, s, _)| *s).max().unwrap_or(0);
            rest.sort_by_key(|(sz, _)| if *sz < max_sz { 1 } else { 0 });
            let mut ordered = Vec::new();
            ordered.push(firsts.remove(0));
            ordered.extend(rest.into_iter().map(|(_, p)| p));
            let primary = ordered[0].clone();
            let standard = is_standard_volume_naming(&ordered, ArchiveFormat::Rar4);
            for p in ordered.iter().skip(1) {
                suppressed.insert(p.clone());
            }
            volume_groups.insert(
                primary,
                VolumeGroupInfo {
                    ordered_paths: ordered
                        .iter()
                        .map(|p| p.to_string_lossy().to_string())
                        .collect(),
                    confidence: if standard {
                        "high".to_string()
                    } else {
                        "low".to_string()
                    },
                    needs_virtual_assembly: !standard,
                    reason: "RAR4 MHD_FIRSTVOLUME + 等长特征归组".to_string(),
                    fallback_strategy: "auto".to_string(),
                },
            );
        }
    }

    // 4) 标准 .001 首卷关联同目录 .002 / .003 等无魔数切片
    for c in &candidates {
        if suppressed.contains(&c.path) || volume_groups.contains_key(&c.path) {
            continue;
        }
        if let Some(stem_001) = strip_001_suffix(&c.path) {
            let mut matched_slices: Vec<(u32, PathBuf)> = Vec::new();
            for (slice_path, _sz) in &retained_slices {
                if claimed_slices.contains(slice_path) {
                    continue;
                }
                if let Some((s_stem, idx)) = parse_numeric_slice(slice_path) {
                    if idx >= 2 && s_stem.eq_ignore_ascii_case(&stem_001) {
                        matched_slices.push((idx, slice_path.clone()));
                        claimed_slices.insert(slice_path.clone());
                    }
                }
            }
            if !matched_slices.is_empty() {
                matched_slices.sort_by_key(|(idx, _)| *idx);
                let mut ordered = vec![c.path.clone()];
                ordered.extend(matched_slices.into_iter().map(|(_, p)| p));
                volume_groups.insert(
                    c.path.clone(),
                    VolumeGroupInfo {
                        ordered_paths: ordered
                            .iter()
                            .map(|p| p.to_string_lossy().to_string())
                            .collect(),
                        confidence: "high".to_string(),
                        needs_virtual_assembly: false,
                        reason: "标准 .001/.002 顺序分卷".to_string(),
                        fallback_strategy: "auto".to_string(),
                    },
                );
            }
        }
    }

    // 5) 乱名 7z / ZIP 首卷 + 同目录等长无魔数切片归组（含 1 个更小末卷）
    for c in &candidates {
        if suppressed.contains(&c.path) || volume_groups.contains_key(&c.path) {
            continue;
        }
        if !matches!(c.magic.format, ArchiveFormat::SevenZip | ArchiveFormat::Zip) {
            continue;
        }
        // 只对具备一定体积（>= 64KB）或已有等长无魔数切片的文件进行乱名分卷归组
        let mut equal_slices: Vec<PathBuf> = retained_slices
            .iter()
            .filter(|(p, sz)| !claimed_slices.contains(p) && *sz == c.size)
            .map(|(p, _)| p.clone())
            .collect();

        if !equal_slices.is_empty() {
            equal_slices.sort_by(|a, b| natural_sort_key(a).cmp(&natural_sort_key(b)));
            for p in &equal_slices {
                claimed_slices.insert(p.clone());
            }

            // 寻找唯一或前缀相似的末卷（0 < size < c.size）
            let first_name = c
                .path
                .file_name()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            let smaller_candidates: Vec<(PathBuf, usize)> = retained_slices
                .iter()
                .filter(|(p, sz)| !claimed_slices.contains(p) && *sz > 0 && *sz < c.size)
                .map(|(p, _)| {
                    let sname = p
                        .file_name()
                        .map(|s| s.to_string_lossy().to_ascii_lowercase())
                        .unwrap_or_default();
                    (p.clone(), common_prefix_len(&first_name, &sname))
                })
                .collect();

            let tail = if smaller_candidates.len() == 1 {
                Some(smaller_candidates[0].0.clone())
            } else {
                smaller_candidates
                    .into_iter()
                    .filter(|(_, pref)| *pref >= 3)
                    .max_by_key(|(_, pref)| *pref)
                    .map(|(p, _)| p)
            };

            let mut ordered = vec![c.path.clone()];
            ordered.extend(equal_slices);
            if let Some(t) = tail {
                claimed_slices.insert(t.clone());
                ordered.push(t);
            }

            let standard = is_standard_volume_naming(&ordered, c.magic.format);
            let verified_split_zip = c.magic.format == ArchiveFormat::Zip
                && is_winzip_split_zip(&ordered)
                && ordered
                    .last()
                    .and_then(|last| read_zip_eocd_disk_number(last))
                    .map(|disk| disk as usize + 1 == ordered.len())
                    .unwrap_or(false);

            volume_groups.insert(
                c.path.clone(),
                VolumeGroupInfo {
                    ordered_paths: ordered
                        .iter()
                        .map(|p| p.to_string_lossy().to_string())
                        .collect(),
                    confidence: if standard || verified_split_zip {
                        "high".to_string()
                    } else {
                        "low".to_string()
                    },
                    needs_virtual_assembly: !standard,
                    reason: if verified_split_zip {
                        "WinZip 分卷 ZIP（已通过末卷 EOCD 校验全部卷数）".to_string()
                    } else {
                        "同目录等长无魔数切片归组（建议确认排序）".to_string()
                    },
                    fallback_strategy: "auto".to_string(),
                },
            );
        }
    }

    let remaining_slices: Vec<(PathBuf, u64)> = retained_slices
        .into_iter()
        .filter(|(p, _)| !claimed_slices.contains(p))
        .collect();

    let parent_str = dir.to_string_lossy().to_string();
    let mut output = Vec::new();

    for c in candidates {
        if suppressed.contains(&c.path) {
            continue;
        }
        let vg = volume_groups.remove(&c.path);
        let companion_volumes: Vec<PathBuf> = vg
            .as_ref()
            .map(|g| g.ordered_paths.iter().skip(1).map(PathBuf::from).collect())
            .unwrap_or_default();

        let suspected_slice_count = remaining_slices
            .iter()
            .filter(|(_, sz)| *sz == c.size)
            .count();

        let file_name = c
            .path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();

        let source_root = source_roots
            .remove(&c.path)
            .unwrap_or_else(|| dir.to_path_buf());

        output.push(ScannedArchive {
            path: c.path.clone(),
            file_name,
            parent_dir: parent_str.clone(),
            source_root,
            file_size: c.size,
            format: c.magic.format,
            badge: c.magic.badge,
            embedded_payload: c.magic.embedded_payload,
            companion_volumes,
            volume_group: vg,
            suspected_slice_count,
        });
    }

    output
}

fn common_prefix_len(a: &str, b: &str) -> usize {
    a.chars()
        .zip(b.chars())
        .take_while(|(ca, cb)| ca == cb)
        .count()
}

fn parse_rar_part_name(path: &Path) -> Option<(String, u32)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)^(.+?)\.part(\d+)\.rar$").unwrap());
    let name = path.file_name()?.to_str()?;
    let caps = re.captures(name)?;
    let prefix = caps.get(1)?.as_str().to_ascii_lowercase();
    let idx = caps.get(2)?.as_str().parse::<u32>().ok()?;
    Some((prefix, idx))
}

fn strip_001_suffix(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    if name.len() > 4 && name.to_ascii_lowercase().ends_with(".001") {
        Some(name[..name.len() - 4].to_string())
    } else {
        None
    }
}

fn parse_numeric_slice(path: &Path) -> Option<(String, u32)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^(.+?)\.(\d{3})$").unwrap());
    let name = path.file_name()?.to_str()?;
    let caps = re.captures(name)?;
    let stem = caps.get(1)?.as_str().to_string();
    let idx = caps.get(2)?.as_str().parse::<u32>().ok()?;
    Some((stem, idx))
}
