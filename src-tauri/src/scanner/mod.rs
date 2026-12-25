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
    has_split_zip_header, is_standard_volume_naming, is_winzip_split_zip, natural_sort_key,
    parse_rar4_volume_info, parse_rar5_volume_info, read_zip_eocd_disk_number, VolumeGroupInfo,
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
        // 按不重复序号归组；若同目录存在多组 RAR5 分卷（含重复 volume_number），按文件名前缀聚类拆分
        let clusters = cluster_rar5_volumes(rar5_numbered);
        for mut cluster in clusters {
            if cluster.len() <= 1 {
                continue;
            }
            let unique_nums: HashSet<u64> = cluster.iter().map(|(n, _, _)| *n).collect();
            if unique_nums.len() != cluster.len() {
                continue;
            }
            cluster.sort_by_key(|(n, _, _)| *n);
            let contiguous = cluster
                .iter()
                .enumerate()
                .all(|(i, (n, _, _))| *n == i as u64);
            let ordered: Vec<PathBuf> = cluster.into_iter().map(|(_, _, p)| p).collect();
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
        let firsts: Vec<(u64, PathBuf)> = rar4_vols
            .iter()
            .filter(|(is_first, _, _)| *is_first)
            .map(|(_, sz, p)| (*sz, p.clone()))
            .collect();
        let rest_all: Vec<(u64, PathBuf)> = rar4_vols
            .iter()
            .filter(|(is_first, _, _)| !*is_first)
            .map(|(_, sz, p)| (*sz, p.clone()))
            .collect();

        if firsts.len() == 1 {
            let mut rest = rest_all;
            rest.sort_by(|a, b| natural_sort_key(&a.1).cmp(&natural_sort_key(&b.1)));
            // 若有明显更小的末卷，放到最后
            let max_sz = rar4_vols.iter().map(|(_, s, _)| *s).max().unwrap_or(0);
            rest.sort_by_key(|(sz, _)| if *sz < max_sz { 1 } else { 0 });
            let mut ordered = vec![firsts[0].1.clone()];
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
        } else if firsts.len() > 1 {
            // 同目录存在多组 RAR4 分卷：按首卷文件名主干/最长公共前缀就近归属后续卷
            let mut claimed_r4: HashSet<PathBuf> = HashSet::new();
            for (first_sz, first_path) in &firsts {
                let f_stem = file_stem_lower(first_path);
                let mut matched: Vec<(u64, PathBuf)> = rest_all
                    .iter()
                    .filter(|(_, p)| {
                        !claimed_r4.contains(p) && {
                            let s = file_stem_lower(p);
                            s == f_stem || common_prefix_len(&f_stem, &s) >= 3
                        }
                    })
                    .cloned()
                    .collect();
                if matched.is_empty() {
                    continue;
                }
                for (_, p) in &matched {
                    claimed_r4.insert(p.clone());
                }
                matched.sort_by(|a, b| natural_sort_key(&a.1).cmp(&natural_sort_key(&b.1)));
                matched.sort_by_key(|(sz, _)| if *sz < *first_sz { 1 } else { 0 });
                let mut ordered = vec![first_path.clone()];
                ordered.extend(matched.into_iter().map(|(_, p)| p));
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
                        reason: "RAR4 MHD_FIRSTVOLUME + 前缀聚类归组".to_string(),
                        fallback_strategy: "auto".to_string(),
                    },
                );
            }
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

    // 4.5) WinZip Split ZIP 专项归组（含 2 卷场景如 `story.z01 + story.zip` / `story.z01 + story.EBUP`）
    for c in &candidates {
        if suppressed.contains(&c.path) || volume_groups.contains_key(&c.path) {
            continue;
        }
        if c.magic.format != ArchiveFormat::Zip || !has_split_zip_header(&c.path) {
            continue;
        }

        let first_name = file_name_lower(&c.path);
        let first_stem = file_stem_lower(&c.path);

        // 先匹配同前缀 `.z02..zNN` 切片，其次回退到同目录等长切片（优先同前缀防串包）
        let mut middle_slices: Vec<PathBuf> = retained_slices
            .iter()
            .filter(|(p, sz)| {
                !claimed_slices.contains(p)
                    && *sz == c.size
                    && (file_stem_lower(p) == first_stem
                        || common_prefix_len(&first_name, &file_name_lower(p)) >= 3)
            })
            .map(|(p, _)| p.clone())
            .collect();
        if middle_slices.is_empty() {
            middle_slices = retained_slices
                .iter()
                .filter(|(p, sz)| !claimed_slices.contains(p) && *sz == c.size)
                .map(|(p, _)| p.clone())
                .collect();
        }
        middle_slices.sort_by(|a, b| natural_sort_key(a).cmp(&natural_sort_key(b)));

        let expected_last_disk = (1 + middle_slices.len()) as u16;
        // 寻找末卷：优先 EOCD `disk_number == expected_last_disk` 且同前缀/最匹配的文件（兼容 2 卷场景）
        let tail = retained_slices
            .iter()
            .filter(|(p, sz)| {
                !claimed_slices.contains(p)
                    && !middle_slices.contains(p)
                    && *sz >= 22
                    && *sz <= c.size
            })
            .filter_map(|(p, _)| {
                let disk = read_zip_eocd_disk_number(p)?;
                if disk == expected_last_disk {
                    let score = if file_stem_lower(p) == first_stem {
                        1000
                    } else {
                        common_prefix_len(&first_name, &file_name_lower(p))
                    };
                    Some((score, p.clone()))
                } else {
                    None
                }
            })
            .max_by_key(|(score, _)| *score)
            .map(|(_, p)| p);

        if !middle_slices.is_empty() || tail.is_some() {
            for p in &middle_slices {
                claimed_slices.insert(p.clone());
            }
            let mut ordered = vec![c.path.clone()];
            ordered.extend(middle_slices);
            if let Some(t) = tail {
                claimed_slices.insert(t.clone());
                ordered.push(t);
            }
            let standard = is_standard_volume_naming(&ordered, ArchiveFormat::Zip);
            let verified_split_zip = ordered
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
                        "WinZip 分卷 ZIP 归组（建议确认排序）".to_string()
                    },
                    fallback_strategy: "auto".to_string(),
                },
            );
        }
    }

    // 5) 乱名 7z / ZIP 首卷 + 同目录等长无魔数切片归组（含 1 个更小末卷；优先同前缀防同体积多包串组）
    for c in &candidates {
        if suppressed.contains(&c.path) || volume_groups.contains_key(&c.path) {
            continue;
        }
        if !matches!(c.magic.format, ArchiveFormat::SevenZip | ArchiveFormat::Zip) {
            continue;
        }
        let first_name = file_name_lower(&c.path);
        let all_equal_slices: Vec<PathBuf> = retained_slices
            .iter()
            .filter(|(p, sz)| !claimed_slices.contains(p) && *sz == c.size)
            .map(|(p, _)| p.clone())
            .collect();

        // 若存在与首卷前缀相似的等长切片，仅取该前缀集合，防止同目录两个等长切分包互相吞并
        let prefixed_equal: Vec<PathBuf> = all_equal_slices
            .iter()
            .filter(|p| common_prefix_len(&first_name, &file_name_lower(p)) >= 3)
            .cloned()
            .collect();

        let mut equal_slices = if !prefixed_equal.is_empty() {
            prefixed_equal
        } else {
            all_equal_slices
        };

        if !equal_slices.is_empty() {
            equal_slices.sort_by(|a, b| natural_sort_key(a).cmp(&natural_sort_key(b)));
            for p in &equal_slices {
                claimed_slices.insert(p.clone());
            }

            // 寻找唯一或前缀相似的末卷（0 < size < c.size）
            let smaller_candidates: Vec<(PathBuf, usize)> = retained_slices
                .iter()
                .filter(|(p, sz)| !claimed_slices.contains(p) && *sz > 0 && *sz < c.size)
                .map(|(p, _)| (p.clone(), common_prefix_len(&first_name, &file_name_lower(p))))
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

fn file_name_lower(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn file_stem_lower(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// 当同目录存在多个 RAR5 分卷集（出现重复 volume_number）时，按去末尾数字后的前缀聚类拆分
fn cluster_rar5_volumes(
    items: Vec<(u64, u64, PathBuf)>,
) -> Vec<Vec<(u64, u64, PathBuf)>> {
    let unique_nums: HashSet<u64> = items.iter().map(|(n, _, _)| *n).collect();
    if unique_nums.len() == items.len() {
        return vec![items];
    }

    let mut groups: BTreeMap<String, Vec<(u64, u64, PathBuf)>> = BTreeMap::new();
    for item in items {
        let stem = file_stem_lower(&item.2);
        let key = stem
            .trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '_' | '-' | '.' | ' '))
            .to_string();
        groups.entry(key).or_default().push(item);
    }
    groups.into_values().collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_two_volume_winzip_split_zip() {
        let dir = std::env::temp_dir().join(format!("se_2vol_szip_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let z01 = dir.join("album.z01");
        let mut z01_bytes = vec![0x50, 0x4B, 0x07, 0x08];
        z01_bytes.resize(1024, 0x11);
        fs::write(&z01, &z01_bytes).unwrap();

        let tail = dir.join("album.zip");
        let mut tail_bytes = vec![0u8; 64];
        // EOCD with disk_number = 1 (2 volumes total)
        tail_bytes.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06, 0x01, 0x00, 0x01, 0x00]);
        tail_bytes.extend_from_slice(&[0u8; 14]);
        fs::write(&tail, &tail_bytes).unwrap();

        let scanned = scan_input_paths(&[dir.clone()]);
        assert_eq!(scanned.len(), 1);
        let vg = scanned[0].volume_group.as_ref().expect("2-vol split zip must be grouped");
        assert_eq!(vg.ordered_paths.len(), 2);
        assert_eq!(vg.confidence, "high");
        assert!(!vg.needs_virtual_assembly);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clusters_two_rar5_volume_sets_in_same_directory() {
        let dir = std::env::temp_dir().join(format!("se_2rar5_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let vol0 = [
            0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00, 0, 0, 0, 0, 0x03, 0x01, 0x00, 0x01,
        ];
        let vol1 = [
            0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00, 0, 0, 0, 0, 0x04, 0x01, 0x00, 0x03,
            0x01,
        ];

        fs::write(dir.join("alpha_1.bin"), &vol0).unwrap();
        fs::write(dir.join("alpha_2.bin"), &vol1).unwrap();
        fs::write(dir.join("beta_1.bin"), &vol0).unwrap();
        fs::write(dir.join("beta_2.bin"), &vol1).unwrap();

        let scanned = scan_input_paths(&[dir.clone()]);
        assert_eq!(scanned.len(), 2);
        for arc in &scanned {
            let vg = arc.volume_group.as_ref().expect("each RAR5 set should be grouped");
            assert_eq!(vg.ordered_paths.len(), 2);
            assert_eq!(vg.confidence, "high");
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
