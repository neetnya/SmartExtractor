use crate::config::AppConfig;
use crate::engine::sevenzip::{extract_with_7z, ExtractErrorKind, ExtractOutcome};
use crate::engine::unrar::extract_with_unrar;
use crate::engine::{
    calc_speed, emit_progress, push_log, resolve_effective_codepage, resolve_output_dir,
    AppLogEntry, QueueTask, TaskProgressEvent, TaskStatus, ToolStatus,
};
use crate::inspect::encoding::{codepage_for_mode, detect_zip_encoding_range};
use crate::inspect::tree::{
    filter_entries_for_listfile, inspect_archive_tree, ArchiveInspection,
};
use crate::password::matcher::{
    build_password_chain, run_password_chain, ChainOutcome, PasswordCandidate,
};
use crate::password::store::{load_passwords, record_password_hit};
use crate::paths::AppPaths;
use crate::pipeline::flatten::{
    detect_single_top_folder_name, detect_structured_game_or_app, finalize_extracted_output,
    is_meaningless_stem, is_single_archive_shell_dir, remove_dir_if_effectively_empty,
    sanitize_windows_component,
};
use crate::pipeline::nested::{compute_file_sha256, evaluate_nested_layer, NestedDecision};
use crate::scanner::magic::{ArchiveFormat, EmbeddedPayload};
use crate::scanner::scan_input_paths;
use crate::scanner::volumes::{prepare_virtual_volumes, VolumeAssemblyError, VolumeGroupInfo};
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tauri::{AppHandle, Emitter};
use tokio::sync::{mpsc, Mutex, Notify};

/// 全局动态并发门控：跨所有 `start_extraction` 调用严格限制并发数，并支持运行时动态调整并发上限
pub struct ConcurrencyGate {
    state: std::sync::Mutex<(usize, usize)>,
    notify: Notify,
}

pub struct ConcurrencyPermit {
    gate: Arc<ConcurrencyGate>,
}

impl ConcurrencyGate {
    pub fn new(limit: usize) -> Self {
        Self {
            state: std::sync::Mutex::new((0, limit.clamp(1, 8))),
            notify: Notify::new(),
        }
    }

    pub fn set_limit(&self, limit: usize) {
        {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            g.1 = limit.clamp(1, 8);
        }
        self.notify.notify_waiters();
    }

    pub async fn acquire(self: &Arc<Self>) -> ConcurrencyPermit {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if g.0 < g.1 {
                    g.0 += 1;
                    return ConcurrencyPermit { gate: self.clone() };
                }
            }
            notified.await;
        }
    }
}

impl Drop for ConcurrencyPermit {
    fn drop(&mut self) {
        {
            let mut g = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
            g.0 = g.0.saturating_sub(1);
        }
        self.gate.notify.notify_waiters();
    }
}

/// 惰性祖先指纹记录：仅在套娃且遇到同体积文件时才计算 SHA-256，避免正常大包解压前无谓全盘读一遍
#[derive(Debug, Clone)]
struct AncestorRecord {
    size: u64,
    path: PathBuf,
    sha256: Option<String>,
}

/// 临时工作目录守卫：Drop 时自动清理 `.se_tmp_w_*`
struct WorkDirGuard(PathBuf);

impl Drop for WorkDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct LayerInput {
    path: PathBuf,
    format: ArchiveFormat,
    embedded_payload: Option<EmbeddedPayload>,
    volume_group: Option<VolumeGroupInfo>,
    codepage: Option<u32>,
    initial_inspection: Option<ArchiveInspection>,
    zip_eocd_comment: Option<String>,
    file_size: u64,
    explicit_password: Option<String>,
    explicit_password_source: Option<String>,
}

enum LayerResult {
    Success {
        leaf_dir: PathBuf,
        engine_used: String,
        password_used: Option<String>,
        password_source: Option<String>,
        virtual_mode: Option<String>,
        renamed_source_paths: Option<Vec<PathBuf>>,
        nested_layers_unpacked: usize,
        stopped_for_game_reason: Option<String>,
        filtered_file_count: Option<usize>,
    },
    PasswordRequired(String),
    VolumeFallbackRequired(String),
    Failed(String),
}

