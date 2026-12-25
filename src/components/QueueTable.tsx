import React, { useState } from "react";
import {
  AlertCircle,
  AlertTriangle,
  CheckCircle2,
  Clock,
  FileArchive,
  FolderOpen,
  FolderPlus,
  KeyRound,
  Layers,
  Loader2,
  Lock,
  PackagePlus,
  Play,
  Plus,
  ShieldQuestion,
  Trash2,
} from "lucide-react";
import { QueueTask } from "../types";

interface QueueTableProps {
  tasks: QueueTask[];
  selectedTaskId: string | null;
  onSelectTask: (id: string) => void;
  onRowContextMenu: (e: React.MouseEvent, task: QueueTask) => void;
  onExtractSingle: (id: string) => void;
  onRemoveTask: (id: string) => void;
  onChangeEncoding: (id: string, encodingOverride: string) => void;
  onSubmitPassword: (id: string, password: string) => void;
  onOpenVolumeModal: (task: QueueTask) => void;
  onEnqueueInnerArchives: (paths: string[]) => void;
  onAddFiles: () => void;
  onAddFolder: () => void;
  onOpenFolder: (path: string) => void;
}

export function formatBytes(bytes: number): string {
  if (bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const idx = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1);
  const val = bytes / Math.pow(1024, idx);
  return `${val >= 100 || idx === 0 ? val.toFixed(0) : val.toFixed(1)} ${units[idx]}`;
}

