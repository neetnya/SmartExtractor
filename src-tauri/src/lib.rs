pub mod config;
pub mod engine;
pub mod inspect;
pub mod password;
pub mod paths;
pub mod pipeline;
pub mod scanner;

use crate::config::{
    init_portable_data_files, load_presets, save_presets, AppConfig, FilterPreset, PasswordEntry,
};
use crate::engine::{
    build_queue_task_fast, compute_suggested_breadcrumb_name, detect_tools, emit_progress,
    push_log, resolve_effective_codepage, resolve_inspect_entry_path, AppLogEntry, QueueTask,
    TaskProgressEvent, TaskStatus, ToolStatus,
};
use crate::inspect::encoding::{detect_zip_encoding_range, inspect_embedded_zip_entries};
use crate::inspect::tree::inspect_archive_tree;
use crate::password::store::{
    bulk_import_passwords, load_passwords, remove_password, upsert_password,
};
use crate::paths::{show_native_error_box, AppPaths};
use crate::pipeline::extract::{run_full_pipeline, ConcurrencyGate};
use crate::scanner::scan_input_paths;
use crate::scanner::volumes::{
    cleanup_orphan_temp_dirs, is_standard_volume_naming, VolumeGroupInfo,
};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tokio::sync::{Mutex, Semaphore};

