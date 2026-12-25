import React, { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  GripVertical,
  HardDrive,
  Layers,
  Plus,
  Trash2,
  X,
} from "lucide-react";
import { QueueTask } from "../types";

interface VolumeReorderModalProps {
  task: QueueTask | null;
  onClose: () => void;
  onSave: (
    taskId: string,
    orderedPaths: string[],
    fallbackStrategy: string,
    extractImmediately: boolean
  ) => void;
}

export const VolumeReorderModal: React.FC<VolumeReorderModalProps> = ({
  task,
  onClose,
  onSave,
}) => {
  const [items, setItems] = useState<string[]>([]);
  const [siblings, setSiblings] = useState<string[]>([]);
  const [fallbackStrategy, setFallbackStrategy] = useState<string>("auto");
  const [dragIndex, setDragIndex] = useState<number | null>(null);

  const taskId = task?.id ?? null;

  useEffect(() => {
    if (!task) return;
    const initial =
      task.volumeGroup && task.volumeGroup.orderedPaths.length > 0
        ? [...task.volumeGroup.orderedPaths]
        : [task.path, ...task.companionVolumes];
    setItems(initial);
    setFallbackStrategy(task.volumeGroup?.fallbackStrategy ?? "auto");

    let cancelled = false;
    invoke<string[]>("list_sibling_files", { taskPath: task.path })
      .then((list) => {
        if (!cancelled) setSiblings(list);
      })
      .catch(() => {
        if (!cancelled) setSiblings([]);
      });
    return () => {
      cancelled = true;
    };
    // 仅在打开或切换目标任务时初始化，避免后台任务状态刷新重置用户拖拽中的排序
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [taskId]);

  useEffect(() => {
    if (!taskId) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [taskId, onClose]);

  if (!task) return null;

  const isFallbackPrompt = task.status === "volume_fallback_required";

  const moveItem = (from: number, to: number) => {
    if (to < 0 || to >= items.length || from === to) return;
    setItems((prev) => {
      const next = [...prev];
      const [moved] = next.splice(from, 1);
      next.splice(to, 0, moved);
      return next;
    });
  };

  const removeItem = (idx: number) => {
    if (items.length <= 1) return;
    setItems((prev) => prev.filter((_, i) => i !== idx));
  };

  const addSibling = (path: string) => {
    if (!items.includes(path)) {
      setItems((prev) => [...prev, path]);
    }
  };

  const availableSiblings = siblings.filter((s) => !items.includes(s));

  return (
    <div
      onClick={onClose}
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/75 p-4 backdrop-blur-sm"
    >
      <div
        onClick={(e) => e.stopPropagation()}
        className="flex max-h-[85vh] w-full max-w-2xl flex-col overflow-hidden rounded-2xl border border-slate-700/80 bg-slate-900 shadow-2xl"
      >
        {/* 标题栏 */}
        <div className="flex items-center justify-between border-b border-slate-800 px-5 py-3.5">
          <div className="flex items-center gap-2">
            <Layers className="h-4 w-4 text-cyan-400" />
            <h2 className="text-sm font-semibold text-white">分卷顺序核对与虚拟重组</h2>
            <span className="rounded bg-slate-800 px-1.5 py-0.5 font-mono text-[10px] text-sky-300">
              {task.formatLabel} · {items.length} 卷
            </span>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg p-1 text-slate-400 hover:bg-slate-800 hover:text-white"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* 提示区 */}
        <div className="space-y-2.5 overflow-y-auto px-5 py-4 text-xs">
          {isFallbackPrompt && (
            <div className="flex items-start gap-2.5 rounded-xl border border-amber-500/40 bg-amber-500/10 p-3 text-amber-200">
              <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-amber-400" />
              <div>
                <div className="font-medium">当前盘符不支持 NTFS 零拷贝硬链接</div>
                <p className="mt-0.5 text-[11px] text-amber-200/80">
                  {task.message ||
                    "检测到分卷位于 exFAT / FAT32 / SMB 网络共享或网盘挂载盘。请选择下方降级重组方式后继续解压："}
                </p>
              </div>
            </div>
          )}

          {task.volumeGroup && (
            <div className="flex items-center justify-between rounded-lg border border-slate-800 bg-slate-950/60 px-3 py-2 text-[11px] text-slate-400">
              <span>识别依据：{task.volumeGroup.reason}</span>
              <span
                className={
                  task.volumeGroup.confidence === "low" ? "text-amber-300" : "text-emerald-400"
                }
              >
                置信度：{task.volumeGroup.confidence === "low" ? "低（建议核对）" : "高"}
              </span>
            </div>
          )}

          {/* 分卷排序列表 */}
          <div className="space-y-1.5">
            <div className="text-[11px] font-medium text-slate-400">
              拖动或使用箭头调整顺序，#01 为首卷：
            </div>
            {items.map((fullPath, idx) => {
              const baseName = fullPath.split(/[\\/]/).pop() ?? fullPath;
              return (
                <div
                  key={fullPath}
                  draggable
                  onDragStart={() => setDragIndex(idx)}
                  onDragOver={(e) => e.preventDefault()}
                  onDrop={() => {
                    if (dragIndex !== null && dragIndex !== idx) {
                      moveItem(dragIndex, idx);
                    }
                    setDragIndex(null);
                  }}
                  className="flex items-center gap-2 rounded-lg border border-slate-800 bg-slate-950/80 px-2.5 py-2 transition hover:border-slate-700"
                >
                  <GripVertical className="h-3.5 w-3.5 shrink-0 cursor-grab text-slate-600" />
                  <span className="w-12 shrink-0 rounded bg-indigo-500/15 px-1.5 py-0.5 text-center font-mono text-[10px] font-semibold text-indigo-300">
                    #{String(idx + 1).padStart(2, "0")}
                  </span>
                  <span className="min-w-0 flex-1 truncate font-mono text-slate-200" title={fullPath}>
                    {baseName}
                  </span>
                  <div className="flex shrink-0 items-center gap-1">
                    <button
                      type="button"
                      disabled={idx === 0}
                      onClick={() => moveItem(idx, idx - 1)}
                      className="rounded p-1 text-slate-400 hover:bg-slate-800 hover:text-white disabled:opacity-30"
                      title="上移"
                    >
                      <ArrowUp className="h-3.5 w-3.5" />
                    </button>
                    <button
                      type="button"
                      disabled={idx === items.length - 1}
                      onClick={() => moveItem(idx, idx + 1)}
                      className="rounded p-1 text-slate-400 hover:bg-slate-800 hover:text-white disabled:opacity-30"
                      title="下移"
                    >
                      <ArrowDown className="h-3.5 w-3.5" />
                    </button>
                    <button
                      type="button"
                      disabled={items.length <= 1}
                      onClick={() => removeItem(idx)}
                      className="rounded p-1 text-slate-500 hover:bg-rose-500/15 hover:text-rose-400 disabled:opacity-30"
                      title="踢出误判文件"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                </div>
              );
            })}
          </div>

          {/* 补充同目录其他文件 */}
          {availableSiblings.length > 0 && (
            <div className="pt-1">
              <div className="mb-1 text-[11px] text-slate-400">从同目录追加漏检分卷：</div>
              <div className="flex max-h-24 flex-wrap gap-1.5 overflow-y-auto rounded-lg border border-slate-800/80 bg-slate-950/50 p-2">
                {availableSiblings.map((sib) => {
                  const name = sib.split(/[\\/]/).pop() ?? sib;
                  return (
                    <button
                      key={sib}
                      type="button"
                      onClick={() => addSibling(sib)}
                      className="inline-flex items-center gap-1 rounded-md border border-slate-700/80 bg-slate-900 px-2 py-0.5 font-mono text-[11px] text-slate-300 transition hover:border-indigo-500/50 hover:text-white"
                    >
                      <Plus className="h-3 w-3 text-indigo-400" />
                      <span className="max-w-[200px] truncate">{name}</span>
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          {/* 重组方式与非 NTFS 降级选项 */}
          <div className="rounded-xl border border-slate-800 bg-slate-950/60 p-3">
            <div className="mb-2 flex items-center gap-1.5 font-medium text-slate-200">
              <HardDrive className="h-3.5 w-3.5 text-sky-400" />
              <span>乱名分卷重组方式</span>
            </div>
            <div className="space-y-1.5 text-[11px]">
              <label className="flex cursor-pointer items-center gap-2 text-slate-300">
                <input
                  type="radio"
                  name="fallback"
                  checked={fallbackStrategy === "auto"}
                  onChange={() => setFallbackStrategy("auto")}
                  className="accent-indigo-500"
                />
                <span>零拷贝硬链接重组</span>
              </label>
              <label className="flex cursor-pointer items-center gap-2 text-slate-300">
                <input
                  type="radio"
                  name="fallback"
                  checked={fallbackStrategy === "copy_temp"}
                  onChange={() => setFallbackStrategy("copy_temp")}
                  className="accent-indigo-500"
                />
                <span>临时复制重组</span>
              </label>
              <label className="flex cursor-pointer items-center gap-2 text-amber-300">
                <input
                  type="radio"
                  name="fallback"
                  checked={fallbackStrategy === "rename_in_place"}
                  onChange={() => setFallbackStrategy("rename_in_place")}
                  className="accent-amber-500"
                />
                <span>原地规范化重命名</span>
              </label>
            </div>
          </div>
        </div>

        {/* 底部按钮 */}
        <div className="flex items-center justify-end gap-2 border-t border-slate-800 px-5 py-3">
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg border border-slate-700 px-3 py-1.5 text-xs text-slate-300 hover:bg-slate-800"
          >
            取消
          </button>
          <button
            type="button"
            onClick={() => onSave(task.id, items, fallbackStrategy, false)}
            className="rounded-lg border border-indigo-500/50 bg-indigo-500/15 px-3.5 py-1.5 text-xs font-medium text-indigo-200 hover:bg-indigo-500/25"
          >
            仅保存顺序
          </button>
          <button
            type="button"
            onClick={() => onSave(task.id, items, fallbackStrategy, true)}
            className="rounded-lg bg-indigo-600 px-4 py-1.5 text-xs font-medium text-white hover:bg-indigo-500"
          >
            保存并立即解压
          </button>
        </div>
      </div>
    </div>
  );
};
