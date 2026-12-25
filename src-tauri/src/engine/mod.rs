pub mod sevenzip;
pub mod unrar;

use crate::config::{AppConfig, FilterPreset};
use crate::engine::sevenzip::{apply_no_window_std, probe_7z_version};
use crate::engine::unrar::probe_unrar_version;
use crate::inspect::encoding::{
    codepage_for_mode, detect_zip_encoding_range, inspect_embedded_zip_entries, EncodingDetection,
};
use crate::inspect::tree::{inspect_archive_tree, ArchiveInspection};
use crate::paths::AppPaths;
use crate::pipeline::flatten::sanitize_windows_component;
use crate::scanner::magic::{ArchiveFormat, EmbeddedPayload};
use crate::scanner::volumes::{is_winzip_split_zip, VolumeGroupInfo};
use crate::scanner::ScannedArchive;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Instant;
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStatus {
    pub sevenzip_path: Option<String>,
    pub sevenzip_version: Option<String>,
    pub sevenzip_supports_mcp: bool,
    pub sevenzip_source: Option<String>,
    pub unrar_path: Option<String>,
    pub unrar_version: Option<String>,
    pub unrar_source: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    Queued,
    ProbingPassword,
    Extracting,
    PasswordRequired,
    VolumeFallbackRequired,
    Done,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppLogEntry {
    pub id: String,
    pub timestamp: String,
    pub level: String,
    pub category: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueTask {
    pub id: String,
    pub path: String,
    pub file_name: String,
    pub parent_dir: String,
    /// 拖入时的顶层根目录（拍平剥离单包壳目录时绝不越过此边界）
    pub source_root: String,
    pub file_size: u64,
    pub format: ArchiveFormat,
    pub format_label: String,
    pub badge: Option<String>,
    /// 若为视频种 / 图种伪装，记录真实压缩包在原文件中的精确字节区间
    pub embedded_payload: Option<EmbeddedPayload>,
    pub companion_volumes: Vec<String>,
    pub volume_group: Option<VolumeGroupInfo>,
    pub suspected_slice_count: usize,
    pub status: TaskStatus,
    pub progress: u8,
    pub speed_bps: u64,
    pub current_file: Option<String>,
    pub encoding_detection: EncodingDetection,
    pub inspection: ArchiveInspection,
    /// 单任务编码覆盖："inherit" | "auto" | "shift_jis" | "gbk" | "big5" | "euc_kr" | "utf8"
    pub encoding_override: String,
    /// 迷你 WizTree 勾选的类别列表
    pub selected_categories: Vec<String>,
    /// 排除规则（如 .DS_Store / *.url / __MACOSX/*）
    pub exclude_patterns: Vec<String>,
    pub active_preset_id: String,
    /// 是否拍平输出（借父目录名防重名）
    pub flatten_output: bool,
    /// 面包屑单选/多选拼名或用户微调的最终输出文件夹/基础名
    pub custom_output_name: Option<String>,
    /// 区分 `custom_output_name` 是用户手动指定还是系统面包屑自动推荐（防屏蔽单包空壳上提与无意义名修正）
    pub custom_output_name_is_manual: bool,
    /// 聪明套娃防误拆停下时发现的内层子压缩包路径（可一键加入队列手动解压）
    pub inner_archives_detected: Vec<String>,
    pub password: Option<String>,
    pub password_source: Option<String>,
    pub engine_used: Option<String>,
    pub output_dir: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskProgressEvent {
    pub id: String,
    pub status: TaskStatus,
    pub progress: u8,
    pub speed_bps: u64,
    pub current_file: Option<String>,
    pub engine_used: Option<String>,
    pub output_dir: Option<String>,
    pub password_source: Option<String>,
    pub message: Option<String>,
}

pub async fn push_log(
    app: &AppHandle,
    logs_store: &Arc<Mutex<Vec<AppLogEntry>>>,
    level: &str,
    category: &str,
    message: String,
) {
    let entry = AppLogEntry {
        id: uuid::Uuid::new_v4().to_string(),
        timestamp: current_hms(),
        level: level.to_string(),
        category: category.to_string(),
        message,
    };
    {
        let mut guard = logs_store.lock().await;
        guard.push(entry.clone());
        if guard.len() > 500 {
            let drain = guard.len() - 500;
            guard.drain(..drain);
        }
    }
    let _ = app.emit("app-log", &entry);
}

fn current_hms() -> String {
    let (_year, _month, _day, h, m, s) = crate::password::store::local_datetime_parts();
    format!("{h:02}:{m:02}:{s:02}")
}

pub fn detect_tools(paths: &AppPaths) -> ToolStatus {
    let search_dirs = paths.tool_search_dirs();

    let (sevenzip_path, sevenzip_source) = find_tool(
        "7z.exe",
        &search_dirs,
        &[
            r"HKLM\SOFTWARE\7-Zip",
            r"HKLM\SOFTWARE\WOW6432Node\7-Zip",
            r"HKCU\SOFTWARE\7-Zip",
        ],
        &[
            r"C:\Program Files\7-Zip\7z.exe",
            r"C:\Program Files (x86)\7-Zip\7z.exe",
        ],
    );

    let (sevenzip_version, sevenzip_supports_mcp) = match &sevenzip_path {
        Some(p) => probe_7z_version(p),
        None => (None, false),
    };

    let (unrar_path, unrar_source) = find_tool(
        "UnRAR.exe",
        &search_dirs,
        &[
            r"HKLM\SOFTWARE\WinRAR",
            r"HKLM\SOFTWARE\WOW6432Node\WinRAR",
            r"HKCU\SOFTWARE\WinRAR",
        ],
        &[
            r"C:\Program Files\WinRAR\UnRAR.exe",
            r"C:\Program Files (x86)\WinRAR\UnRAR.exe",
        ],
    );

    let unrar_version = unrar_path.as_deref().and_then(probe_unrar_version);

    ToolStatus {
        sevenzip_path: sevenzip_path.map(|p| p.to_string_lossy().to_string()),
        sevenzip_version,
        sevenzip_supports_mcp,
        sevenzip_source,
        unrar_path: unrar_path.map(|p| p.to_string_lossy().to_string()),
        unrar_version,
        unrar_source,
    }
}

fn find_tool(
    exe_name: &str,
    portable_dirs: &[PathBuf],
    reg_keys: &[&str],
    fallback_paths: &[&str],
) -> (Option<PathBuf>, Option<String>) {
    for dir in portable_dirs {
        let candidate = dir.join(exe_name);
        if candidate.is_file() {
            return (Some(candidate), Some("portable_tools".to_string()));
        }
    }

    for key in reg_keys {
        if let Some(dir_str) = query_registry_install_dir(key) {
            let candidate = PathBuf::from(dir_str).join(exe_name);
            if candidate.is_file() {
                return (Some(candidate), Some("system_registry".to_string()));
            }
        }
    }

    for raw in fallback_paths {
        let candidate = PathBuf::from(raw);
        if candidate.is_file() {
            return (Some(candidate), Some("system_default".to_string()));
        }
    }

    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return (Some(candidate), Some("system_path".to_string()));
            }
        }
    }

    (None, None)
}

