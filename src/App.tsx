import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open } from "@tauri-apps/plugin-dialog";
import {
  BookKey,
  BookmarkPlus,
  CheckCircle2,
  Clipboard,
  Copy,
  Eraser,
  FolderOpen,
  FolderPlus,
  HardDrive,
  KeyRound,
  Layers,
  PanelRight,
  Play,
  Plus,
  RefreshCw,
  Scissors,
  Settings2,
  SlidersHorizontal,
  Terminal,
  Trash2,
  TriangleAlert,
  Wrench,
} from "lucide-react";
import { CommentPanel } from "./components/CommentPanel";
import { ContextMenu, ContextMenuItem, ContextMenuState } from "./components/ContextMenu";
import { LogDrawer } from "./components/LogDrawer";
import { PasswordBookModal } from "./components/PasswordBookModal";
import { QueueTable } from "./components/QueueTable";
import { VolumeReorderModal } from "./components/VolumeReorderModal";
import {
  AppConfig,
  AppLogEntry,
  AppPaths,
  BootstrapPayload,
  FilterPreset,
  PasswordEntry,
  QueueTask,
  TaskProgressEvent,
  ToolStatus,
} from "./types";

export function App() {
  const [paths, setPaths] = useState<AppPaths | null>(null);
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [tools, setTools] = useState<ToolStatus | null>(null);
  const [tasks, setTasks] = useState<QueueTask[]>([]);
  const [passwords, setPasswords] = useState<PasswordEntry[]>([]);
  const [presets, setPresets] = useState<FilterPreset[]>([]);
  const [logs, setLogs] = useState<AppLogEntry[]>([]);
  const [selectedTaskId, setSelectedTaskId] = useState<string | null>(null);
  const [volumeModalTaskId, setVolumeModalTaskId] = useState<string | null>(null);
  const [showPasswordBook, setShowPasswordBook] = useState(false);
  const [showLogs, setShowLogs] = useState(false);
  const [showInspector, setShowInspector] = useState(false);
  const [isDragging, setIsDragging] = useState(false);
  const [showSettings, setShowSettings] = useState(false);
  const [menu, setMenu] = useState<ContextMenuState | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const toastTimerRef = useRef<number | null>(null);
  const configRef = useRef<AppConfig | null>(null);
  const configSaveTimerRef = useRef<number | null>(null);

  useEffect(() => {
    configRef.current = config;
  }, [config]);

  useEffect(() => {
    return () => {
      if (toastTimerRef.current !== null) {
        window.clearTimeout(toastTimerRef.current);
      }
      if (configSaveTimerRef.current !== null) {
        window.clearTimeout(configSaveTimerRef.current);
      }
    };
  }, []);

  const showToast = useCallback((msg: string) => {
    if (toastTimerRef.current !== null) {
      window.clearTimeout(toastTimerRef.current);
    }
    setToast(msg);
    toastTimerRef.current = window.setTimeout(() => {
      toastTimerRef.current = null;
      setToast(null);
    }, 2800);
  }, []);

  const addPaths = useCallback(
    async (inputPaths: string[]) => {
      if (inputPaths.length === 0) return;
      try {
        const added = await invoke<QueueTask[]>("add_paths_to_queue", { inputPaths });
        if (added.length > 0) {
          setTasks((prev) => [...prev, ...added]);
          setSelectedTaskId((curr) => curr ?? added[0].id);
          const lowConf = added.find((t) => t.volumeGroup?.confidence === "low");
          if (lowConf) {
            showToast(`已加入 ${added.length} 项（检测到低置信度乱名分卷，可点分卷标签核对顺序）`);
          } else {
            showToast(`已扫描加入 ${added.length} 个压缩包`);
          }
        } else {
          showToast("未发现新的可解压压缩包");
        }
      } catch (err) {
        showToast(`扫描失败: ${String(err)}`);
      }
    },
    [showToast]
  );

  // 初始化引导数据（同时消费冷启动 CLI 传入的路径，避免 600ms 定时竞态丢包）
  useEffect(() => {
    invoke<BootstrapPayload>("get_bootstrap")
      .then((payload) => {
        setPaths(payload.paths);
        setConfig(payload.config);
        setTools(payload.tools);
        setTasks(payload.tasks);
        setPasswords(payload.passwords);
        setPresets(payload.presets);
        setLogs(payload.logs);
        if (payload.pendingCliPaths && payload.pendingCliPaths.length > 0) {
          void addPaths(payload.pendingCliPaths);
        }
      })
      .catch((err) => showToast(`初始化失败: ${String(err)}`));
  }, [addPaths, showToast]);

  // 监听后端实时进度、任务元数据更新、密码本与运行日志流
  useEffect(() => {
    const unlistenProgress = listen<TaskProgressEvent>("task-progress", (event) => {
      const p = event.payload;
      setTasks((prev) =>
        prev.map((item) =>
          item.id === p.id
            ? {
                ...item,
                status: p.status,
                progress: p.progress,
                speedBps: p.speedBps,
                currentFile:
                  p.status === "extracting"
                    ? (p.currentFile ?? item.currentFile)
                    : null,
                engineUsed: p.engineUsed ?? item.engineUsed,
                outputDir: p.outputDir ?? item.outputDir,
                passwordSource: p.passwordSource ?? item.passwordSource,
                message: p.message ?? item.message,
              }
            : item
        )
      );
    });

    const unlistenTaskUpdated = listen<QueueTask>("task-updated", (event) => {
      const updated = event.payload;
      setTasks((prev) => prev.map((t) => (t.id === updated.id ? updated : t)));
    });

    const unlistenPasswords = listen<PasswordEntry[]>("passwords-updated", (event) => {
      setPasswords(event.payload);
    });

    const unlistenLogs = listen<AppLogEntry>("app-log", (event) => {
      setLogs((prev) => {
        const next = [...prev, event.payload];
        return next.length > 500 ? next.slice(next.length - 500) : next;
      });
    });

    const unlistenCli = listen<string[]>("cli-open-paths", (event) => {
      void addPaths(event.payload);
    });

    return () => {
      void unlistenProgress.then((fn) => fn());
      void unlistenTaskUpdated.then((fn) => fn());
      void unlistenPasswords.then((fn) => fn());
      void unlistenLogs.then((fn) => fn());
      void unlistenCli.then((fn) => fn());
    };
  }, [addPaths]);

  // Tauri v2 原生文件拖放事件
  useEffect(() => {
    const unlistenPromise = getCurrentWebview().onDragDropEvent((event) => {
      if (event.payload.type === "enter" || event.payload.type === "over") {
        setIsDragging(true);
      } else if (event.payload.type === "leave") {
        setIsDragging(false);
      } else if (event.payload.type === "drop") {
        setIsDragging(false);
        void addPaths(event.payload.paths);
      }
    });

    return () => {
      void unlistenPromise.then((fn) => fn());
    };
  }, [addPaths]);

  // 输入框通用自定义右键菜单
  useEffect(() => {
    const handleGlobalContextMenu = (e: MouseEvent) => {
      e.preventDefault();
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement)
      ) {
        const isEditable = !target.readOnly && !target.disabled;
        const hasSelection =
          target.selectionStart !== null &&
          target.selectionEnd !== null &&
          target.selectionEnd > target.selectionStart;

        const replaceSelection = (replacement: string) => {
          const start = target.selectionStart ?? target.value.length;
          const end = target.selectionEnd ?? target.value.length;
          const next = target.value.slice(0, start) + replacement + target.value.slice(end);
          const nativeSetter = Object.getOwnPropertyDescriptor(
            target instanceof HTMLTextAreaElement
              ? HTMLTextAreaElement.prototype
              : HTMLInputElement.prototype,
            "value"
          )?.set;
          nativeSetter?.call(target, next);
          target.dispatchEvent(new Event("input", { bubbles: true }));
          target.setSelectionRange(start + replacement.length, start + replacement.length);
        };

        const items: ContextMenuItem[] = [
          {
            id: "cut",
            label: "剪切",
            icon: <Scissors className="h-3.5 w-3.5" />,
            shortcut: "Ctrl+X",
            disabled: !hasSelection || !isEditable,
            onClick: () => {
              const selected = target.value.slice(
                target.selectionStart ?? 0,
                target.selectionEnd ?? 0
              );
              void navigator.clipboard.writeText(selected);
              replaceSelection("");
            },
          },
          {
            id: "copy",
            label: "复制",
            icon: <Copy className="h-3.5 w-3.5" />,
            shortcut: "Ctrl+C",
            disabled: !hasSelection,
            onClick: () => {
              const selected = target.value.slice(
                target.selectionStart ?? 0,
                target.selectionEnd ?? 0
              );
              void navigator.clipboard.writeText(selected);
            },
          },
          {
            id: "paste",
            label: "粘贴",
            icon: <Clipboard className="h-3.5 w-3.5" />,
            shortcut: "Ctrl+V",
            disabled: !isEditable,
            onClick: async () => {
              try {
                const text = await navigator.clipboard.readText();
                replaceSelection(text);
              } catch {
                showToast("读取剪贴板失败");
              }
            },
          },
          {
            id: "select-all",
            label: "全选",
            shortcut: "Ctrl+A",
            separatorBefore: true,
            onClick: () => {
              target.focus();
              target.select();
            },
          },
        ];

        setMenu({ x: e.clientX, y: e.clientY, items });
      }
    };

    window.addEventListener("contextmenu", handleGlobalContextMenu);
    return () => window.removeEventListener("contextmenu", handleGlobalContextMenu);
  }, [showToast]);

  const patchConfig = useCallback(
    (partial: Partial<AppConfig>) => {
      const base = configRef.current;
      if (!base) return;
      const next = { ...base, ...partial };
      configRef.current = next;
      setConfig(next);

      // 合并短时间内的连续配置变更（如拖动并发/深度滑块），避免并发写 config.json
      if (configSaveTimerRef.current !== null) {
        window.clearTimeout(configSaveTimerRef.current);
      }
      configSaveTimerRef.current = window.setTimeout(() => {
        configSaveTimerRef.current = null;
        const latest = configRef.current;
        if (!latest) return;
        invoke<AppConfig>("update_config", { newConfig: latest })
          .then((saved) => {
            // 仅当期间未再产生新修改时才回写，防止慢响应覆盖最新拖动值
            if (configRef.current === latest) {
              configRef.current = saved;
              setConfig(saved);
            }
          })
          .catch((err) => showToast(`保存配置失败: ${String(err)}`));
      }, 160);
    },
    [showToast]
  );

  const applyGlobalBatch = useCallback(
    async (patch: { defaultFlatten?: boolean; defaultPresetId?: string }) => {
      try {
        const [savedCfg, updatedTasks] = await invoke<[AppConfig, QueueTask[]]>(
          "apply_global_batch_options",
          {
            defaultFlatten: patch.defaultFlatten ?? null,
            defaultPresetId: patch.defaultPresetId ?? null,
          }
        );
        setConfig(savedCfg);
        setTasks(updatedTasks);
      } catch (err) {
        showToast(`更新全局选项失败: ${String(err)}`);
      }
    },
    [showToast]
  );

  const handleRefreshTools = useCallback(async () => {
    try {
      const detected = await invoke<ToolStatus>("refresh_tools");
      setTools(detected);
      showToast("已重新探测 7z / UnRAR 引擎");
    } catch (err) {
      showToast(`探测失败: ${String(err)}`);
    }
  }, [showToast]);

  const handlePickFiles = useCallback(async () => {
    const selected = await open({ multiple: true, directory: false });
    if (!selected) return;
    const list = Array.isArray(selected) ? selected : [selected];
    await addPaths(list);
  }, [addPaths]);

  const handlePickFolder = useCallback(async () => {
    const selected = await open({ multiple: true, directory: true });
    if (!selected) return;
    const list = Array.isArray(selected) ? selected : [selected];
    await addPaths(list);
  }, [addPaths]);

  const handlePickCustomOutput = useCallback(async () => {
    const selected = await open({ multiple: false, directory: true });
    if (typeof selected === "string") {
      patchConfig({ outputMode: "custom_dir", customOutputDir: selected });
    }
  }, [patchConfig]);

  const handleStartExtraction = useCallback(
    async (taskIds?: string[]) => {
      try {
        const started = await invoke<number>("start_extraction", {
          taskIds: taskIds ?? null,
        });
        if (started === 0) {
          showToast("没有可启动的待解压任务");
        }
      } catch (err) {
        showToast(`启动解压失败: ${String(err)}`);
      }
    },
    [showToast]
  );

  const handleRemoveTask = useCallback(async (taskId: string) => {
    await invoke("remove_task", { taskId });
    setTasks((prev) => prev.filter((t) => t.id !== taskId));
    setSelectedTaskId((curr) => (curr === taskId ? null : curr));
  }, []);

  const handleClearCompleted = useCallback(async () => {
    const remaining = await invoke<QueueTask[]>("clear_completed_tasks");
    setTasks(remaining);
  }, []);

  const handleClearAll = useCallback(async () => {
    const remaining = await invoke<QueueTask[]>("clear_all_tasks");
    setTasks(remaining);
    setSelectedTaskId((curr) =>
      remaining.some((t) => t.id === curr) ? curr : null
    );
    showToast(
      remaining.length > 0
        ? `已清空非运行中任务（保留 ${remaining.length} 个正在解压的任务）`
        : "已清空队列列表"
    );
  }, [showToast]);

  const handleClearLogs = useCallback(async () => {
    await invoke("clear_logs");
    setLogs([]);
  }, []);

  const handleRedetectEncoding = useCallback(
    async (taskId: string) => {
      try {
        const updated = await invoke<QueueTask>("redetect_task_encoding", {
          taskId,
          preferCp932: config?.preferCp932 ?? true,
        });
        setTasks((prev) => prev.map((t) => (t.id === updated.id ? updated : t)));
        showToast(`已重新识码: ${updated.encodingDetection.displayLabel}`);
      } catch (err) {
        showToast(`重新识码失败: ${String(err)}`);
      }
    },
    [config?.preferCp932, showToast]
  );

  const handleReinspectTask = useCallback(
    async (taskId: string) => {
      try {
        const updated = await invoke<QueueTask>("inspect_task_now", { taskId });
        setTasks((prev) => prev.map((t) => (t.id === updated.id ? updated : t)));
        showToast("已刷新压缩包目录树、WizTree 与注释");
      } catch (err) {
        showToast(`刷新失败: ${String(err)}`);
      }
    },
    [showToast]
  );

  const handleChangeEncoding = useCallback(
    async (taskId: string, encodingOverride: string) => {
      try {
        const updated = await invoke<QueueTask>("set_task_encoding_override", {
          taskId,
          encodingOverride,
        });
        setTasks((prev) => prev.map((t) => (t.id === updated.id ? updated : t)));
      } catch (err) {
        showToast(`设置编码失败: ${String(err)}`);
      }
    },
    [showToast]
  );

  const handleUpdateTaskOptions = useCallback(
    async (
      taskId: string,
      patch: {
        selectedCategories?: string[];
        excludePatterns?: string[];
        activePresetId?: string;
        flattenOutput?: boolean;
        customOutputName?: string | null;
      }
    ) => {
      try {
        const updated = await invoke<QueueTask>("update_task_options", {
          taskId,
          selectedCategories: patch.selectedCategories ?? null,
          excludePatterns: patch.excludePatterns ?? null,
          activePresetId: patch.activePresetId ?? null,
          flattenOutput: patch.flattenOutput ?? null,
          customOutputName:
            patch.customOutputName !== undefined ? (patch.customOutputName ?? "") : null,
        });
        setTasks((prev) => prev.map((t) => (t.id === updated.id ? updated : t)));
      } catch (err) {
        showToast(`更新任务选项失败: ${String(err)}`);
      }
    },
    [showToast]
  );

  const handleSavePreset = useCallback(
    async (preset: FilterPreset) => {
      try {
        const updated = await invoke<FilterPreset[]>("save_filter_preset", { preset });
        setPresets(updated);
        showToast(`已保存过滤预设「${preset.name}」`);
      } catch (err) {
        showToast(`保存预设失败: ${String(err)}`);
      }
    },
    [showToast]
  );

  const handleDeletePreset = useCallback(
    async (presetId: string) => {
      try {
        const updated = await invoke<FilterPreset[]>("delete_filter_preset", { presetId });
        setPresets(updated);
      } catch (err) {
        showToast(`删除预设失败: ${String(err)}`);
      }
    },
    [showToast]
  );

  const handleSubmitPassword = useCallback(
    async (taskId: string, password: string) => {
      try {
        const updated = await invoke<QueueTask>("set_task_password", { taskId, password });
        setTasks((prev) => prev.map((t) => (t.id === updated.id ? updated : t)));
        await handleStartExtraction([taskId]);
      } catch (err) {
        showToast(`设置密码失败: ${String(err)}`);
      }
    },
    [handleStartExtraction, showToast]
  );

  const handleSaveVolumes = useCallback(
    async (
      taskId: string,
      orderedPaths: string[],
      fallbackStrategy: string,
      extractImmediately: boolean
    ) => {
      try {
        const updated = await invoke<QueueTask>("update_task_volumes", {
          taskId,
          orderedPaths,
          fallbackStrategy,
        });
        setTasks((prev) => prev.map((t) => (t.id === updated.id ? updated : t)));
        setVolumeModalTaskId(null);
        showToast("已更新分卷顺序");
        if (extractImmediately) {
          await handleStartExtraction([taskId]);
        }
      } catch (err) {
        showToast(`更新分卷失败: ${String(err)}`);
      }
    },
    [handleStartExtraction, showToast]
  );

  const handleAddPasswordToBook = useCallback(
    async (password: string, note: string) => {
      try {
        const updated = await invoke<PasswordEntry[]>("add_password_entry", { password, note });
        setPasswords(updated);
        showToast(`已将密码「${password}」加入本地密码本`);
      } catch (err) {
        showToast(`添加密码失败: ${String(err)}`);
      }
    },
    [showToast]
  );

  const handleRemovePasswordFromBook = useCallback(
    async (password: string) => {
      try {
        const updated = await invoke<PasswordEntry[]>("remove_password_entry", { password });
        setPasswords(updated);
      } catch (err) {
        showToast(`删除失败: ${String(err)}`);
      }
    },
    [showToast]
  );

  const handleBulkImportPasswords = useCallback(
    async (rawText: string) => {
      try {
        const [updated, count] = await invoke<[PasswordEntry[], number]>(
          "import_passwords_bulk",
          { rawText }
        );
        setPasswords(updated);
        showToast(`批量导入完成，新增 ${count} 条密码`);
      } catch (err) {
        showToast(`导入失败: ${String(err)}`);
      }
    },
    [showToast]
  );

  const handleOpenFolder = useCallback(
    async (targetPath: string) => {
      try {
        await invoke("open_in_explorer", { targetPath });
      } catch (err) {
        showToast(`打开目录失败: ${String(err)}`);
      }
    },
    [showToast]
  );

  const handleCopyText = useCallback(
    (text: string, label = "已复制到剪贴板") => {
      void navigator.clipboard.writeText(text);
      showToast(label);
    },
    [showToast]
  );

  const handleRowContextMenu = useCallback(
    (e: React.MouseEvent, task: QueueTask) => {
      e.preventDefault();
      e.stopPropagation();
      const isBusy = task.status === "extracting" || task.status === "probing_password";

      const items: ContextMenuItem[] = [
        {
          id: "extract",
          label: "立即解压",
          icon: <Play className="h-3.5 w-3.5" />,
          disabled: isBusy || task.status === "queued",
          onClick: () => void handleStartExtraction([task.id]),
        },
        {
          id: "redetect",
          label: "重新识别编码",
          icon: <RefreshCw className="h-3.5 w-3.5" />,
          disabled: task.format !== "zip",
          onClick: () => void handleRedetectEncoding(task.id),
        },
        {
          id: "volumes",
          label: "查看或排序分卷",
          icon: <Layers className="h-3.5 w-3.5" />,
          disabled: isBusy,
          onClick: () => setVolumeModalTaskId(task.id),
        },
        {
          id: "open-src",
          label: "打开所在目录",
          icon: <FolderOpen className="h-3.5 w-3.5" />,
          separatorBefore: true,
          onClick: () => void handleOpenFolder(task.path),
        },
        ...(task.outputDir
          ? [
              {
                id: "open-out",
                label: "打开输出目录",
                icon: <FolderOpen className="h-3.5 w-3.5" />,
                onClick: () => void handleOpenFolder(task.outputDir!),
              },
            ]
          : []),
        {
          id: "copy-path",
          label: "复制完整路径",
          icon: <Copy className="h-3.5 w-3.5" />,
          onClick: () => handleCopyText(task.path, "已复制文件路径"),
        },
        {
          id: "remove",
          label: "从队列移除",
          icon: <Trash2 className="h-3.5 w-3.5" />,
          danger: true,
          separatorBefore: true,
          disabled: isBusy,
          onClick: () => void handleRemoveTask(task.id),
        },
      ];

      setMenu({ x: e.clientX, y: e.clientY, items });
    },
    [
      handleCopyText,
      handleOpenFolder,
      handleRedetectEncoding,
      handleRemoveTask,
      handleStartExtraction,
    ]
  );

  const handleCommentContextMenu = useCallback(
    (e: React.MouseEvent, task: QueueTask) => {
      e.preventDefault();
      e.stopPropagation();
      const selection = window.getSelection()?.toString().trim() ?? "";

      const items: ContextMenuItem[] = [
        {
          id: "copy-sel",
          label: "复制选中文本",
          icon: <Copy className="h-3.5 w-3.5" />,
          disabled: !selection,
          onClick: () => handleCopyText(selection, "已复制选中文本"),
        },
        {
          id: "use-as-pwd",
          label: selection ? `作为密码尝试「${selection.slice(0, 14)}」` : "作为密码尝试",
          icon: <KeyRound className="h-3.5 w-3.5" />,
          disabled: !selection,
          separatorBefore: true,
          onClick: () => void handleSubmitPassword(task.id, selection),
        },
        {
          id: "add-to-book",
          label: "加入本地密码本",
          icon: <BookmarkPlus className="h-3.5 w-3.5" />,
          disabled: !selection,
          onClick: () => void handleAddPasswordToBook(selection, task.fileName),
        },
      ];

      setMenu({ x: e.clientX, y: e.clientY, items });
    },
    [handleAddPasswordToBook, handleCopyText, handleSubmitPassword]
  );

  const selectedTask = useMemo(
    () => tasks.find((t) => t.id === selectedTaskId) ?? null,
    [tasks, selectedTaskId]
  );

  const volumeModalTask = useMemo(
    () => tasks.find((t) => t.id === volumeModalTaskId) ?? null,
    [tasks, volumeModalTaskId]
  );

  const stats = useMemo(() => {
    const done = tasks.filter((t) => t.status === "done").length;
    const running = tasks.filter(
      (t) =>
        t.status === "queued" ||
        t.status === "extracting" ||
        t.status === "probing_password"
    ).length;
    const pending = tasks.filter((t) =>
      [
        "pending",
        "password_required",
        "volume_fallback_required",
        "error",
      ].includes(t.status)
    ).length;
    const warnOrErrLogs = logs.filter((l) => l.level === "error" || l.level === "warn").length;
    return { total: tasks.length, done, running, pending, warnOrErrLogs };
  }, [tasks, logs]);

  return (
    <div className="relative flex h-screen w-screen flex-col bg-slate-950 text-slate-100">
      {/* 顶部工具栏 */}
      <header className="flex shrink-0 items-center justify-between border-b border-slate-800/80 bg-slate-900/70 px-4 py-2.5 backdrop-blur">
        <div className="flex items-center gap-2.5">
          <div className="flex h-7 w-7 items-center justify-center rounded-lg bg-gradient-to-br from-indigo-500 to-sky-500 text-xs font-bold text-white shadow">
            SE
          </div>
          <h1 className="text-sm font-semibold tracking-tight text-white">SmartExtractor</h1>
        </div>

        <div className="flex items-center gap-1.5">
          <button
            type="button"
            onClick={() => void handlePickFiles()}
            className="inline-flex items-center gap-1.5 rounded-lg border border-slate-700/80 bg-slate-800/80 px-2.5 py-1.5 text-xs font-medium text-slate-200 transition hover:bg-slate-700"
          >
            <Plus className="h-3.5 w-3.5" />
            添加文件
          </button>
          <button
            type="button"
            onClick={() => void handlePickFolder()}
            className="inline-flex items-center gap-1.5 rounded-lg border border-slate-700/80 bg-slate-800/80 px-2.5 py-1.5 text-xs font-medium text-slate-200 transition hover:bg-slate-700"
          >
            <FolderPlus className="h-3.5 w-3.5" />
            文件夹
          </button>
          <button
            type="button"
            disabled={stats.pending === 0}
            onClick={() => void handleStartExtraction()}
            className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-3 py-1.5 text-xs font-medium text-white shadow-sm transition hover:bg-indigo-500 disabled:cursor-not-allowed disabled:opacity-40"
          >
            <Play className="h-3.5 w-3.5" />
            全部解压 {stats.pending > 0 ? `(${stats.pending})` : ""}
          </button>
          {stats.done > 0 && (
            <button
              type="button"
              onClick={() => void handleClearCompleted()}
              className="rounded-lg border border-slate-800 px-2.5 py-1.5 text-xs text-slate-400 transition hover:bg-slate-800 hover:text-slate-200"
            >
              清已完成
            </button>
          )}
          <button
            type="button"
            disabled={stats.total === 0}
            onClick={() => void handleClearAll()}
            title="清空队列中所有非运行中任务"
            className="inline-flex items-center gap-1 rounded-lg border border-slate-800 px-2.5 py-1.5 text-xs text-slate-400 transition hover:border-rose-500/40 hover:bg-rose-500/15 hover:text-rose-300 disabled:cursor-not-allowed disabled:opacity-35"
          >
            <Eraser className="h-3.5 w-3.5" />
            清空列表
          </button>
          <button
            type="button"
            onClick={() => setShowPasswordBook(true)}
            className="inline-flex items-center gap-1 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-1.5 text-xs text-amber-200 transition hover:bg-amber-500/20"
          >
            <BookKey className="h-3.5 w-3.5" />
            密码本 ({passwords.length})
          </button>
          <button
            type="button"
            onClick={() => setShowLogs((v) => !v)}
            className={`relative inline-flex items-center gap-1 rounded-lg border px-2.5 py-1.5 text-xs transition ${
              showLogs
                ? "border-sky-500/60 bg-sky-500/20 text-sky-200"
                : "border-slate-800 bg-slate-900 text-slate-300 hover:bg-slate-800"
            }`}
          >
            <Terminal className="h-3.5 w-3.5" />
            日志
            {stats.warnOrErrLogs > 0 && (
              <span className="rounded-full bg-amber-500/25 px-1 font-mono text-[10px] text-amber-300">
                {stats.warnOrErrLogs}
              </span>
            )}
          </button>
          <button
            type="button"
            onClick={() => setShowInspector((v) => !v)}
            title="展开或收起右侧注释与单包高级详情面板"
            className={`relative inline-flex items-center gap-1 rounded-lg border px-2.5 py-1.5 text-xs transition ${
              showInspector
                ? "border-indigo-500/60 bg-indigo-500/20 text-indigo-200"
                : "border-slate-800 bg-slate-900 text-slate-300 hover:bg-slate-800"
            }`}
          >
            <PanelRight className="h-3.5 w-3.5" />
            详情
            {selectedTask &&
              selectedTask.inspection.comment.passwordCandidates.length > 0 &&
              !showInspector && (
                <span className="h-1.5 w-1.5 rounded-full bg-amber-400" />
              )}
          </button>
          <button
            type="button"
            onClick={() => setShowSettings((v) => !v)}
            className={`inline-flex items-center gap-1 rounded-lg border px-2.5 py-1.5 text-xs transition ${
              showSettings
                ? "border-indigo-500/60 bg-indigo-500/20 text-indigo-200"
                : "border-slate-800 bg-slate-900 text-slate-300 hover:bg-slate-800"
            }`}
          >
            <Settings2 className="h-3.5 w-3.5" />
            设置
          </button>
        </div>
      </header>

      {/* 全局快捷控制条 */}
      {config && (
        <div className="flex shrink-0 flex-wrap items-center justify-between gap-3 border-b border-slate-800/70 bg-slate-900/35 px-4 py-2 text-xs">
          <div className="flex flex-wrap items-center gap-3.5">
            <label
              className="flex cursor-pointer items-center gap-1.5 font-medium text-sky-300"
              title="拍平子目录并借父目录重命名；检测到游戏/程序本体时自动跳过保护"
            >
              <input
                type="checkbox"
                checked={config.defaultFlatten}
                onChange={(e) =>
                  void applyGlobalBatch({ defaultFlatten: e.target.checked })
                }
                className="h-3.5 w-3.5 rounded border-slate-600 bg-slate-950 accent-sky-500"
              />
              <span>拍平输出</span>
            </label>

            <label className="flex items-center gap-1.5 text-slate-300">
              <span>过滤</span>
              <select
                value={config.defaultPresetId}
                onChange={(e) =>
                  void applyGlobalBatch({ defaultPresetId: e.target.value })
                }
                className="h-6 rounded border border-slate-700 bg-slate-950 px-2 text-[11px] text-slate-100 focus:border-indigo-500 focus:outline-none"
              >
                {presets.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                  </option>
                ))}
              </select>
            </label>

            <label
              className="flex cursor-pointer items-center gap-1.5 text-slate-300"
              title={`自动递归解压内层套娃，最大深度 ${config.maxNestedDepth} 层`}
            >
              <input
                type="checkbox"
                checked={config.smartNested}
                onChange={(e) => void patchConfig({ smartNested: e.target.checked })}
                className="h-3.5 w-3.5 rounded border-slate-600 bg-slate-950 accent-indigo-500"
              />
              <span>聪明套娃</span>
            </label>

            <label className="flex items-center gap-1.5 text-slate-300">
              <SlidersHorizontal className="h-3.5 w-3.5 text-slate-400" />
              <span>编码</span>
              <select
                value={config.encodingMode}
                onChange={(e) =>
                  void patchConfig({
                    encodingMode: e.target.value as AppConfig["encodingMode"],
                  })
                }
                className="h-6 rounded border border-slate-700 bg-slate-950 px-2 text-[11px] text-slate-100 focus:border-indigo-500 focus:outline-none"
              >
                <option value="auto">自动</option>
                <option value="shift_jis">Shift-JIS</option>
                <option value="gbk">GBK</option>
                <option value="big5">Big5</option>
                <option value="euc_kr">EUC-KR</option>
                <option value="utf8">UTF-8</option>
              </select>
            </label>

            <label
              className="flex cursor-pointer items-center gap-1.5 text-slate-300"
              title="自动识别编码遇到模糊字符时优先倾向日文 Shift-JIS (CP932)"
            >
              <input
                type="checkbox"
                checked={config.preferCp932}
                onChange={(e) => void patchConfig({ preferCp932: e.target.checked })}
                className="h-3.5 w-3.5 rounded border-slate-600 bg-slate-950 accent-indigo-500"
              />
              <span>优先日文</span>
            </label>

            <label
              className="flex cursor-pointer items-center gap-1.5 text-slate-300"
              title="全部层级解压成功后将原压缩包移入系统回收站"
            >
              <input
                type="checkbox"
                checked={config.afterExtractAction === "trash"}
                onChange={(e) =>
                  void patchConfig({
                    afterExtractAction: e.target.checked ? "trash" : "keep",
                  })
                }
                className="h-3.5 w-3.5 rounded border-slate-600 bg-slate-950 accent-indigo-500"
              />
              <span>移入回收站</span>
            </label>
          </div>

          <div className="flex items-center gap-2">
            <EnginePill
              name="7z"
              version={tools?.sevenzipVersion ?? null}
              found={Boolean(tools?.sevenzipPath)}
              warning={
                tools?.sevenzipPath && !tools.sevenzipSupportsMcp
                  ? "版本 <22.00，不支持 -mcp 编码参数"
                  : undefined
              }
              title={tools?.sevenzipPath ?? "未找到 7z.exe，请放入 tools/ 目录或安装 7-Zip"}
            />
            <EnginePill
              name="UnRAR"
              version={tools?.unrarVersion ?? null}
              found={Boolean(tools?.unrarPath)}
              title={tools?.unrarPath ?? "未找到 UnRAR.exe（可选：用于 RAR fallback）"}
            />
            <button
              type="button"
              onClick={() => void handleRefreshTools()}
              title="重新探测 tools/ 与系统路径"
              className="rounded p-1 text-slate-400 transition hover:bg-slate-800 hover:text-slate-100"
            >
              <RefreshCw className="h-3.5 w-3.5" />
            </button>
          </div>
        </div>
      )}

      {/* 展开的详细设置栏 */}
      {showSettings && config && paths && (
        <div className="shrink-0 border-b border-slate-800 bg-slate-900/80 px-4 py-3 text-xs">
          <div className="grid grid-cols-1 gap-2.5 md:grid-cols-3">
            <div className="flex items-center justify-between rounded-lg border border-slate-800 bg-slate-950/60 px-3 py-2">
              <span className="text-slate-300">并发解压数</span>
              <div className="flex items-center gap-2">
                <input
                  type="range"
                  min={1}
                  max={8}
                  value={config.concurrency}
                  onChange={(e) =>
                    patchConfig({ concurrency: Number(e.target.value) })
                  }
                  className="w-20 accent-indigo-500"
                />
                <span className="w-4 text-right font-mono text-indigo-300">
                  {config.concurrency}
                </span>
              </div>
            </div>

            <div className="flex items-center justify-between gap-2 rounded-lg border border-slate-800 bg-slate-950/60 px-3 py-2">
              <span className="shrink-0 text-slate-300">输出目录</span>
              <div className="flex items-center gap-1.5">
                <select
                  value={config.outputMode}
                  onChange={(e) =>
                    void patchConfig({
                      outputMode: e.target.value as AppConfig["outputMode"],
                    })
                  }
                  className="h-6 rounded border border-slate-700 bg-slate-900 px-1.5 text-[11px] text-slate-100"
                >
                  <option value="same_dir_folder">同目录新建文件夹</option>
                  <option value="same_dir_direct">直接解到当前目录</option>
                  <option value="custom_dir">指定固定目录</option>
                </select>
                {config.outputMode === "custom_dir" && (
                  <button
                    type="button"
                    onClick={() => void handlePickCustomOutput()}
                    className="rounded border border-slate-700 bg-slate-800 px-2 py-0.5 text-[11px] text-slate-200 hover:bg-slate-700"
                  >
                    选择
                  </button>
                )}
              </div>
            </div>

            <div className="flex items-center justify-between rounded-lg border border-slate-800 bg-slate-950/60 px-3 py-2">
              <span className="text-slate-300">成功后处理原包</span>
              <select
                value={config.afterExtractAction}
                onChange={(e) =>
                  void patchConfig({
                    afterExtractAction: e.target.value as AppConfig["afterExtractAction"],
                  })
                }
                className="h-6 rounded border border-slate-700 bg-slate-900 px-1.5 text-[11px] text-slate-100"
              >
                <option value="keep">保留原压缩包</option>
                <option value="trash">移入回收站</option>
              </select>
            </div>

            <div className="flex items-center justify-between rounded-lg border border-slate-800 bg-slate-950/60 px-3 py-2">
              <span className="text-slate-300">套娃最大深度</span>
              <div className="flex items-center gap-2">
                <input
                  type="range"
                  min={1}
                  max={8}
                  value={config.maxNestedDepth}
                  onChange={(e) =>
                    patchConfig({ maxNestedDepth: Number(e.target.value) })
                  }
                  className="w-20 accent-indigo-500"
                />
                <span className="w-4 text-right font-mono text-indigo-300">
                  {config.maxNestedDepth}
                </span>
              </div>
            </div>

            <label className="flex cursor-pointer items-center justify-between rounded-lg border border-slate-800 bg-slate-950/60 px-3 py-2 text-slate-300">
              <span>RAR 直接使用 UnRAR</span>
              <input
                type="checkbox"
                checked={config.rarUseUnrar}
                onChange={(e) => void patchConfig({ rarUseUnrar: e.target.checked })}
                className="h-3.5 w-3.5 accent-indigo-500"
              />
            </label>

            <label className="flex cursor-pointer items-center justify-between rounded-lg border border-slate-800 bg-slate-950/60 px-3 py-2 text-slate-300">
              <span>读取旁车 .txt 试密</span>
              <input
                type="checkbox"
                checked={config.trySidecarTxt}
                onChange={(e) => void patchConfig({ trySidecarTxt: e.target.checked })}
                className="h-3.5 w-3.5 accent-indigo-500"
              />
            </label>

            <label className="flex cursor-pointer items-center justify-between rounded-lg border border-slate-800 bg-slate-950/60 px-3 py-2 text-slate-300">
              <span>手动输对自动存密码本</span>
              <input
                type="checkbox"
                checked={config.autoSavePassword}
                onChange={(e) => void patchConfig({ autoSavePassword: e.target.checked })}
                className="h-3.5 w-3.5 accent-indigo-500"
              />
            </label>
          </div>

          <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2 text-[11px] text-slate-400">
            <span className="truncate" title={paths.dataDir}>
              便携数据目录：<span className="font-mono text-slate-300">{paths.dataDir}</span>
            </span>
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={() => void handleOpenFolder(paths.dataDir)}
                className="inline-flex items-center gap-1 rounded border border-slate-700/80 px-2 py-0.5 text-slate-300 hover:bg-slate-800"
              >
                <FolderOpen className="h-3 w-3" />
                打开 data 目录
              </button>
              <button
                type="button"
                onClick={() => void handleOpenFolder(paths.toolsDir)}
                className="inline-flex items-center gap-1 rounded border border-slate-700/80 px-2 py-0.5 text-slate-300 hover:bg-slate-800"
              >
                <Wrench className="h-3 w-3" />
                打开 tools 目录
              </button>
            </div>
          </div>
        </div>
      )}

      {/* 主体：队列全宽为主，右侧详情面板按需折叠 */}
      <main className="flex min-h-0 flex-1 overflow-hidden">
        <div className="min-w-0 flex-1 overflow-hidden">
          <QueueTable
            tasks={tasks}
            selectedTaskId={selectedTaskId}
            onSelectTask={setSelectedTaskId}
            onRowContextMenu={handleRowContextMenu}
            onExtractSingle={(id) => void handleStartExtraction([id])}
            onRemoveTask={(id) => void handleRemoveTask(id)}
            onChangeEncoding={(id, enc) => void handleChangeEncoding(id, enc)}
            onSubmitPassword={(id, pwd) => void handleSubmitPassword(id, pwd)}
            onOpenVolumeModal={(task) => setVolumeModalTaskId(task.id)}
            onEnqueueInnerArchives={(innerPaths) => void addPaths(innerPaths)}
            onAddFiles={() => void handlePickFiles()}
            onAddFolder={() => void handlePickFolder()}
            onOpenFolder={(p) => void handleOpenFolder(p)}
          />
        </div>
        {showInspector && (
          <CommentPanel
            task={selectedTask}
            presets={presets}
            onRedetectEncoding={(id) => void handleRedetectEncoding(id)}
            onReinspectTask={(id) => void handleReinspectTask(id)}
            onOpenFolder={(p) => void handleOpenFolder(p)}
            onCommentContextMenu={handleCommentContextMenu}
            onTryPassword={(id, pwd) => void handleSubmitPassword(id, pwd)}
            onSavePasswordToBook={(pwd, note) => void handleAddPasswordToBook(pwd, note)}
            onCopyText={handleCopyText}
            onOpenVolumeModal={(task) => setVolumeModalTaskId(task.id)}
            onUpdateTaskOptions={(id, patch) => void handleUpdateTaskOptions(id, patch)}
            onSavePreset={handleSavePreset}
            onDeletePreset={handleDeletePreset}
          />
        )}
      </main>

      {/* 可折叠底部实时日志抽屉 */}
      <LogDrawer
        open={showLogs}
        logs={logs}
        onClose={() => setShowLogs(false)}
        onClear={() => void handleClearLogs()}
        onCopyAll={(text) => handleCopyText(text, "已复制全部日志")}
      />

      {/* 底部状态栏 */}
      <footer className="flex shrink-0 items-center justify-between border-t border-slate-800/80 bg-slate-900/70 px-4 py-1.5 text-[11px] text-slate-400">
        <div className="flex items-center gap-3">
          <span>队列：{stats.total}</span>
          <span>进行中：{stats.running}</span>
          <span className="text-emerald-400">已完成：{stats.done}</span>
          <button
            type="button"
            onClick={() => setShowLogs((v) => !v)}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10px] text-slate-400 transition hover:bg-slate-800 hover:text-slate-100"
          >
            <Terminal className="h-3 w-3" />
            {showLogs ? "隐藏日志" : `展开日志 (${logs.length})`}
          </button>
        </div>
        <div className="flex items-center gap-2 truncate">
          <HardDrive className="h-3 w-3 shrink-0 text-slate-500" />
          <span className="truncate font-mono text-[10px] text-slate-500">
            {paths?.dataDir ?? "加载中..."}
          </span>
        </div>
      </footer>

      {/* 拖入遮罩层 */}
      {isDragging && (
        <div className="pointer-events-none fixed inset-0 z-40 flex items-center justify-center bg-slate-950/80 backdrop-blur-sm">
          <div className="rounded-2xl border-2 border-dashed border-indigo-400 bg-indigo-500/10 px-12 py-9 text-center shadow-2xl">
            <div className="text-base font-semibold text-indigo-200">松开加入解压队列</div>
          </div>
        </div>
      )}

      {/* 轻提示 */}
      {toast && (
        <div className="pointer-events-none fixed bottom-9 left-1/2 z-50 -translate-x-1/2 rounded-lg border border-slate-700 bg-slate-900/95 px-3.5 py-2 text-xs text-slate-100 shadow-xl backdrop-blur">
          {toast}
        </div>
      )}

      {/* 全局自定义右键菜单 */}
      <ContextMenu menu={menu} onClose={() => setMenu(null)} />

      {/* 乱名分卷排序与非 NTFS 降级弹窗 */}
      <VolumeReorderModal
        task={volumeModalTask}
        onClose={() => setVolumeModalTaskId(null)}
        onSave={(id, ordered, strat, run) =>
          void handleSaveVolumes(id, ordered, strat, run)
        }
      />

      {/* 明文 JSON 密码本管理弹窗 */}
      <PasswordBookModal
        open={showPasswordBook}
        passwords={passwords}
        passwordsFilePath={paths?.passwordsFile ?? ""}
        onClose={() => setShowPasswordBook(false)}
        onAdd={handleAddPasswordToBook}
        onRemove={handleRemovePasswordFromBook}
        onBulkImport={handleBulkImportPasswords}
        onOpenFileLocation={() => {
          if (paths?.passwordsFile) void handleOpenFolder(paths.passwordsFile);
        }}
        onCopy={(pwd) => handleCopyText(pwd, "已复制密码")}
      />
    </div>
  );
}

const EnginePill: React.FC<{
  name: string;
  version: string | null;
  found: boolean;
  warning?: string;
  title: string;
}> = ({ name, version, found, warning, title }) => {
  return (
    <span
      title={warning ? `${title}\n⚠ ${warning}` : title}
      className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-medium ring-1 ${
        !found
          ? "bg-rose-500/10 text-rose-300 ring-rose-500/30"
          : warning
            ? "bg-amber-500/10 text-amber-300 ring-amber-500/30"
            : "bg-emerald-500/10 text-emerald-300 ring-emerald-500/30"
      }`}
    >
      {found && !warning ? (
        <CheckCircle2 className="h-3 w-3" />
      ) : (
        <TriangleAlert className="h-3 w-3" />
      )}
      <span>
        {name} {found ? (version ? `v${version}` : "已就绪") : "未找到"}
      </span>
    </span>
  );
};

export default App;