export const QueueTable: React.FC<QueueTableProps> = ({
  tasks,
  selectedTaskId,
  onSelectTask,
  onRowContextMenu,
  onExtractSingle,
  onRemoveTask,
  onChangeEncoding,
  onSubmitPassword,
  onOpenVolumeModal,
  onEnqueueInnerArchives,
  onAddFiles,
  onAddFolder,
  onOpenFolder,
}) => {
  const [pwdDrafts, setPwdDrafts] = useState<Record<string, string>>({});

  if (tasks.length === 0) {
    return (
      <div className="flex h-full flex-col items-center justify-center p-8 text-center">
        <div className="flex max-w-md flex-col items-center rounded-2xl border border-dashed border-slate-700/80 bg-slate-900/40 px-10 py-12">
          <div className="mb-4 flex h-14 w-14 items-center justify-center rounded-2xl bg-indigo-500/15 text-indigo-400 ring-1 ring-indigo-500/30">
            <FileArchive className="h-7 w-7" />
          </div>
          <h2 className="text-base font-semibold text-slate-100">拖入压缩包或文件夹</h2>
          <p className="mt-1.5 text-xs text-slate-400">
            支持 ZIP / 7Z / RAR / 分卷 / 加密包与伪装包
          </p>
          <div className="mt-6 flex items-center gap-3">
            <button
              type="button"
              onClick={onAddFiles}
              className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 px-3.5 py-2 text-xs font-medium text-white transition hover:bg-indigo-500"
            >
              <Plus className="h-3.5 w-3.5" />
              添加压缩包
            </button>
            <button
              type="button"
              onClick={onAddFolder}
              className="inline-flex items-center gap-1.5 rounded-lg border border-slate-700 bg-slate-800/80 px-3.5 py-2 text-xs font-medium text-slate-200 transition hover:bg-slate-700"
            >
              <FolderPlus className="h-3.5 w-3.5" />
              扫描文件夹
            </button>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="h-full overflow-y-auto overflow-x-hidden">
      <table className="w-full table-fixed border-collapse text-left text-xs">
        <colgroup>
          <col className="w-auto" />
          <col className="w-[132px]" />
          <col className="w-[74px]" />
          <col className="w-[236px]" />
          <col className="w-[72px]" />
        </colgroup>
        <thead className="sticky top-0 z-10 border-b border-slate-800 bg-slate-950/95 text-[11px] font-medium text-slate-400 backdrop-blur">
          <tr>
            <th className="py-2.5 pl-4 pr-2">文件</th>
            <th className="px-2 py-2.5 whitespace-nowrap">编码</th>
            <th className="px-2 py-2.5 text-right whitespace-nowrap">体积</th>
            <th className="px-2 py-2.5 whitespace-nowrap">状态</th>
            <th className="py-2.5 pl-2 pr-4 text-right whitespace-nowrap">操作</th>
          </tr>
        </thead>
        <tbody className="divide-y divide-slate-800/60">
          {tasks.map((task) => {
            const isSelected = task.id === selectedTaskId;
            const pwdValue = pwdDrafts[task.id] ?? task.password ?? "";
            const isZip = task.format === "zip" || task.format === "tar";
            const isBusy = task.status === "extracting" || task.status === "probing_password";

            return (
              <tr
                key={task.id}
                onClick={() => onSelectTask(task.id)}
                onContextMenu={(e) => {
                  onSelectTask(task.id);
                  onRowContextMenu(e, task);
                }}
                className={`group transition-colors ${
                  isSelected ? "bg-indigo-500/12" : "hover:bg-slate-900/70"
                }`}
              >
                <td className="overflow-hidden py-2.5 pl-4 pr-2 align-middle">
                  <div className="flex min-w-0 items-center gap-2">
                    <span className="inline-flex shrink-0 items-center rounded bg-slate-800 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-sky-300 ring-1 ring-slate-700/80">
                      {task.formatLabel}
                    </span>
                    <span className="min-w-0 flex-1 truncate font-medium text-slate-100" title={task.path}>
                      {task.fileName}
                    </span>
                  </div>
                  <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[11px] text-slate-500">
                    {task.badge && (
                      <span className="rounded bg-amber-500/15 px-1.5 py-0.5 font-medium text-amber-300 ring-1 ring-amber-500/30">
                        {task.badge}
                      </span>
                    )}
                    {task.inspection.headerEncrypted && (
                      <span className="inline-flex items-center gap-0.5 rounded bg-rose-500/15 px-1.5 py-0.5 text-[10px] text-rose-300 ring-1 ring-rose-500/30">
                        <Lock className="h-2.5 w-2.5" />
                        加密头
                      </span>
                    )}
                    {!task.inspection.headerEncrypted && task.inspection.contentEncrypted && (
                      <span className="inline-flex items-center gap-0.5 rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] text-amber-300 ring-1 ring-amber-500/30">
                        <KeyRound className="h-2.5 w-2.5" />
                        加密
                      </span>
                    )}
                    {task.volumeGroup && task.volumeGroup.orderedPaths.length > 1 && (
                      <button
                        type="button"
                        onClick={(e) => {
                          e.stopPropagation();
                          onOpenVolumeModal(task);
                        }}
                        className={`inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10px] transition ${
                          task.volumeGroup.confidence === "low"
                            ? "bg-amber-500/20 text-amber-300 ring-1 ring-amber-500/40 hover:bg-amber-500/30"
                            : "bg-cyan-500/15 text-cyan-300 ring-1 ring-cyan-500/30 hover:bg-cyan-500/25"
                        }`}
                        title={task.volumeGroup.reason}
                      >
                        <Layers className="h-2.5 w-2.5" />
                        共 {task.volumeGroup.orderedPaths.length} 卷
                        {task.volumeGroup.needsVirtualAssembly ? " · 硬链接" : ""}
                      </button>
                    )}
                    {task.activePresetId !== "all" && (
                      <span className="rounded bg-indigo-500/15 px-1.5 py-0.5 text-[10px] text-indigo-300 ring-1 ring-indigo-500/30">
                        已过滤
                      </span>
                    )}
                    {task.flattenOutput && (
                      <span className="rounded bg-sky-500/15 px-1.5 py-0.5 text-[10px] text-sky-300 ring-1 ring-sky-500/30">
                        拍平
                      </span>
                    )}
                    {task.customOutputName && (
                      <span
                        className="max-w-[140px] truncate rounded bg-slate-800/90 px-1.5 py-0.5 text-[10px] text-slate-300"
                        title={`输出名: ${task.customOutputName}`}
                      >
                        → {task.customOutputName}
                      </span>
                    )}
                    <span className="truncate" title={task.parentDir}>
                      {task.parentDir}
                    </span>
                  </div>

                  {/* 行内密码挂起输入 */}
                  {task.status === "password_required" && (
                    <form
                      onSubmit={(e) => {
                        e.preventDefault();
                        if (pwdValue.length === 0) return;
                        onSubmitPassword(task.id, pwdValue);
                        setPwdDrafts((prev) => {
                          const next = { ...prev };
                          delete next[task.id];
                          return next;
                        });
                      }}
                      onClick={(e) => e.stopPropagation()}
                      className="mt-2 flex items-center gap-1.5"
                    >
                      <KeyRound className="h-3.5 w-3.5 shrink-0 text-amber-400" />
                      <input
                        type="text"
                        value={pwdValue}
                        onChange={(e) =>
                          setPwdDrafts((prev) => ({ ...prev, [task.id]: e.target.value }))
                        }
                        placeholder="输入密码按回车..."
                        className="h-6 flex-1 rounded border border-amber-500/40 bg-slate-950 px-2 text-xs text-slate-100 placeholder-slate-500 focus:border-amber-400 focus:outline-none"
                      />
                      <button
                        type="submit"
                        className="h-6 rounded bg-amber-500/20 px-2 text-[11px] font-medium text-amber-300 ring-1 ring-amber-500/40 transition hover:bg-amber-500/30"
                      >
                        重试
                      </button>
                    </form>
                  )}

                  {/* 非 NTFS 降级快捷按钮 */}
                  {task.status === "volume_fallback_required" && (
                    <div onClick={(e) => e.stopPropagation()} className="mt-2">
                      <button
                        type="button"
                        onClick={() => onOpenVolumeModal(task)}
                        className="inline-flex items-center gap-1 rounded bg-amber-500/20 px-2 py-1 text-[11px] font-medium text-amber-300 ring-1 ring-amber-500/40 hover:bg-amber-500/30"
                      >
                        <AlertTriangle className="h-3 w-3" />
                        选择分卷降级方式
                      </button>
                    </div>
                  )}

                  {/* 防误拆停下时发现内含子包：点击手动解压 */}
                  {task.innerArchivesDetected.length > 0 && (
                    <div onClick={(e) => e.stopPropagation()} className="mt-2">
                      <button
                        type="button"
                        onClick={() => onEnqueueInnerArchives(task.innerArchivesDetected)}
                        className="inline-flex items-center gap-1 rounded bg-sky-500/15 px-2 py-1 text-[11px] font-medium text-sky-300 ring-1 ring-sky-500/35 transition hover:bg-sky-500/25"
                      >
                        <PackagePlus className="h-3 w-3" />
                        手动解压子包 ({task.innerArchivesDetected.length})
                      </button>
                    </div>
                  )}
                </td>

                <td className="px-2 py-2.5 align-middle" onClick={(e) => e.stopPropagation()}>
                  {isZip ? (
                    <select
                      value={task.encodingOverride}
                      onChange={(e) => onChangeEncoding(task.id, e.target.value)}
                      className="h-6 w-full rounded border border-slate-700/80 bg-slate-900 px-1.5 text-[11px] text-slate-200 focus:border-indigo-500 focus:outline-none"
                    >
                      <option value="inherit">自动 · {task.encodingDetection.displayLabel}</option>
                      <option value="shift_jis">Shift-JIS</option>
                      <option value="gbk">GBK</option>
                      <option value="big5">Big5</option>
                      <option value="euc_kr">EUC-KR</option>
                      <option value="utf8">UTF-8</option>
                    </select>
                  ) : (
                    <span className="text-[11px] text-slate-500">默认</span>
                  )}
                </td>

                <td className="px-2 py-2.5 text-right align-middle font-mono text-[11px] whitespace-nowrap text-slate-300">
                  {formatBytes(task.fileSize)}
                </td>

                <td className="overflow-hidden px-2 py-2.5 align-middle">
                  <StatusCell task={task} />
                </td>

                <td
                  className="py-2.5 pl-2 pr-4 text-right align-middle"
                  onClick={(e) => e.stopPropagation()}
                >
                  <div className="flex items-center justify-end gap-1">
                    {task.status === "done" && task.outputDir ? (
                      <button
                        type="button"
                        title="打开解压输出目录"
                        onClick={() => onOpenFolder(task.outputDir!)}
                        className="rounded p-1.5 text-emerald-400 transition hover:bg-emerald-500/15"
                      >
                        <FolderOpen className="h-3.5 w-3.5" />
                      </button>
                    ) : (
                      <button
                        type="button"
                        title="立即解压"
                        disabled={isBusy || task.status === "queued"}
                        onClick={() => onExtractSingle(task.id)}
                        className="rounded p-1.5 text-indigo-400 transition hover:bg-indigo-500/15 disabled:cursor-not-allowed disabled:opacity-40"
                      >
                        <Play className="h-3.5 w-3.5" />
                      </button>
                    )}
                    <button
                      type="button"
                      title="从队列移除"
                      disabled={isBusy}
                      onClick={() => {
                        setPwdDrafts((prev) => {
                          if (!(task.id in prev)) return prev;
                          const next = { ...prev };
                          delete next[task.id];
                          return next;
                        });
                        onRemoveTask(task.id);
                      }}
                      className="rounded p-1.5 text-slate-500 transition hover:bg-rose-500/15 hover:text-rose-400 disabled:cursor-not-allowed disabled:opacity-30"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
};

const StatusCell: React.FC<{ task: QueueTask }> = ({ task }) => {
  if (task.status === "probing_password") {
    return (
      <div className="space-y-1">
        <span className="inline-flex items-center gap-1 text-[11px] text-amber-300">
          <Loader2 className="h-3 w-3 animate-spin" />
          <span className="truncate">{task.message || "自动试密中..."}</span>
        </span>
        <div className="h-1 w-full overflow-hidden rounded-full bg-slate-800">
          <div
            className="h-full rounded-full bg-amber-400 transition-all duration-150"
            style={{ width: `${Math.max(8, task.progress)}%` }}
          />
        </div>
      </div>
    );
  }

  if (task.status === "extracting") {
    return (
      <div className="space-y-1">
        <div className="flex items-center justify-between text-[11px]">
          <span className="flex items-center gap-1 text-sky-400">
            <Loader2 className="h-3 w-3 animate-spin" />
            {task.progress}%
            {task.engineUsed && (
              <span className="text-[10px] text-slate-500">({task.engineUsed})</span>
            )}
          </span>
          {task.speedBps > 0 && (
            <span className="font-mono text-[10px] text-slate-400">
              {formatBytes(task.speedBps)}/s
            </span>
          )}
        </div>
        <div className="h-1.5 w-full overflow-hidden rounded-full bg-slate-800">
          <div
            className="h-full rounded-full bg-gradient-to-r from-indigo-500 to-sky-400 transition-all duration-150"
            style={{ width: `${Math.max(3, task.progress)}%` }}
          />
        </div>
        {task.currentFile && (
          <div className="truncate text-[10px] text-slate-500" title={task.currentFile}>
            {task.currentFile}
          </div>
        )}
      </div>
    );
  }

  if (task.status === "done") {
    return (
      <div className="flex min-w-0 flex-col gap-0.5 overflow-hidden">
        <span
          className="inline-flex min-w-0 items-center gap-1 text-emerald-400"
          title={task.message || "解压完成"}
        >
          <CheckCircle2 className="h-3.5 w-3.5 shrink-0" />
          <span className="min-w-0 flex-1 truncate">{task.message || "解压完成"}</span>
        </span>
        {task.engineUsed && (
          <span className="truncate text-[10px] text-slate-500">引擎: {task.engineUsed}</span>
        )}
      </div>
    );
  }

  if (task.status === "password_required") {
    return (
      <span
        className="inline-flex items-center gap-1 text-amber-400"
        title={task.message || "待输入密码"}
      >
        <KeyRound className="h-3.5 w-3.5 shrink-0" />
        <span className="truncate">待输入密码</span>
      </span>
    );
  }

  if (task.status === "volume_fallback_required") {
    return (
      <span
        className="inline-flex items-center gap-1 text-amber-400"
        title={task.message || "非 NTFS 硬链接受限"}
      >
        <ShieldQuestion className="h-3.5 w-3.5 shrink-0" />
        <span className="truncate">需确认分卷降级</span>
      </span>
    );
  }

  if (task.status === "error") {
    return (
      <span
        className="inline-flex items-center gap-1 text-rose-400"
        title={task.message || "解压失败"}
      >
        <AlertCircle className="h-3.5 w-3.5 shrink-0" />
        <span className="truncate">{task.message || "解压失败"}</span>
      </span>
    );
  }

  if (task.status === "queued") {
    return (
      <span className="inline-flex items-center gap-1 text-indigo-300">
        <Clock className="h-3.5 w-3.5 shrink-0" />
        <span>排队中...</span>
      </span>
    );
  }

  return <span className="text-slate-400">等待解压</span>;
};