#[cfg(target_os = "windows")]
fn query_registry_install_dir(key: &str) -> Option<String> {
    let mut cmd = std::process::Command::new("reg.exe");
    apply_no_window_std(&mut cmd);
    cmd.args(["query", key, "/v", "Path"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    if let Ok(output) = cmd.output() {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                if let Some(idx) = line.find("REG_SZ") {
                    let val = line[idx + 6..].trim();
                    if !val.is_empty() {
                        return Some(val.to_string());
                    }
                }
            }
        }
    }

    let mut cmd2 = std::process::Command::new("reg.exe");
    apply_no_window_std(&mut cmd2);
    cmd2.args(["query", key, "/v", "exe64"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    if let Ok(output) = cmd2.output() {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                if let Some(idx) = line.find("REG_SZ") {
                    let val = line[idx + 6..].trim();
                    if let Some(parent) = Path::new(val).parent() {
                        return Some(parent.to_string_lossy().to_string());
                    }
                }
            }
        }
    }

    None
}

#[cfg(not(target_os = "windows"))]
fn query_registry_install_dir(_key: &str) -> Option<String> {
    None
}

/// 计算标准分卷预读入口（WinZip Split ZIP 的中央目录位于末卷 `.zip`）
pub fn resolve_inspect_entry_path(
    primary_path: &Path,
    format: ArchiveFormat,
    volume_group: Option<&VolumeGroupInfo>,
) -> PathBuf {
    if format.is_zip() {
        if let Some(vg) = volume_group {
            if !vg.needs_virtual_assembly && vg.ordered_paths.len() > 1 {
                let pb: Vec<PathBuf> = vg.ordered_paths.iter().map(PathBuf::from).collect();
                if is_winzip_split_zip(&pb) {
                    if let Some(last) = pb.last() {
                        return last.clone();
                    }
                }
            }
        }
    }
    primary_path.to_path_buf()
}