/// 阶段 3 完整调度管道：
/// 1) 目标同卷短临时目录（防跨盘符 rename 失败 + 规避 CLI 长路径问题）
/// 2) 乱名分卷零拷贝硬链接虚拟重组（源卷）+ 非 NTFS 降级拦截
/// 3) 加密头状态机 + 5 级分层自动试密链（套娃层继承密码与新增 .txt 线索）
/// 4) 迷你 WizTree UTF-8 `@listfile.txt` 过滤（真套娃外壳自动延后至最内层生效）
/// 5) 聪明套娃递归（SHA-256 防自引用、`.tar.gz` 透明解包不耗深度、防误拆游戏本体）
/// 6) 拍平借父目录防重名 / 面包屑空壳剥离 + Windows 非法字符清洗 + `\\?\` 长路径兜底
/// 7) 全部层级成功后统一清理临时目录并按配置移入回收站
#[allow(clippy::too_many_arguments)]
pub async fn run_full_pipeline(
    app: AppHandle,
    paths: AppPaths,
    tasks_store: Arc<Mutex<Vec<QueueTask>>>,
    logs_store: Arc<Mutex<Vec<AppLogEntry>>>,
    gate: Arc<ConcurrencyGate>,
    task_id: String,
    tools: ToolStatus,
    config: AppConfig,
) {
    let _permit = gate.acquire().await;

    let task_snapshot = {
        let mut guard = tasks_store.lock().await;
        let Some(item) = guard.iter_mut().find(|t| t.id == task_id) else {
            return;
        };
        item.status = TaskStatus::Extracting;
        item.progress = 0;
        item.speed_bps = 0;
        item.current_file = None;
        item.inner_archives_detected.clear();
        item.message = Some("准备解压管道...".to_string());
        item.clone()
    };

    let original_archive_path = PathBuf::from(&task_snapshot.path);
    let final_output_dir = resolve_output_dir(&task_snapshot, &config);
    let final_output_str = final_output_dir.to_string_lossy().to_string();
    let codepage = resolve_effective_codepage(&task_snapshot, &config);

    push_log(
        &app,
        &logs_store,
        "info",
        "任务",
        format!(
            "开始处理「{}」→ 输出至 {}",
            task_snapshot.file_name, final_output_str
        ),
    )
    .await;

    // 在目标输出同卷创建极短工作临时目录（确保最后 rename 原子移动且规避 CLI 长路径限制）
    let work_parent = final_output_dir
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let short_id = &uuid::Uuid::new_v4().to_string()[..6];
    let root_work_dir = work_parent.join(format!(".se_tmp_w_{short_id}"));
    if let Err(e) = fs::create_dir_all(&root_work_dir) {
        let msg = format!("创建目标卷临时工作目录失败: {e}");
        push_log(&app, &logs_store, "error", "文件系统", msg.clone()).await;
        emit_progress(
            &app,
            &tasks_store,
            TaskProgressEvent {
                id: task_id,
                status: TaskStatus::Error,
                progress: 0,
                speed_bps: 0,
                current_file: None,
                engine_used: None,
                output_dir: Some(final_output_str),
                password_source: None,
                message: Some(msg),
            },
        )
        .await;
        return;
    }
    let work_guard = WorkDirGuard(root_work_dir.clone());

    let manual_password_supplied = task_snapshot.password.is_some();
    let mut ancestors: Vec<AncestorRecord> = Vec::new();
    let mut inherited_passwords: Vec<String> = Vec::new();
    if let Some(ref pwd) = task_snapshot.password {
        inherited_passwords.push(pwd.clone());
    }

    // 仅当已有预读结果且预读代码页与当前生效代码页一致时复用，否则强制重读防 `@listfile.txt` 乱码失配
    let reusable_inspection = if task_snapshot.inspection.inspected
        && (!matches!(task_snapshot.format, ArchiveFormat::Zip | ArchiveFormat::Tar)
            || task_snapshot.inspection.inspected_codepage == codepage)
    {
        Some(task_snapshot.inspection.clone())
    } else {
        None
    };

    let initial_layer = LayerInput {
        path: original_archive_path.clone(),
        format: task_snapshot.format,
        embedded_payload: task_snapshot.embedded_payload,
        volume_group: task_snapshot.volume_group.clone(),
        codepage,
        initial_inspection: reusable_inspection,
        zip_eocd_comment: task_snapshot.encoding_detection.comment_preview.clone(),
        file_size: task_snapshot.file_size,
        explicit_password: task_snapshot.password.clone(),
        explicit_password_source: task_snapshot.password_source.clone(),
    };

    let layer_res = execute_layer_recursive(
        &app,
        &paths,
        &tasks_store,
        &logs_store,
        &task_id,
        &task_snapshot,
        &tools,
        &config,
        &root_work_dir,
        initial_layer,
        0,
        &mut ancestors,
        &mut inherited_passwords,
    )
    .await;

    match layer_res {
        LayerResult::PasswordRequired(msg) => {
            push_log(
                &app,
                &logs_store,
                "warn",
                "试密",
                format!("「{}」{msg}", task_snapshot.file_name),
            )
            .await;
            emit_progress(
                &app,
                &tasks_store,
                TaskProgressEvent {
                    id: task_id,
                    status: TaskStatus::PasswordRequired,
                    progress: 0,
                    speed_bps: 0,
                    current_file: None,
                    engine_used: None,
                    output_dir: Some(final_output_str),
                    password_source: None,
                    message: Some(msg),
                },
            )
            .await;
        }
        LayerResult::VolumeFallbackRequired(msg) => {
            push_log(
                &app,
                &logs_store,
                "warn",
                "分卷",
                format!("「{}」硬链接受限：{msg}", task_snapshot.file_name),
            )
            .await;
            emit_progress(
                &app,
                &tasks_store,
                TaskProgressEvent {
                    id: task_id,
                    status: TaskStatus::VolumeFallbackRequired,
                    progress: 0,
                    speed_bps: 0,
                    current_file: None,
                    engine_used: None,
                    output_dir: Some(final_output_str),
                    password_source: None,
                    message: Some(msg),
                },
            )
            .await;
        }
        LayerResult::Failed(msg) => {
            push_log(
                &app,
                &logs_store,
                "error",
                "解压",
                format!("「{}」失败：{msg}", task_snapshot.file_name),
            )
            .await;
            emit_progress(
                &app,
                &tasks_store,
                TaskProgressEvent {
                    id: task_id,
                    status: TaskStatus::Error,
                    progress: 0,
                    speed_bps: 0,
                    current_file: None,
                    engine_used: None,
                    output_dir: Some(final_output_str),
                    password_source: None,
                    message: Some(msg),
                },
            )
            .await;
        }
        LayerResult::Success {
            leaf_dir,
            engine_used,
            password_used,
            password_source,
            virtual_mode,
            renamed_source_paths,
            nested_layers_unpacked,
            stopped_for_game_reason,
            filtered_file_count,
        } => {
            // 若用户选择了「原地规范化重命名」分卷降级，同步刷新源路径与队列条目（确保后续回收站与打开目录指向真实文件）
            let (effective_src_primary, effective_src_companions): (PathBuf, Vec<String>) =
                if let Some(ref renamed) = renamed_source_paths {
                    if !renamed.is_empty() {
                        let primary = renamed[0].clone();
                        let companions: Vec<String> = renamed
                            .iter()
                            .skip(1)
                            .map(|p| p.to_string_lossy().to_string())
                            .collect();
                        {
                            let mut guard = tasks_store.lock().await;
                            if let Some(item) = guard.iter_mut().find(|t| t.id == task_id) {
                                item.path = primary.to_string_lossy().to_string();
                                item.file_name = primary
                                    .file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_else(|| item.file_name.clone());
                                item.companion_volumes = companions.clone();
                                if let Some(ref mut vg) = item.volume_group {
                                    vg.ordered_paths = renamed
                                        .iter()
                                        .map(|p| p.to_string_lossy().to_string())
                                        .collect();
                                    vg.needs_virtual_assembly = false;
                                }
                                let _ = app.emit("task-updated", item.clone());
                            }
                        }
                        (primary, companions)
                    } else {
                        (
                            original_archive_path.clone(),
                            task_snapshot.companion_volumes.clone(),
                        )
                    }
                } else {
                    (
                        original_archive_path.clone(),
                        task_snapshot.companion_volumes.clone(),
                    )
                };

            // 智能修正输出目录：
            // 1) 若开启拍平且非游戏本体，且原包位于“单包空壳子目录”（如 `xss 26.10\26.09\1.mp4`），
            //    且严格位于拖入根目录 `source_root` 之下 -> 彻底拍平到上层合集目录 `xss 26.10\`！
            // 2) 否则若原包名为无意义伪装名（如 `1.mp4`）且内层有单一顶层目录 -> 自动以真实目录名命名（防 `1\` 套壳）
            let mut effective_output_dir = final_output_dir.clone();
            let mut shell_dir_to_cleanup: Option<PathBuf> = None;
            let mut fallback_override_name: Option<String> = None;

            let is_game_body = detect_structured_game_or_app(&leaf_dir).is_some();

            if task_snapshot.flatten_output
                && !is_game_body
                && !task_snapshot.custom_output_name_is_manual
                && config.output_mode != "custom_dir"
            {
                let source_root = Path::new(&task_snapshot.source_root);
                if is_single_archive_shell_dir(
                    &effective_src_primary,
                    &effective_src_companions,
                    source_root,
                ) {
                    if let Some(shell_dir) = effective_src_primary.parent() {
                        if let Some(collection_dir) = shell_dir.parent() {
                            effective_output_dir = collection_dir.to_path_buf();
                            shell_dir_to_cleanup = Some(shell_dir.to_path_buf());
                            fallback_override_name = shell_dir
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string());
                        }
                    }
                }
            }

            if shell_dir_to_cleanup.is_none()
                && !task_snapshot.custom_output_name_is_manual
                && config.output_mode == "same_dir_folder"
            {
                let orig_stem = effective_src_primary
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                if is_meaningless_stem(orig_stem) {
                    if let Some(inner_top) = detect_single_top_folder_name(&leaf_dir) {
                        let parent_dir = effective_src_primary
                            .parent()
                            .unwrap_or_else(|| Path::new("."));
                        let parent_name = parent_dir
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("");
                        if parent_name.eq_ignore_ascii_case(&inner_top) {
                            effective_output_dir = parent_dir.to_path_buf();
                        } else {
                            effective_output_dir = parent_dir.join(&inner_top);
                        }
                    }
                }
            }
            let effective_output_str = effective_output_dir.to_string_lossy().to_string();

            // 最终整理：拍平借父目录防重名（遇游戏本体自动熔断保护）/ 剥离单链空壳 + Windows 路径清洗
            let fallback_name = task_snapshot
                .custom_output_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(sanitize_windows_component)
                .or_else(|| fallback_override_name.as_deref().map(sanitize_windows_component))
                .unwrap_or_else(|| {
                    effective_output_dir
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "extracted".to_string())
                });

            let strip_depth = if task_snapshot.flatten_output {
                0
            } else if config.output_mode == "same_dir_direct" {
                // 直接解到当前目录时保留包内顶层文件夹，防止把文件散落污染父目录
                0
            } else {
                task_snapshot.inspection.breadcrumb.segments.len().max(1)
            };

            let finalize_res = tokio::task::spawn_blocking({
                let leaf_c = leaf_dir.clone();
                let out_c = effective_output_dir.clone();
                let flatten = task_snapshot.flatten_output;
                move || {
                    finalize_extracted_output(
                        &leaf_c,
                        &out_c,
                        flatten,
                        strip_depth,
                        &fallback_name,
                    )
                }
            })
            .await;

            let fin_stats = match finalize_res {
                Ok(Ok(stats)) => stats,
                Ok(Err(e)) => {
                    push_log(&app, &logs_store, "error", "整理", e.clone()).await;
                    emit_progress(
                        &app,
                        &tasks_store,
                        TaskProgressEvent {
                            id: task_id,
                            status: TaskStatus::Error,
                            progress: 0,
                            speed_bps: 0,
                            current_file: None,
                            engine_used: Some(engine_used),
                            output_dir: Some(effective_output_str),
                            password_source,
                            message: Some(e),
                        },
                    )
                    .await;
                    return;
                }
                Err(e) => {
                    let msg = format!("整理输出线程异常: {e}");
                    emit_progress(
                        &app,
                        &tasks_store,
                        TaskProgressEvent {
                            id: task_id,
                            status: TaskStatus::Error,
                            progress: 0,
                            speed_bps: 0,
                            current_file: None,
                            engine_used: Some(engine_used),
                            output_dir: Some(effective_output_str),
                            password_source,
                            message: Some(msg),
                        },
                    )
                    .await;
                    return;
                }
            };

            // 若因防误拆游戏本体停下，仅扫描本次实际落盘的文件路径，避免 `same_dir_direct` 误扫父目录其他压缩包
            let mut detected_inner_final: Vec<String> = Vec::new();
            if stopped_for_game_reason.is_some() && !fin_stats.moved_destinations.is_empty() {
                let moved_files = fin_stats.moved_destinations.clone();
                if let Ok(found) =
                    tokio::task::spawn_blocking(move || scan_input_paths(&moved_files)).await
                {
                    detected_inner_final = found
                        .into_iter()
                        .map(|a| a.path.to_string_lossy().to_string())
                        .collect();
                }
            }

            // 手动输对密码自动入库
            if manual_password_supplied {
                if let Some(ref pwd) = password_used {
                    if config.auto_save_password {
                        if let Ok(updated_book) =
                            record_password_hit(&paths, pwd, &task_snapshot.file_name, true)
                        {
                            let _ = app.emit("passwords-updated", updated_book);
                        }
                    }
                }
            }

            // 所有层级均成功并移入最终目录后，才处理最外层原压缩包（回收站）
            let mut tags = Vec::new();
            if let Some(ref src) = password_source {
                tags.push(format!("密码: {src}"));
            }
            if let Some(ref vm) = virtual_mode {
                if vm == "hardlink" {
                    tags.push("硬链接重组".to_string());
                } else if vm == "copy_temp" {
                    tags.push("临时复制重组".to_string());
                }
            }
            if nested_layers_unpacked > 0 {
                tags.push(format!("套娃 {} 层", nested_layers_unpacked));
            }
            if let Some(fc) = filtered_file_count {
                tags.push(format!("过滤 {} 项", fc));
            }
            if let Some(ref skip_reason) = fin_stats.skipped_flatten_reason {
                tags.push("已保护游戏目录（跳过拍平）".to_string());
                push_log(
                    &app,
                    &logs_store,
                    "warn",
                    "拍平保护",
                    format!(
                        "「{}」{}，已自动跳过拍平以防破坏游戏目录结构",
                        task_snapshot.file_name, skip_reason
                    ),
                )
                .await;
            } else if task_snapshot.flatten_output {
                tags.push(format!(
                    "已拍平 {} 文件（重命名 {}）",
                    fin_stats.moved_files, fin_stats.renamed_files
                ));
            } else if fin_stats.stripped_shell_layers > 0 {
                tags.push(format!("剥离 {} 层空壳", fin_stats.stripped_shell_layers));
            }
            if let Some(ref stop_reason) = stopped_for_game_reason {
                tags.push("含子包已停拆".to_string());
                push_log(
                    &app,
                    &logs_store,
                    "warn",
                    "套娃",
                    format!(
                        "「{}」{}（检测到 {} 个子包，可点击手动解压）",
                        task_snapshot.file_name,
                        stop_reason,
                        detected_inner_final.len()
                    ),
                )
                .await;
            }
            if config.after_extract_action == "trash" {
                let mut to_trash = vec![effective_src_primary.clone()];
                for v in &effective_src_companions {
                    to_trash.push(PathBuf::from(v));
                }
                if let Err(e) = trash::delete_all(&to_trash) {
                    tags.push(format!("回收站失败: {e}"));
                } else {
                    tags.push("原包已入回收站".to_string());
                    // 先释放 .se_tmp_w_* 临时目录，再检查原单包壳子目录（如 `26.09\`）是否已彻底变空并清理
                    drop(work_guard);
                    if let Some(ref shell_dir) = shell_dir_to_cleanup {
                        if remove_dir_if_effectively_empty(shell_dir) {
                            push_log(
                                &app,
                                &logs_store,
                                "info",
                                "拍平",
                                format!("已彻底拍平并清理空壳子目录：{}", shell_dir.display()),
                            )
                            .await;
                        }
                    }
                }
            } else {
                drop(work_guard);
            }

            let final_msg = if tags.is_empty() {
                format!("解压完成（{} 个文件）", fin_stats.moved_files)
            } else {
                format!("解压完成（{}）", tags.join(" · "))
            };

            if !detected_inner_final.is_empty() {
                let mut guard = tasks_store.lock().await;
                if let Some(item) = guard.iter_mut().find(|t| t.id == task_id) {
                    item.inner_archives_detected = detected_inner_final;
                    let _ = app.emit("task-updated", item.clone());
                }
            }

            push_log(
                &app,
                &logs_store,
                "success",
                "完成",
                format!(
                    "「{}」{} → {} [{}]",
                    task_snapshot.file_name, final_msg, effective_output_str, engine_used
                ),
            )
            .await;

            emit_progress(
                &app,
                &tasks_store,
                TaskProgressEvent {
                    id: task_id,
                    status: TaskStatus::Done,
                    progress: 100,
                    speed_bps: 0,
                    current_file: None,
                    engine_used: Some(engine_used),
                    output_dir: Some(effective_output_str),
                    password_source,
                    message: Some(final_msg),
                },
            )
            .await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_layer_recursive<'a>(
    app: &'a AppHandle,
    paths: &'a AppPaths,
    tasks_store: &'a Arc<Mutex<Vec<QueueTask>>>,
    logs_store: &'a Arc<Mutex<Vec<AppLogEntry>>>,
    task_id: &'a str,
    task_snapshot: &'a QueueTask,
    tools: &'a ToolStatus,
    config: &'a AppConfig,
    root_work_dir: &'a Path,
    layer: LayerInput,
    depth: usize,
    ancestors: &'a mut Vec<AncestorRecord>,
    inherited_passwords: &'a mut Vec<String>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = LayerResult> + Send + 'a>> {
    Box::pin(async move {
        // 1. 惰性 SHA-256 自引用防死循环校验：仅在套娃层（depth > 0）且文件体积与某祖先完全相等时才算哈希，
        //    彻底避免 10GB+ 正常压缩包在解压前全盘读取卡顿
        let current_size = if layer.file_size > 0 {
            layer.file_size
        } else {
            fs::metadata(&layer.path).map(|m| m.len()).unwrap_or(0)
        };
        let mut current_sha: Option<String> = None;

        if depth > 0 && current_size > 0 {
            let matching_indices: Vec<usize> = ancestors
                .iter()
                .enumerate()
                .filter(|(_, a)| a.size == current_size)
                .map(|(i, _)| i)
                .collect();

            if !matching_indices.is_empty() {
                let hash_path = layer.path.clone();
                if let Ok(Ok(sha)) =
                    tokio::task::spawn_blocking(move || compute_file_sha256(&hash_path)).await
                {
                    for idx in matching_indices {
                        if ancestors[idx].sha256.is_none() {
                            let anc_path = ancestors[idx].path.clone();
                            if let Ok(Ok(anc_sha)) =
                                tokio::task::spawn_blocking(move || compute_file_sha256(&anc_path))
                                    .await
                            {
                                ancestors[idx].sha256 = Some(anc_sha);
                            }
                        }
                        if ancestors[idx].sha256.as_deref() == Some(sha.as_str()) {
                            push_log(
                                app,
                                logs_store,
                                "warn",
                                "套娃",
                                format!(
                                    "检测到自引用重复压缩包 SHA-256，已中止递归防死循环：{}",
                                    layer.path.display()
                                ),
                            )
                            .await;
                            return LayerResult::Failed(
                                "检测到套娃自引用死循环，已安全中止".to_string(),
                            );
                        }
                    }
                    current_sha = Some(sha);
                }
            }
        }
        ancestors.push(AncestorRecord {
            size: current_size,
            path: layer.path.clone(),
            sha256: current_sha,
        });

        // 2. 分卷入口解析与乱名分卷零拷贝硬链接虚拟重组（标准命名分卷自动返回 native 入口，含 WinZip 分卷末卷 .zip）
        let volume_guard = if let Some(ref vg) = layer.volume_group {
            if vg.ordered_paths.len() > 1 {
                let ordered: Vec<PathBuf> = vg.ordered_paths.iter().map(PathBuf::from).collect();
                match prepare_virtual_volumes(&ordered, layer.format, &vg.fallback_strategy) {
                    Ok(guard) => {
                        if guard.mode_used != "native" {
                            push_log(
                                app,
                                logs_store,
                                "info",
                                "分卷",
                                format!(
                                    "虚拟分卷重组成功（方式: {}，共 {} 卷）",
                                    guard.mode_used,
                                    ordered.len()
                                ),
                            )
                            .await;
                        }
                        Some(guard)
                    }
                    Err(VolumeAssemblyError::HardLinkUnsupported(reason)) => {
                        return LayerResult::VolumeFallbackRequired(reason);
                    }
                    Err(VolumeAssemblyError::Io(reason)) => {
                        return LayerResult::Failed(reason);
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

        let mut effective_path = volume_guard
            .as_ref()
            .map(|g| g.entry_archive_path.clone())
            .unwrap_or_else(|| layer.path.clone());
        let virtual_mode = volume_guard.as_ref().map(|g| g.mode_used.clone());
        let renamed_source_paths = if depth == 0 {
            volume_guard.as_ref().and_then(|g| g.renamed_paths.clone())
        } else {
            None
        };

        // 2.5 若为视频种 / 图种伪装，先将净荷 `[start, end)` 流式切片至目标卷临时目录，再交给 7z/UnRAR
        let mut sliced_temp_file: Option<PathBuf> = None;
        if let Some(ep) = layer.embedded_payload {
            let payload_len = ep.end.saturating_sub(ep.start);
            push_log(
                app,
                logs_store,
                "info",
                "剥壳",
                format!(
                    "「{}」剥离媒体伪装外壳（净荷偏移 {}..{}，约 {:.1} MB）",
                    layer
                        .path
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    ep.start,
                    ep.end,
                    payload_len as f64 / (1024.0 * 1024.0)
                ),
            )
            .await;

            emit_progress(
                app,
                tasks_store,
                TaskProgressEvent {
                    id: task_id.to_string(),
                    status: TaskStatus::Extracting,
                    progress: 5,
                    speed_bps: 0,
                    current_file: None,
                    engine_used: Some("剥离伪装外壳".to_string()),
                    output_dir: None,
                    password_source: None,
                    message: Some("正在剥离 MP4 / 图种伪装外壳...".to_string()),
                },
            )
            .await;

            let slice_dst = root_work_dir.join(format!(
                "sl_{}_{}.{}",
                depth,
                &uuid::Uuid::new_v4().to_string()[..4],
                layer.format.canonical_ext()
            ));
            let src_c = effective_path.clone();
            let dst_c = slice_dst.clone();
            let slice_res = tokio::task::spawn_blocking(move || {
                slice_file_range(&src_c, &dst_c, ep.start, ep.end)
            })
            .await;

            match slice_res {
                Ok(Ok(())) => {
                    effective_path = slice_dst.clone();
                    sliced_temp_file = Some(slice_dst);
                }
                Ok(Err(e)) => return LayerResult::Failed(e),
                Err(e) => return LayerResult::Failed(format!("剥壳线程异常: {e}")),
            }
        }

        let has_7z = tools.sevenzip_path.as_deref().map(PathBuf::from);
        let has_unrar = tools.unrar_path.as_deref().map(PathBuf::from);

        // 3. 预读目录树与加密状态
        let mut inspection = match layer.initial_inspection {
            Some(insp) => insp,
            None => {
                let sz_c = has_7z.clone();
                let unrar_c = has_unrar.clone();
                let eff_c = effective_path.clone();
                let fmt = layer.format;
                let supports_mcp = tools.sevenzip_supports_mcp;
                let zip_cmt = layer.zip_eocd_comment.clone();
                let pwd_c = layer.explicit_password.clone();
                let cp = layer.codepage;

                tokio::task::spawn_blocking(move || {
                    inspect_archive_tree(
                        sz_c.as_deref(),
                        supports_mcp,
                        unrar_c.as_deref(),
                        &eff_c,
                        fmt,
                        cp,
                        pwd_c.as_deref(),
                        zip_cmt.as_deref(),
                    )
                })
                .await
                .unwrap_or_default()
            }
        };

        // 4. 分层自动试密链（内层自动继承上层命中密码、包名与新增 .txt 线索）
        let mut active_password = layer.explicit_password.clone();
        let mut active_password_source = layer.explicit_password_source.clone();

        if (inspection.header_encrypted || inspection.content_encrypted) && active_password.is_none()
        {
            let book = load_passwords(paths).unwrap_or_default();
            let mut candidates: Vec<PasswordCandidate> = Vec::new();
            let mut seen_cands = HashSet::new();

            // 优先尝试上层继承的密码与外层 .txt 新线索
            for inh in inherited_passwords.iter() {
                let t = inh.trim();
                if !t.is_empty() && seen_cands.insert(t.to_string()) {
                    candidates.push(PasswordCandidate {
                        value: t.to_string(),
                        source_label: if depth > 0 {
                            "继承上层/外层线索".to_string()
                        } else {
                            "预设密码".to_string()
                        },
                        from_book: false,
                    });
                }
            }

            for c in build_password_chain(
                &layer.path,
                &inspection.comment.password_candidates,
                config.try_sidecar_txt,
                &book,
            ) {
                if seen_cands.insert(c.value.clone()) {
                    candidates.push(c);
                }
            }

            if candidates.is_empty() {
                return LayerResult::PasswordRequired("检测到加密压缩包，请输入解压密码".to_string());
            }

            let (probe_tx, mut probe_rx) = mpsc::unbounded_channel::<TaskProgressEvent>();
            let app_p = app.clone();
            let store_p = tasks_store.clone();
            let probe_drain = tokio::spawn(async move {
                while let Some(evt) = probe_rx.recv().await {
                    emit_progress(&app_p, &store_p, evt).await;
                }
            });

            let outcome = run_password_chain(
                &candidates,
                has_7z.as_deref(),
                tools.sevenzip_supports_mcp,
                has_unrar.as_deref(),
                config.rar_use_unrar,
                &effective_path,
                layer.format,
                layer.codepage,
                inspection.header_encrypted,
                inspection.probe_file.as_deref(),
                |cur, total, source| {
                    let _ = probe_tx.send(TaskProgressEvent {
                        id: task_id.to_string(),
                        status: TaskStatus::ProbingPassword,
                        progress: ((cur * 100) / total.max(1)).min(99) as u8,
                        speed_bps: 0,
                        current_file: None,
                        engine_used: None,
                        output_dir: None,
                        password_source: None,
                        message: Some(format!(
                            "{}试密 [{cur}/{total}]：{source}",
                            if depth > 0 {
                                format!("套娃第{depth}层 ")
                            } else {
                                String::new()
                            }
                        )),
                    });
                },
            )
            .await;

            drop(probe_tx);
            let _ = probe_drain.await;

            match outcome {
                ChainOutcome::Matched {
                    password,
                    source_label,
                    from_book,
                } => {
                    push_log(
                        app,
                        logs_store,
                        "success",
                        "试密",
                        format!(
                            "「{}」命中密码（来源：{}）",
                            layer
                                .path
                                .file_name()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_default(),
                            source_label
                        ),
                    )
                    .await;

                    if !inherited_passwords.contains(&password) {
                        inherited_passwords.insert(0, password.clone());
                    }
                    active_password = Some(password.clone());
                    active_password_source = Some(source_label.clone());

                    if from_book || config.auto_save_password {
                        if let Ok(updated_book) = record_password_hit(
                            paths,
                            &password,
                            &task_snapshot.file_name,
                            config.auto_save_password,
                        ) {
                            let _ = app.emit("passwords-updated", updated_book);
                        }
                    }

                    // 加密头解锁后补跑目录树、WizTree 与面包屑解析
                    if inspection.header_encrypted {
                        let sz_c = has_7z.clone();
                        let unrar_c = has_unrar.clone();
                        let eff_c = effective_path.clone();
                        let fmt = layer.format;
                        let supports_mcp = tools.sevenzip_supports_mcp;
                        let zip_cmt = layer.zip_eocd_comment.clone();
                        let pwd_c = password.clone();
                        let cp = layer.codepage;

                        if let Ok(unlocked_insp) = tokio::task::spawn_blocking(move || {
                            inspect_archive_tree(
                                sz_c.as_deref(),
                                supports_mcp,
                                unrar_c.as_deref(),
                                &eff_c,
                                fmt,
                                cp,
                                Some(&pwd_c),
                                zip_cmt.as_deref(),
                            )
                        })
                        .await
                        {
                            inspection = unlocked_insp.clone();
                            if depth == 0 {
                                let mut guard = tasks_store.lock().await;
                                if let Some(item) = guard.iter_mut().find(|t| t.id == task_id) {
                                    item.inspection = unlocked_insp;
                                    item.password = Some(password);
                                    item.password_source = Some(source_label);
                                    let _ = app.emit("task-updated", item.clone());
                                }
                            }
                        }
                    }
                }
                ChainOutcome::NotFound { tried_count } => {
                    return LayerResult::PasswordRequired(format!(
                        "已自动尝试 {tried_count} 个候选密码均未命中，请输入密码"
                    ));
                }
                ChainOutcome::ArchiveBroken(reason) => {
                    return LayerResult::Failed(reason);
                }
            }
        }

        // 5. 迷你 WizTree 过滤决策：若当前包为真套娃外壳，延后过滤至最内层生效；否则生成 UTF-8 @listfile.txt
        let mut listfile_path: Option<PathBuf> = None;
        let mut filtered_file_count: Option<usize> = None;

        let defer_filter_for_nested = config.smart_nested
            && depth < config.max_nested_depth
            && inspection.is_likely_nested_shell;

        if defer_filter_for_nested {
            push_log(
                app,
                logs_store,
                "info",
                "过滤",
                "检测到真套娃外壳，WizTree 类型过滤自动延后至最内层生效".to_string(),
            )
            .await;
        } else if !inspection.entries.is_empty() {
            if let Some(matched) = filter_entries_for_listfile(
                &inspection.entries,
                &task_snapshot.selected_categories,
                &task_snapshot.exclude_patterns,
            ) {
                if matched.is_empty() {
                    let empty_dir =
                        root_work_dir.join(format!("l{}_{}", depth, &uuid::Uuid::new_v4().to_string()[..4]));
                    let _ = fs::create_dir_all(&empty_dir);
                    push_log(
                        app,
                        logs_store,
                        "warn",
                        "过滤",
                        "WizTree 过滤规则未匹配任何文件，已跳过落盘".to_string(),
                    )
                    .await;
                    return LayerResult::Success {
                        leaf_dir: empty_dir,
                        engine_used: "Filtered (0)".to_string(),
                        password_used: active_password,
                        password_source: active_password_source,
                        virtual_mode,
                        renamed_source_paths,
                        nested_layers_unpacked: depth,
                        stopped_for_game_reason: None,
                        filtered_file_count: Some(0),
                    };
                }
                let lf = root_work_dir
                    .join(format!("lf_{}_{}.txt", depth, &uuid::Uuid::new_v4().to_string()[..4]));
                if let Ok(mut f) = fs::File::create(&lf) {
                    for p in &matched {
                        let _ = writeln!(f, "{p}");
                    }
                    filtered_file_count = Some(matched.len());
                    listfile_path = Some(lf);
                    push_log(
                        app,
                        logs_store,
                        "info",
                        "过滤",
                        format!(
                            "应用迷你 WizTree 过滤：仅解压 {}/{} 个选中文件（未勾选不落盘）",
                            matched.len(),
                            inspection.file_count
                        ),
                    )
                    .await;
                }
            }
        }

        // 6. 执行当前层解压（严格 FIFO mpsc 通道，绝不出现 100% 转圈竞态）
        let layer_out_dir =
            root_work_dir.join(format!("l{}_{}", depth, &uuid::Uuid::new_v4().to_string()[..4]));
        if let Err(e) = fs::create_dir_all(&layer_out_dir) {
            return LayerResult::Failed(format!("创建解压临时层目录失败: {e}"));
        }

        let started_at = Instant::now();
        let total_size = layer.file_size;

        let (prog_tx, mut prog_rx) = mpsc::unbounded_channel::<TaskProgressEvent>();
        let app_d = app.clone();
        let store_d = tasks_store.clone();
        let drain_handle = tokio::spawn(async move {
            while let Some(evt) = prog_rx.recv().await {
                emit_progress(&app_d, &store_d, evt).await;
            }
        });

        let layer_prefix = if depth > 0 {
            format!("套娃第 {depth} 层解压中...")
        } else {
            "正在解压...".to_string()
        };
        let _ = prog_tx.send(TaskProgressEvent {
            id: task_id.to_string(),
            status: TaskStatus::Extracting,
            progress: 0,
            speed_bps: 0,
            current_file: None,
            engine_used: None,
            output_dir: None,
            password_source: active_password_source.clone(),
            message: Some(layer_prefix),
        });

        let prefer_unrar = layer.format.is_rar() && config.rar_use_unrar;
        let lf_ref = listfile_path.as_deref();

        let outcome: ExtractOutcome = if prefer_unrar {
            if let Some(ref unrar_exe) = has_unrar {
                extract_with_unrar(
                    unrar_exe,
                    &effective_path,
                    &layer_out_dir,
                    active_password.as_deref(),
                    false,
                    lf_ref,
                    |upd| {
                        let speed = calc_speed(total_size, upd.percent, started_at);
                        let _ = prog_tx.send(TaskProgressEvent {
                            id: task_id.to_string(),
                            status: TaskStatus::Extracting,
                            progress: upd.percent,
                            speed_bps: speed,
                            current_file: upd.current_file,
                            engine_used: Some("UnRAR".to_string()),
                            output_dir: None,
                            password_source: active_password_source.clone(),
                            message: None,
                        });
                    },
                )
                .await
            } else {
                ExtractOutcome {
                    success: false,
                    error_kind: Some(ExtractErrorKind::ProcessFailed),
                    message: "未找到 UnRAR.exe".to_string(),
                    engine_used: "UnRAR".to_string(),
                }
            }
        } else if let Some(ref sz_exe) = has_7z {
            let primary = extract_with_7z(
                sz_exe,
                tools.sevenzip_supports_mcp,
                &effective_path,
                layer.format,
                &layer_out_dir,
                active_password.as_deref(),
                layer.codepage,
                lf_ref,
                |upd| {
                    let speed = calc_speed(total_size, upd.percent, started_at);
                    let _ = prog_tx.send(TaskProgressEvent {
                        id: task_id.to_string(),
                        status: TaskStatus::Extracting,
                        progress: upd.percent,
                        speed_bps: speed,
                        current_file: upd.current_file,
                        engine_used: Some("7z".to_string()),
                        output_dir: None,
                        password_source: active_password_source.clone(),
                        message: None,
                    });
                },
            )
            .await;

            if !primary.success
                && layer.format.is_rar()
                && primary.error_kind != Some(ExtractErrorKind::WrongPassword)
            {
                if let Some(ref unrar_exe) = has_unrar {
                    push_log(
                        app,
                        logs_store,
                        "warn",
                        "引擎",
                        "7z 解压 RAR 失败，自动切换 UnRAR fallback 重试".to_string(),
                    )
                    .await;
                    extract_with_unrar(
                        unrar_exe,
                        &effective_path,
                        &layer_out_dir,
                        active_password.as_deref(),
                        true,
                        lf_ref,
                        |upd| {
                            let speed = calc_speed(total_size, upd.percent, started_at);
                            let _ = prog_tx.send(TaskProgressEvent {
                                id: task_id.to_string(),
                                status: TaskStatus::Extracting,
                                progress: upd.percent,
                                speed_bps: speed,
                                current_file: upd.current_file,
                                engine_used: Some("UnRAR (Fallback)".to_string()),
                                output_dir: None,
                                password_source: active_password_source.clone(),
                                message: None,
                            });
                        },
                    )
                    .await
                } else {
                    primary
                }
            } else {
                primary
            }
        } else if layer.format.is_rar() {
            if let Some(ref unrar_exe) = has_unrar {
                extract_with_unrar(
                    unrar_exe,
                    &effective_path,
                    &layer_out_dir,
                    active_password.as_deref(),
                    true,
                    lf_ref,
                    |upd| {
                        let speed = calc_speed(total_size, upd.percent, started_at);
                        let _ = prog_tx.send(TaskProgressEvent {
                            id: task_id.to_string(),
                            status: TaskStatus::Extracting,
                            progress: upd.percent,
                            speed_bps: speed,
                            current_file: upd.current_file,
                            engine_used: Some("UnRAR".to_string()),
                            output_dir: None,
                            password_source: active_password_source.clone(),
                            message: None,
                        });
                    },
                )
                .await
            } else {
                ExtractOutcome {
                    success: false,
                    error_kind: Some(ExtractErrorKind::ProcessFailed),
                    message: "未检测到 7z.exe 或 UnRAR.exe".to_string(),
                    engine_used: "None".to_string(),
                }
            }
        } else {
            ExtractOutcome {
                success: false,
                error_kind: Some(ExtractErrorKind::ProcessFailed),
                message: "未检测到 7z.exe，请放入 tools/ 目录或安装 7-Zip".to_string(),
                engine_used: "None".to_string(),
            }
        };

        // 排空进度通道再继续后续流程（彻底避免状态覆盖竞态）
        drop(prog_tx);
        let _ = drain_handle.await;
        if let Some(lf) = listfile_path {
            let _ = fs::remove_file(lf);
        }
        if let Some(sl) = sliced_temp_file {
            let _ = fs::remove_file(sl);
        }
        drop(volume_guard);

        if !outcome.success {
            if outcome.error_kind == Some(ExtractErrorKind::WrongPassword) {
                return LayerResult::PasswordRequired(outcome.message);
            }
            return LayerResult::Failed(outcome.message);
        }

        // 7. 聪明套娃递归判定（仅扫描本次新产生的临时目录产物）
        let decision = tokio::task::spawn_blocking({
            let dir_c = layer_out_dir.clone();
            let fmt = layer.format;
            move || evaluate_nested_layer(&dir_c, fmt)
        })
        .await
        .unwrap_or(NestedDecision::LeafContent);

        match decision {
            NestedDecision::UnwrapTransparentTar(tar_path) => {
                push_log(
                    app,
                    logs_store,
                    "info",
                    "套娃",
                    "检测到组合归档 (.tar.*)，自动透明展开内层 .tar（不消耗套娃深度配额）"
                        .to_string(),
                )
                .await;
                let tar_size = fs::metadata(&tar_path).map(|m| m.len()).unwrap_or(0);
                let next_layer = LayerInput {
                    path: tar_path,
                    format: ArchiveFormat::Tar,
                    embedded_payload: None,
                    volume_group: None,
                    codepage: layer.codepage,
                    initial_inspection: None,
                    zip_eocd_comment: None,
                    file_size: tar_size,
                    explicit_password: None,
                    explicit_password_source: None,
                };
                execute_layer_recursive(
                    app,
                    paths,
                    tasks_store,
                    logs_store,
                    task_id,
                    task_snapshot,
                    tools,
                    config,
                    root_work_dir,
                    next_layer,
                    depth, // 组合 .tar.* 不增加 depth
                    ancestors,
                    inherited_passwords,
                )
                .await
            }
            NestedDecision::AutoRecurse {
                archives,
                extra_txt_passwords,
            } if config.smart_nested && depth < config.max_nested_depth => {
                // 将外层新解出的 .txt 线索追加到继承密码列表
                for p in extra_txt_passwords {
                    if !inherited_passwords.contains(&p) {
                        inherited_passwords.push(p);
                    }
                }
                if let Some(stem) = layer.path.file_stem().and_then(|s| s.to_str()) {
                    let s = stem.to_string();
                    if !inherited_passwords.contains(&s) {
                        inherited_passwords.push(s);
                    }
                }

                push_log(
                    app,
                    logs_store,
                    "info",
                    "套娃",
                    format!(
                        "聪明套娃第 {} 层：识别到 {} 个内层压缩包，自动继续递归解压",
                        depth + 1,
                        archives.len()
                    ),
                )
                .await;

                // 单个内层包直接递归；多个内层子包依次解出并汇总到统一 leaf 目录
                let aggregate_dir = if archives.len() > 1 {
                    let d = root_work_dir
                        .join(format!("agg_{}_{}", depth + 1, &uuid::Uuid::new_v4().to_string()[..4]));
                    let _ = fs::create_dir_all(&d);
                    Some(d)
                } else {
                    None
                };

                let mut last_engine = outcome.engine_used.clone();
                let mut last_pwd = active_password.clone();
                let mut last_pwd_src = active_password_source.clone();
                let mut max_nested = depth + 1;
                let mut stop_reason_any = None;
                let mut total_filtered: Option<usize> = None;
                let mut used_agg_names: HashSet<String> = HashSet::new();

                // 套娃内层同样尊重用户显式指定的编码模式（非 auto 时覆盖自动识别）
                let forced_encoding_mode = if task_snapshot.encoding_override != "inherit" {
                    task_snapshot.encoding_override.as_str()
                } else {
                    config.encoding_mode.as_str()
                };

                for inner in archives {
                    let inner_range = inner.embedded_payload.map(|p| (p.start, p.end));
                    let inner_enc = if inner.format.is_zip() {
                        detect_zip_encoding_range(&inner.path, config.prefer_cp932, inner_range).ok()
                    } else {
                        None
                    };
                    let inner_cp = if matches!(inner.format, ArchiveFormat::Zip | ArchiveFormat::Tar) {
                        if forced_encoding_mode == "auto" {
                            inner_enc.as_ref().and_then(|e| e.codepage)
                        } else {
                            codepage_for_mode(forced_encoding_mode)
                        }
                    } else {
                        None
                    };
                    let inner_cmt = inner_enc.and_then(|e| e.comment_preview);

                    let next_layer = LayerInput {
                        path: inner.path.clone(),
                        format: inner.format,
                        embedded_payload: inner.embedded_payload,
                        volume_group: inner.volume_group.clone(),
                        codepage: inner_cp,
                        initial_inspection: None,
                        zip_eocd_comment: inner_cmt,
                        file_size: inner.file_size,
                        explicit_password: None,
                        explicit_password_source: None,
                    };

                    let sub_res = execute_layer_recursive(
                        app,
                        paths,
                        tasks_store,
                        logs_store,
                        task_id,
                        task_snapshot,
                        tools,
                        config,
                        root_work_dir,
                        next_layer,
                        depth + 1,
                        ancestors,
                        inherited_passwords,
                    )
                    .await;

                    match sub_res {
                        LayerResult::Success {
                            leaf_dir,
                            engine_used,
                            password_used,
                            password_source,
                            nested_layers_unpacked,
                            stopped_for_game_reason,
                            filtered_file_count,
                            ..
                        } => {
                            last_engine = engine_used;
                            if password_used.is_some() {
                                last_pwd = password_used;
                                last_pwd_src = password_source;
                            }
                            max_nested = max_nested.max(nested_layers_unpacked);
                            if stopped_for_game_reason.is_some() {
                                stop_reason_any = stopped_for_game_reason;
                            }
                            if let Some(fc) = filtered_file_count {
                                total_filtered = Some(total_filtered.unwrap_or(0) + fc);
                            }

                            if let Some(ref agg) = aggregate_dir {
                                let base_sub = sanitize_windows_component(
                                    inner
                                        .path
                                        .file_stem()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("part"),
                                );
                                let mut sub_name = base_sub.clone();
                                let mut seq = 2usize;
                                while !used_agg_names.insert(sub_name.to_ascii_lowercase()) {
                                    sub_name = format!("{base_sub}_{seq}");
                                    seq += 1;
                                }
                                let sub_dst = agg.join(sub_name);
                                if let Err(e) =
                                    finalize_extracted_output(&leaf_dir, &sub_dst, false, 1, "sub")
                                {
                                    return LayerResult::Failed(format!(
                                        "汇总套娃子包输出失败: {e}"
                                    ));
                                }
                            } else {
                                return LayerResult::Success {
                                    leaf_dir,
                                    engine_used: last_engine,
                                    password_used: last_pwd,
                                    password_source: last_pwd_src,
                                    virtual_mode,
                                    renamed_source_paths,
                                    nested_layers_unpacked: max_nested,
                                    stopped_for_game_reason: stop_reason_any,
                                    filtered_file_count: total_filtered,
                                };
                            }
                        }
                        other => return other,
                    }
                }

                LayerResult::Success {
                    leaf_dir: aggregate_dir.unwrap_or(layer_out_dir),
                    engine_used: last_engine,
                    password_used: last_pwd,
                    password_source: last_pwd_src,
                    virtual_mode,
                    renamed_source_paths,
                    nested_layers_unpacked: max_nested,
                    stopped_for_game_reason: stop_reason_any,
                    filtered_file_count: total_filtered,
                }
            }
            NestedDecision::StopWithInnerArchives { reason, .. } => LayerResult::Success {
                leaf_dir: layer_out_dir,
                engine_used: outcome.engine_used,
                password_used: active_password,
                password_source: active_password_source,
                virtual_mode,
                renamed_source_paths,
                nested_layers_unpacked: depth,
                stopped_for_game_reason: Some(reason),
                filtered_file_count,
            },
            _ => LayerResult::Success {
                leaf_dir: layer_out_dir,
                engine_used: outcome.engine_used,
                password_used: active_password,
                password_source: active_password_source,
                virtual_mode,
                renamed_source_paths,
                nested_layers_unpacked: depth,
                stopped_for_game_reason: None,
                filtered_file_count,
            },
        }
    })
}

/// 将伪装媒体文件内的真实压缩包区间 `[start, end)` 以 4MB 缓冲高速流式切片输出
fn slice_file_range(src: &Path, dst: &Path, start: u64, end: u64) -> Result<(), String> {
    if end <= start {
        return Err("无效的嵌入压缩包区间".to_string());
    }
    let mut reader = fs::File::open(src)
        .map_err(|e| format!("打开伪装源文件失败 ({}): {e}", src.display()))?;
    reader
        .seek(SeekFrom::Start(start))
        .map_err(|e| format!("定位嵌入压缩包偏移失败: {e}"))?;

    let mut writer = fs::File::create(dst)
        .map_err(|e| format!("创建临时剥壳文件失败 ({}): {e}", dst.display()))?;

    let mut remaining = end - start;
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf.len());
        let n = reader
            .read(&mut buf[..to_read])
            .map_err(|e| format!("读取嵌入压缩包失败: {e}"))?;
        if n == 0 {
            break;
        }
        writer
            .write_all(&buf[..n])
            .map_err(|e| format!("写入临时剥壳文件失败: {e}"))?;
        remaining -= n as u64;
    }
    writer
        .flush()
        .map_err(|e| format!("刷盘临时剥壳文件失败: {e}"))?;
    Ok(())
}