pub struct AppState {
    pub paths: AppPaths,
    pub config: Mutex<AppConfig>,
    pub tools: Mutex<ToolStatus>,
    pub tasks: Arc<Mutex<Vec<QueueTask>>>,
    pub logs: Arc<Mutex<Vec<AppLogEntry>>>,
    pub concurrency_gate: Arc<ConcurrencyGate>,
    pub pending_cli_paths: Mutex<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapPayload {
    pub paths: AppPaths,
    pub config: AppConfig,
    pub tools: ToolStatus,
    pub tasks: Vec<QueueTask>,
    pub passwords: Vec<PasswordEntry>,
    pub presets: Vec<FilterPreset>,
    pub logs: Vec<AppLogEntry>,
    pub pending_cli_paths: Vec<String>,
}

#[tauri::command]
async fn get_bootstrap(state: State<'_, AppState>) -> Result<BootstrapPayload, String> {
    let config = state.config.lock().await.clone();
    let tools = state.tools.lock().await.clone();
    let tasks = state.tasks.lock().await.clone();
    let logs = state.logs.lock().await.clone();
    let passwords = load_passwords(&state.paths).unwrap_or_default();
    let presets = load_presets(&state.paths).unwrap_or_default();
    let pending_cli_paths = {
        let mut cli = state.pending_cli_paths.lock().await;
        std::mem::take(&mut *cli)
    };
    Ok(BootstrapPayload {
        paths: state.paths.clone(),
        config,
        tools,
        tasks,
        passwords,
        presets,
        logs,
        pending_cli_paths,
    })
}

#[tauri::command]
async fn refresh_tools(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ToolStatus, String> {
    let paths = state.paths.clone();
    let detected = tokio::task::spawn_blocking(move || detect_tools(&paths))
        .await
        .map_err(|e| format!("探测工具失败: {e}"))?;
    let mut guard = state.tools.lock().await;
    *guard = detected.clone();
    push_log(
        &app,
        &state.logs,
        "info",
        "引擎",
        format!(
            "刷新引擎状态：7z={} / UnRAR={}",
            detected.sevenzip_version.as_deref().unwrap_or("未找到"),
            detected.unrar_version.as_deref().unwrap_or("未找到")
        ),
    )
    .await;
    Ok(detected)
}

#[tauri::command]
async fn update_config(
    state: State<'_, AppState>,
    mut new_config: AppConfig,
) -> Result<AppConfig, String> {
    new_config.sanitize();
    new_config.save(&state.paths)?;
    state.concurrency_gate.set_limit(new_config.concurrency);
    let mut guard = state.config.lock().await;
    *guard = new_config.clone();
    Ok(new_config)
}

/// 一键应用全局拍平或全局过滤预设：同步写入 config.json 并刷新队列中所有待解压任务
#[tauri::command]
async fn apply_global_batch_options(
    state: State<'_, AppState>,
    default_flatten: Option<bool>,
    default_preset_id: Option<String>,
) -> Result<(AppConfig, Vec<QueueTask>), String> {
    let presets = load_presets(&state.paths).unwrap_or_default();

    let updated_config = {
        let mut cfg = state.config.lock().await;
        if let Some(flat) = default_flatten {
            cfg.default_flatten = flat;
        }
        if let Some(ref pid) = default_preset_id {
            cfg.default_preset_id = pid.clone();
        }
        cfg.sanitize();
        cfg.save(&state.paths)?;
        cfg.clone()
    };

    let selected_preset = default_preset_id
        .as_deref()
        .and_then(|pid| presets.iter().find(|p| p.id == pid));

    let updated_tasks = {
        let mut guard = state.tasks.lock().await;
        for task in guard.iter_mut() {
            let is_mutable = matches!(
                task.status,
                TaskStatus::Pending
                    | TaskStatus::PasswordRequired
                    | TaskStatus::VolumeFallbackRequired
                    | TaskStatus::Error
            );
            if !is_mutable {
                continue;
            }
            if let Some(flat) = default_flatten {
                task.flatten_output = flat;
            }
            if let Some(preset) = selected_preset {
                task.active_preset_id = preset.id.clone();
                task.selected_categories = if preset.id == "all" {
                    vec![
                        "video".into(),
                        "image".into(),
                        "audio".into(),
                        "project".into(),
                        "document".into(),
                        "other".into(),
                        "junk".into(),
                    ]
                } else {
                    preset.categories.clone()
                };
                task.exclude_patterns = preset.exclude_patterns.clone();
            }
        }
        guard.clone()
    };

    Ok((updated_config, updated_tasks))
}

#[tauri::command]
async fn add_paths_to_queue(
    app: AppHandle,
    state: State<'_, AppState>,
    input_paths: Vec<String>,
) -> Result<Vec<QueueTask>, String> {
    let config = state.config.lock().await.clone();
    let tools = state.tools.lock().await.clone();
    let presets = load_presets(&state.paths).unwrap_or_default();
    let default_preset = presets
        .iter()
        .find(|p| p.id == config.default_preset_id)
        .cloned();
    let path_bufs: Vec<PathBuf> = input_paths.into_iter().map(PathBuf::from).collect();

    let new_tasks = tokio::task::spawn_blocking(move || {
        let scanned = scan_input_paths(&path_bufs);
        scanned
            .into_iter()
            .map(|s| build_queue_task_fast(s, &config, default_preset.as_ref()))
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| format!("扫描文件失败: {e}"))?;

    let mut guard = state.tasks.lock().await;
    let mut added = Vec::new();
    for task in new_tasks {
        let already_exists = guard
            .iter()
            .any(|existing| existing.path.eq_ignore_ascii_case(&task.path));
        if !already_exists {
            added.push(task.clone());
            guard.push(task);
        }
    }
    drop(guard);

    // 后台受控并发（最多 4 路）异步补全目录树、WizTree 与注释，避免大批量拖入阻塞 UI
    let to_inspect: Vec<QueueTask> = added
        .iter()
        .filter(|t| {
            let needs_virtual = t
                .volume_group
                .as_ref()
                .map(|v| v.needs_virtual_assembly)
                .unwrap_or(false);
            !t.inspection.inspected && t.embedded_payload.is_none() && !needs_virtual
        })
        .cloned()
        .collect();

    if !to_inspect.is_empty() {
        let app_bg = app.clone();
        let tasks_bg = state.tasks.clone();
        let cfg_bg = state.config.lock().await.clone();
        let tools_bg = tools.clone();
        tokio::spawn(async move {
            let sem = Arc::new(Semaphore::new(4));
            for snapshot in to_inspect {
                let Ok(permit) = sem.clone().acquire_owned().await else {
                    break;
                };
                let app_i = app_bg.clone();
                let tasks_i = tasks_bg.clone();
                let cfg_i = cfg_bg.clone();
                let tools_i = tools_bg.clone();
                tokio::spawn(async move {
                    let _p = permit;
                    let task_id = snapshot.id.clone();
                    let entry_path = resolve_inspect_entry_path(
                        Path::new(&snapshot.path),
                        snapshot.format,
                        snapshot.volume_group.as_ref(),
                    );
                    let cp = resolve_effective_codepage(&snapshot, &cfg_i);
                    let fmt = snapshot.format;
                    let pwd = snapshot.password.clone();
                    let zip_cmt = snapshot.encoding_detection.comment_preview.clone();
                    let insp = tokio::task::spawn_blocking(move || {
                        inspect_archive_tree(
                            tools_i.sevenzip_path.as_deref().map(Path::new),
                            tools_i.sevenzip_supports_mcp,
                            tools_i.unrar_path.as_deref().map(Path::new),
                            &entry_path,
                            fmt,
                            cp,
                            pwd.as_deref(),
                            zip_cmt.as_deref(),
                        )
                    })
                    .await;

                    if let Ok(insp) = insp {
                        let mut guard = tasks_i.lock().await;
                        if let Some(item) = guard.iter_mut().find(|t| t.id == task_id) {
                            // 若任务已进入解压或已完成，避免覆盖解锁后的最新目录树
                            if item.status == TaskStatus::Pending && !item.inspection.inspected {
                                if !item.custom_output_name_is_manual {
                                    item.custom_output_name =
                                        compute_suggested_breadcrumb_name(&insp);
                                }
                                item.inspection = insp;
                                let _ = app_i.emit("task-updated", item.clone());
                            }
                        }
                    }
                });
            }
        });
    }

    if !added.is_empty() {
        push_log(
            &app,
            &state.logs,
            "info",
            "扫描",
            format!("加入 {} 个压缩包到解压队列", added.len()),
        )
        .await;
    }

    Ok(added)
}

#[tauri::command]
async fn inspect_task_now(
    state: State<'_, AppState>,
    task_id: String,
) -> Result<QueueTask, String> {
    let config = state.config.lock().await.clone();
    let tools = state.tools.lock().await.clone();

    let snapshot = {
        let guard = state.tasks.lock().await;
        guard
            .iter()
            .find(|t| t.id == task_id)
            .cloned()
            .ok_or_else(|| "任务不存在".to_string())?
    };

    let codepage = resolve_effective_codepage(&snapshot, &config);
    let path = resolve_inspect_entry_path(
        Path::new(&snapshot.path),
        snapshot.format,
        snapshot.volume_group.as_ref(),
    );
    let fmt = snapshot.format;
    let pwd = snapshot.password.clone();
    let zip_cmt = snapshot.encoding_detection.comment_preview.clone();
    let embedded = snapshot.embedded_payload;
    let enc_det = snapshot.encoding_detection.clone();

    let insp = tokio::task::spawn_blocking(move || {
        if let Some(ep) = embedded {
            if fmt.is_zip() {
                if let Some(emb) = inspect_embedded_zip_entries(&path, ep.start, ep.end, &enc_det) {
                    return emb;
                }
            }
        }
        inspect_archive_tree(
            tools.sevenzip_path.as_deref().map(Path::new),
            tools.sevenzip_supports_mcp,
            tools.unrar_path.as_deref().map(Path::new),
            &path,
            fmt,
            codepage,
            pwd.as_deref(),
            zip_cmt.as_deref(),
        )
    })
    .await
    .map_err(|e| format!("预读压缩包失败: {e}"))?;

    let mut guard = state.tasks.lock().await;
    let task = guard
        .iter_mut()
        .find(|t| t.id == task_id)
        .ok_or_else(|| "任务不存在".to_string())?;
    if !task.custom_output_name_is_manual {
        task.custom_output_name = compute_suggested_breadcrumb_name(&insp);
    }
    task.inspection = insp;
    Ok(task.clone())
}

#[tauri::command]
async fn redetect_task_encoding(
    app: AppHandle,
    state: State<'_, AppState>,
    task_id: String,
    prefer_cp932: Option<bool>,
) -> Result<QueueTask, String> {
    let default_prefer = state.config.lock().await.prefer_cp932;
    let use_cp932 = prefer_cp932.unwrap_or(default_prefer);

    let (path, is_zip, file_name, embedded) = {
        let guard = state.tasks.lock().await;
        let task = guard
            .iter()
            .find(|t| t.id == task_id)
            .ok_or_else(|| "任务不存在".to_string())?;
        (
            resolve_inspect_entry_path(
                Path::new(&task.path),
                task.format,
                task.volume_group.as_ref(),
            ),
            task.format.is_zip(),
            task.file_name.clone(),
            task.embedded_payload,
        )
    };

    if !is_zip {
        let guard = state.tasks.lock().await;
        return guard
            .iter()
            .find(|t| t.id == task_id)
            .cloned()
            .ok_or_else(|| "任务不存在".to_string());
    }

    let range = embedded.map(|p| (p.start, p.end));
    let detected =
        tokio::task::spawn_blocking(move || detect_zip_encoding_range(&path, use_cp932, range))
            .await
            .map_err(|e| format!("重新识码失败: {e}"))??;

    let label = detected.display_label.clone();
    let updated = {
        let mut guard = state.tasks.lock().await;
        let task = guard
            .iter_mut()
            .find(|t| t.id == task_id)
            .ok_or_else(|| "任务不存在".to_string())?;
        let cmt_text = detected.comment_preview.clone();
        task.encoding_detection = detected;
        // 编码探测结果更新后失效旧目录树缓存，确保后续过滤与解压使用最新编码
        task.inspection.inspected = false;
        if let Some(ref cmt) = cmt_text {
            task.inspection.comment = crate::inspect::comment::build_comment_info(
                task.format,
                Some(cmt.as_str()),
                None,
                None,
                Path::new(&task.path),
                task.password.as_deref(),
            );
        }
        task.clone()
    };

    push_log(
        &app,
        &state.logs,
        "info",
        "编码",
        format!("「{}」重新识别编码 → {}", file_name, label),
    )
    .await;

    Ok(updated)
}

#[tauri::command]
async fn set_task_encoding_override(
    state: State<'_, AppState>,
    task_id: String,
    encoding_override: String,
) -> Result<QueueTask, String> {
    let mut guard = state.tasks.lock().await;
    let task = guard
        .iter_mut()
        .find(|t| t.id == task_id)
        .ok_or_else(|| "任务不存在".to_string())?;
    if task.encoding_override != encoding_override {
        task.encoding_override = encoding_override;
        // 编码切换后在解压时按新代码页重读目录树，防止 `@listfile.txt` 失配
        task.inspection.inspected = false;
    }
    Ok(task.clone())
}

#[tauri::command]
async fn set_task_password(
    state: State<'_, AppState>,
    task_id: String,
    password: String,
) -> Result<QueueTask, String> {
    let mut guard = state.tasks.lock().await;
    let task = guard
        .iter_mut()
        .find(|t| t.id == task_id)
        .ok_or_else(|| "任务不存在".to_string())?;
    task.password = if password.is_empty() {
        None
    } else {
        Some(password)
    };
    task.password_source = Some("手动输入".to_string());
    if task.status == TaskStatus::PasswordRequired {
        task.status = TaskStatus::Pending;
        task.message = Some("已填入密码，等待重试".to_string());
    }
    Ok(task.clone())
}

/// 更新单任务的迷你 WizTree 过滤类别、排除规则、拍平开关与面包屑输出名
#[tauri::command]
async fn update_task_options(
    state: State<'_, AppState>,
    task_id: String,
    selected_categories: Option<Vec<String>>,
    exclude_patterns: Option<Vec<String>>,
    active_preset_id: Option<String>,
    flatten_output: Option<bool>,
    custom_output_name: Option<String>,
) -> Result<QueueTask, String> {
    let mut guard = state.tasks.lock().await;
    let task = guard
        .iter_mut()
        .find(|t| t.id == task_id)
        .ok_or_else(|| "任务不存在".to_string())?;

    if let Some(cats) = selected_categories {
        task.selected_categories = cats;
    }
    if let Some(pats) = exclude_patterns {
        task.exclude_patterns = pats;
    }
    if let Some(pid) = active_preset_id {
        task.active_preset_id = pid;
    }
    if let Some(flat) = flatten_output {
        task.flatten_output = flat;
    }
    if let Some(custom_name) = custom_output_name {
        let trimmed = custom_name.trim().to_string();
        if trimmed.is_empty() {
            task.custom_output_name = None;
            task.custom_output_name_is_manual = false;
        } else {
            task.custom_output_name = Some(trimmed);
            task.custom_output_name_is_manual = true;
        }
    }

    Ok(task.clone())
}

#[tauri::command]
async fn update_task_volumes(
    state: State<'_, AppState>,
    task_id: String,
    ordered_paths: Vec<String>,
    fallback_strategy: Option<String>,
) -> Result<QueueTask, String> {
    if ordered_paths.is_empty() {
        return Err("分卷列表至少需要保留 1 个文件".to_string());
    }
    let mut guard = state.tasks.lock().await;
    let task = guard
        .iter_mut()
        .find(|t| t.id == task_id)
        .ok_or_else(|| "任务不存在".to_string())?;

    let path_bufs: Vec<PathBuf> = ordered_paths.iter().map(PathBuf::from).collect();
    let standard = is_standard_volume_naming(&path_bufs, task.format);

    task.path = ordered_paths[0].clone();
    task.file_name = Path::new(&task.path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| task.file_name.clone());
    task.companion_volumes = ordered_paths.iter().skip(1).cloned().collect();

    let strategy = fallback_strategy.unwrap_or_else(|| {
        task.volume_group
            .as_ref()
            .map(|v| v.fallback_strategy.clone())
            .unwrap_or_else(|| "auto".to_string())
    });

    if ordered_paths.len() > 1 {
        task.volume_group = Some(VolumeGroupInfo {
            ordered_paths,
            confidence: "high".to_string(),
            needs_virtual_assembly: !standard,
            reason: "用户手动确认分卷顺序".to_string(),
            fallback_strategy: strategy,
        });
    } else {
        task.volume_group = None;
    }

    if task.status == TaskStatus::VolumeFallbackRequired {
        task.status = TaskStatus::Pending;
        task.message = Some("已选择分卷降级策略，可重新解压".to_string());
    }

    Ok(task.clone())
}

#[tauri::command]
fn list_sibling_files(task_path: String) -> Result<Vec<String>, String> {
    let parent = Path::new(&task_path)
        .parent()
        .ok_or_else(|| "无法解析父目录".to_string())?;
    let mut files = Vec::new();
    let entries = std::fs::read_dir(parent).map_err(|e| format!("读取同目录失败: {e}"))?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() {
            files.push(p.to_string_lossy().to_string());
        }
    }
    files.sort();
    Ok(files)
}

// --- 密码本 CRUD ---

#[tauri::command]
fn get_passwords(state: State<'_, AppState>) -> Result<Vec<PasswordEntry>, String> {
    load_passwords(&state.paths)
}

#[tauri::command]
fn add_password_entry(
    state: State<'_, AppState>,
    password: String,
    note: String,
) -> Result<Vec<PasswordEntry>, String> {
    upsert_password(&state.paths, password, note)
}

#[tauri::command]
fn remove_password_entry(
    state: State<'_, AppState>,
    password: String,
) -> Result<Vec<PasswordEntry>, String> {
    remove_password(&state.paths, &password)
}

#[tauri::command]
fn import_passwords_bulk(
    state: State<'_, AppState>,
    raw_text: String,
) -> Result<(Vec<PasswordEntry>, usize), String> {
    bulk_import_passwords(&state.paths, &raw_text)
}

// --- 迷你 WizTree 预设 CRUD ---

#[tauri::command]
fn save_filter_preset(
    state: State<'_, AppState>,
    preset: FilterPreset,
) -> Result<Vec<FilterPreset>, String> {
    let mut presets = load_presets(&state.paths)?;
    if let Some(existing) = presets.iter_mut().find(|p| p.id == preset.id) {
        *existing = preset;
    } else {
        presets.push(preset);
    }
    save_presets(&state.paths, &presets)?;
    Ok(presets)
}

#[tauri::command]
fn delete_filter_preset(
    state: State<'_, AppState>,
    preset_id: String,
) -> Result<Vec<FilterPreset>, String> {
    let mut presets = load_presets(&state.paths)?;
    presets.retain(|p| p.id != preset_id);
    save_presets(&state.paths, &presets)?;
    Ok(presets)
}

// --- 队列与日志操作 ---

#[tauri::command]
async fn remove_task(state: State<'_, AppState>, task_id: String) -> Result<(), String> {
    let mut guard = state.tasks.lock().await;
    guard.retain(|t| t.id != task_id);
    Ok(())
}

#[tauri::command]
async fn clear_completed_tasks(state: State<'_, AppState>) -> Result<Vec<QueueTask>, String> {
    let mut guard = state.tasks.lock().await;
    guard.retain(|t| t.status != TaskStatus::Done);
    Ok(guard.clone())
}

#[tauri::command]
async fn clear_all_tasks(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<QueueTask>, String> {
    let remaining = {
        let mut guard = state.tasks.lock().await;
        let before = guard.len();
        guard.retain(|t| {
            matches!(
                t.status,
                TaskStatus::Queued | TaskStatus::Extracting | TaskStatus::ProbingPassword
            )
        });
        let removed = before.saturating_sub(guard.len());
        (guard.clone(), removed)
    };
    if remaining.1 > 0 {
        push_log(
            &app,
            &state.logs,
            "info",
            "队列",
            format!("已清空 {} 条非运行中任务", remaining.1),
        )
        .await;
    }
    Ok(remaining.0)
}

#[tauri::command]
async fn clear_logs(state: State<'_, AppState>) -> Result<(), String> {
    let mut guard = state.logs.lock().await;
    guard.clear();
    Ok(())
}

#[tauri::command]
async fn start_extraction(
    app: AppHandle,
    state: State<'_, AppState>,
    task_ids: Option<Vec<String>>,
) -> Result<usize, String> {
    let config = state.config.lock().await.clone();
    let tools = state.tools.lock().await.clone();
    let paths = state.paths.clone();

    let target_ids: Vec<String> = {
        let mut guard = state.tasks.lock().await;
        let mut ids = Vec::new();
        for task in guard.iter_mut() {
            let selected = match &task_ids {
                Some(list) => list.contains(&task.id),
                None => matches!(
                    task.status,
                    TaskStatus::Pending
                        | TaskStatus::Error
                        | TaskStatus::PasswordRequired
                        | TaskStatus::VolumeFallbackRequired
                ),
            };
            if selected
                && !matches!(
                    task.status,
                    TaskStatus::Queued | TaskStatus::Extracting | TaskStatus::ProbingPassword
                )
            {
                task.status = TaskStatus::Queued;
                task.progress = 0;
                task.speed_bps = 0;
                task.current_file = None;
                task.message = Some("排队中...".to_string());
                ids.push(task.id.clone());
            }
        }
        ids
    };

    if target_ids.is_empty() {
        return Ok(0);
    }

    let count = target_ids.len();
    state.concurrency_gate.set_limit(config.concurrency);
    let gate = state.concurrency_gate.clone();
    let tasks_store = state.tasks.clone();
    let logs_store = state.logs.clone();

    for id in target_ids {
        // 立即向前端推送 Queued 状态，避免等待并发槽期间 UI 停留在「等待解压」
        emit_progress(
            &app,
            &tasks_store,
            TaskProgressEvent {
                id: id.clone(),
                status: TaskStatus::Queued,
                progress: 0,
                speed_bps: 0,
                current_file: None,
                engine_used: None,
                output_dir: None,
                password_source: None,
                message: Some("排队中...".to_string()),
            },
        )
        .await;

        let app_c = app.clone();
        let paths_c = paths.clone();
        let store_c = tasks_store.clone();
        let logs_c = logs_store.clone();
        let gate_c = gate.clone();
        let tools_c = tools.clone();
        let cfg_c = config.clone();
        tokio::spawn(async move {
            run_full_pipeline(app_c, paths_c, store_c, logs_c, gate_c, id, tools_c, cfg_c).await;
        });
    }

    Ok(count)
}

#[tauri::command]
fn open_in_explorer(target_path: String) -> Result<(), String> {
    let normalized = target_path.replace('/', "\\");
    let path = Path::new(&normalized);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new("explorer.exe");
        if path.is_file() {
            // 使用 raw_arg 构造 `/select,"<path>"`，避免路径含空格或逗号时 explorer.exe 解析失效
            cmd.raw_arg(format!("/select,\"{}\"", normalized.replace('"', "")));
        } else if path.is_dir() {
            cmd.arg(&normalized);
        } else if let Some(parent) = path.parent() {
            cmd.arg(parent);
        } else {
            return Err("目标路径不存在".to_string());
        }
        cmd.spawn()
            .map_err(|e| format!("打开资源管理器失败: {e}"))?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
        Err("当前仅支持 Windows 资源管理器".to_string())
    }
}

pub fn run() {
    let paths = match AppPaths::resolve() {
        Ok(p) => p,
        Err(e) => {
            show_native_error_box("SmartExtractor 启动失败", &e);
            std::process::exit(1);
        }
    };

    if let Err(e) = paths.ensure_writable_and_init() {
        show_native_error_box("SmartExtractor 便携目录不可写", &e);
        std::process::exit(1);
    }

    let config = match AppConfig::load_or_init(&paths) {
        Ok(c) => c,
        Err(e) => {
            show_native_error_box("SmartExtractor 配置初始化失败", &e);
            std::process::exit(1);
        }
    };

    if let Err(e) = init_portable_data_files(&paths) {
        show_native_error_box("SmartExtractor 数据文件初始化失败", &e);
        std::process::exit(1);
    }

    let tools = detect_tools(&paths);
    let paths_for_setup = paths.clone();

    let startup_log = AppLogEntry {
        id: uuid::Uuid::new_v4().to_string(),
        timestamp: "启动".to_string(),
        level: "info".to_string(),
        category: "系统".to_string(),
        message: format!(
            "绿色便携模式已就绪（数据目录：{}；7z={}；UnRAR={}）",
            paths.data_dir.display(),
            tools.sevenzip_version.as_deref().unwrap_or("未检测到"),
            tools.unrar_version.as_deref().unwrap_or("未检测到")
        ),
    };

    let initial_cli_args: Vec<String> = std::env::args()
        .skip(1)
        .filter(|arg| !arg.starts_with('-') && Path::new(arg).exists())
        .collect();

    // 后台清理上次异常崩溃遗留的 6 小时以上孤儿临时目录
    std::thread::spawn(|| {
        let _ = cleanup_orphan_temp_dirs(&std::env::temp_dir(), Duration::from_secs(6 * 3600));
    });

    let concurrency_gate = Arc::new(ConcurrencyGate::new(config.concurrency));
    let app_state = AppState {
        paths,
        config: Mutex::new(config),
        tools: Mutex::new(tools),
        tasks: Arc::new(Mutex::new(Vec::new())),
        logs: Arc::new(Mutex::new(vec![startup_log])),
        concurrency_gate,
        pending_cli_paths: Mutex::new(initial_cli_args),
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
            let incoming: Vec<String> = argv
                .into_iter()
                .skip(1)
                .filter(|arg| !arg.starts_with('-') && Path::new(arg).exists())
                .collect();
            if !incoming.is_empty() {
                let _ = app.emit("cli-open-paths", incoming);
            }
        }))
        .manage(app_state)
        .setup(move |app| {
            let window =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                    .title("SmartExtractor")
                    .inner_size(1240.0, 780.0)
                    .min_inner_size(940.0, 600.0)
                    .center()
                    .data_directory(paths_for_setup.webview2_dir.clone())
                    .build()?;

            let _ = window;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            refresh_tools,
            update_config,
            apply_global_batch_options,
            add_paths_to_queue,
            inspect_task_now,
            redetect_task_encoding,
            set_task_encoding_override,
            set_task_password,
            update_task_options,
            update_task_volumes,
            list_sibling_files,
            get_passwords,
            add_password_entry,
            remove_password_entry,
            import_passwords_bulk,
            save_filter_preset,
            delete_filter_preset,
            remove_task,
            clear_completed_tasks,
            clear_all_tasks,
            clear_logs,
            start_extraction,
            open_in_explorer,
        ])
        .run(tauri::generate_context!())
        .expect("SmartExtractor 运行时发生错误");
}