/// 根据预读结果计算默认面包屑推荐输出名
pub fn compute_suggested_breadcrumb_name(inspection: &ArchiveInspection) -> Option<String> {
    if inspection.breadcrumb.segments.is_empty()
        || inspection.breadcrumb.suggested_indices.is_empty()
    {
        return None;
    }
    let joined: Vec<&str> = inspection
        .breadcrumb
        .suggested_indices
        .iter()
        .filter_map(|&idx| inspection.breadcrumb.segments.get(idx).map(String::as_str))
        .collect();
    if joined.is_empty() {
        None
    } else {
        Some(joined.join(" "))
    }
}

/// 快速构建队列任务（仅做毫秒级 ZIP 编码与嵌入式 ZIP 零拷贝头解析，不阻塞调用外部 7z/UnRAR 子进程；
/// 外部子进程目录树预读由后台并发池异步补全并通过 `task-updated` 推送）
pub fn build_queue_task_fast(
    scanned: ScannedArchive,
    config: &AppConfig,
    default_preset: Option<&FilterPreset>,
) -> QueueTask {
    let inspect_entry_path = resolve_inspect_entry_path(
        &scanned.path,
        scanned.format,
        scanned.volume_group.as_ref(),
    );

    let payload_tuple = scanned.embedded_payload.map(|p| (p.start, p.end));
    let encoding_detection = if scanned.format.is_zip() {
        detect_zip_encoding_range(&inspect_entry_path, config.prefer_cp932, payload_tuple)
            .unwrap_or_else(|_| EncodingDetection::default_non_zip())
    } else {
        EncodingDetection::default_non_zip()
    };

    let inspection = if let Some(ep) = scanned.embedded_payload {
        if scanned.format.is_zip() {
            inspect_embedded_zip_entries(&inspect_entry_path, ep.start, ep.end, &encoding_detection)
                .unwrap_or_default()
        } else {
            ArchiveInspection::default()
        }
    } else if scanned.format.is_zip() && encoding_detection.comment_preview.is_some() {
        // 先行填充零拷贝 ZIP EOCD 注释预览，完整目录树由后台并发补全
        ArchiveInspection {
            comment: crate::inspect::comment::build_comment_info(
                scanned.format,
                encoding_detection.comment_preview.as_deref(),
                None,
                None,
                &inspect_entry_path,
                None,
            ),
            ..Default::default()
        }
    } else {
        ArchiveInspection::default()
    };

    let suggested_name = compute_suggested_breadcrumb_name(&inspection);

    let (selected_categories, exclude_patterns, active_preset_id) = match default_preset {
        Some(p) => (p.categories.clone(), p.exclude_patterns.clone(), p.id.clone()),
        None => (
            vec![
                "video".into(),
                "image".into(),
                "audio".into(),
                "project".into(),
                "document".into(),
                "other".into(),
                "junk".into(),
            ],
            Vec::new(),
            "all".to_string(),
        ),
    };

    QueueTask {
        id: uuid::Uuid::new_v4().to_string(),
        path: scanned.path.to_string_lossy().to_string(),
        file_name: scanned.file_name,
        parent_dir: scanned.parent_dir,
        source_root: scanned.source_root.to_string_lossy().to_string(),
        file_size: scanned.file_size,
        format: scanned.format,
        format_label: scanned.format.label().to_string(),
        badge: scanned.badge,
        embedded_payload: scanned.embedded_payload,
        companion_volumes: scanned
            .companion_volumes
            .into_iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect(),
        volume_group: scanned.volume_group,
        suspected_slice_count: scanned.suspected_slice_count,
        status: TaskStatus::Pending,
        progress: 0,
        speed_bps: 0,
        current_file: None,
        encoding_detection,
        inspection,
        encoding_override: "inherit".to_string(),
        selected_categories,
        exclude_patterns,
        active_preset_id,
        flatten_output: config.default_flatten,
        custom_output_name: suggested_name,
        custom_output_name_is_manual: false,
        inner_archives_detected: Vec::new(),
        password: None,
        password_source: None,
        engine_used: None,
        output_dir: None,
        message: None,
    }
}

pub fn build_queue_task(
    scanned: ScannedArchive,
    config: &AppConfig,
    tools: &ToolStatus,
    default_preset: Option<&FilterPreset>,
) -> QueueTask {
    let mut task = build_queue_task_fast(scanned, config, default_preset);
    let needs_virtual = task
        .volume_group
        .as_ref()
        .map(|v| v.needs_virtual_assembly)
        .unwrap_or(false);
    if !task.inspection.inspected && task.embedded_payload.is_none() && !needs_virtual {
        let entry = resolve_inspect_entry_path(
            Path::new(&task.path),
            task.format,
            task.volume_group.as_ref(),
        );
        let cp = resolve_effective_codepage(&task, config);
        task.inspection = inspect_archive_tree(
            tools.sevenzip_path.as_deref().map(Path::new),
            tools.sevenzip_supports_mcp,
            tools.unrar_path.as_deref().map(Path::new),
            &entry,
            task.format,
            cp,
            task.password.as_deref(),
            task.encoding_detection.comment_preview.as_deref(),
        );
        if !task.custom_output_name_is_manual {
            task.custom_output_name = compute_suggested_breadcrumb_name(&task.inspection);
        }
    }
    task
}

pub fn resolve_effective_codepage(task: &QueueTask, config: &AppConfig) -> Option<u32> {
    if !matches!(task.format, ArchiveFormat::Zip | ArchiveFormat::Tar) {
        return None;
    }
    let effective_mode = if task.encoding_override != "inherit" {
        task.encoding_override.as_str()
    } else {
        config.encoding_mode.as_str()
    };

    if effective_mode == "auto" {
        task.encoding_detection.codepage
    } else {
        codepage_for_mode(effective_mode)
    }
}

pub fn resolve_output_dir(task: &QueueTask, config: &AppConfig) -> PathBuf {
    let archive_path = Path::new(&task.path);
    let parent = archive_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    let stem = task
        .custom_output_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(sanitize_windows_component)
        .unwrap_or_else(|| compute_clean_folder_name(&task.file_name));

    match config.output_mode.as_str() {
        "same_dir_direct" => parent,
        "custom_dir" => {
            if let Some(ref custom) = config.custom_output_dir {
                let trimmed = custom.trim();
                if !trimmed.is_empty() {
                    return PathBuf::from(trimmed).join(stem);
                }
            }
            parent.join(stem)
        }
        _ => parent.join(stem),
    }
}

fn compute_clean_folder_name(file_name: &str) -> String {
    let lower = file_name.to_ascii_lowercase();
    let mut base = file_name.to_string();

    for multi_ext in [
        ".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst", ".7z.001", ".zip.001", ".rar.001",
    ] {
        if lower.ends_with(multi_ext) && base.len() > multi_ext.len() {
            base = base[..base.len() - multi_ext.len()].to_string();
            return sanitize_windows_component(&base);
        }
    }

    if let Some(pos) = lower.rfind(".part") {
        if lower.ends_with(".rar") && pos > 0 {
            base = base[..pos].to_string();
            return sanitize_windows_component(&base);
        }
    }

    if let Some(stem) = Path::new(&base).file_stem().and_then(|s| s.to_str()) {
        if !stem.is_empty() && stem != base {
            base = stem.to_string();
        } else {
            base = format!("{base}_extracted");
        }
    }

    sanitize_windows_component(&base)
}

pub fn calc_speed(total_size: u64, percent: u8, started_at: Instant) -> u64 {
    let elapsed = started_at.elapsed().as_secs_f64();
    if elapsed < 0.05 || percent == 0 {
        return 0;
    }
    let processed = (total_size as f64) * (percent as f64 / 100.0);
    (processed / elapsed) as u64
}

pub async fn emit_progress(
    app: &AppHandle,
    tasks_store: &Arc<Mutex<Vec<QueueTask>>>,
    evt: TaskProgressEvent,
) {
    {
        let mut guard = tasks_store.lock().await;
        if let Some(item) = guard.iter_mut().find(|t| t.id == evt.id) {
            item.status = evt.status;
            item.progress = evt.progress;
            item.speed_bps = evt.speed_bps;
            if evt.status != TaskStatus::Extracting {
                item.current_file = None;
            } else if evt.current_file.is_some() {
                item.current_file = evt.current_file.clone();
            }
            if evt.engine_used.is_some() {
                item.engine_used = evt.engine_used.clone();
            }
            if evt.output_dir.is_some() {
                item.output_dir = evt.output_dir.clone();
            }
            if evt.password_source.is_some() {
                item.password_source = evt.password_source.clone();
            }
            if evt.message.is_some() {
                item.message = evt.message.clone();
            }
        }
    }
    let _ = app.emit("task-progress", &evt);
}
