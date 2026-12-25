import React, { useState } from "react";
import {
  BookmarkPlus,
  Copy,
  FileCode2,
  Filter,
  FolderOpen,
  KeyRound,
  Layers,
  Lock,
  MessageSquareText,
  Play,
  RefreshCw,
} from "lucide-react";
import { FilterPreset, PasswordHintMatch, QueueTask } from "../types";
import { BreadcrumbNamer } from "./BreadcrumbNamer";
import { formatBytes } from "./QueueTable";
import { WizTreeFilter } from "./WizTreeFilter";

interface CommentPanelProps {
  task: QueueTask | null;
  presets: FilterPreset[];
  onRedetectEncoding: (taskId: string) => void;
  onReinspectTask: (taskId: string) => void;
  onOpenFolder: (path: string) => void;
  onCommentContextMenu: (e: React.MouseEvent, task: QueueTask) => void;
  onTryPassword: (taskId: string, password: string) => void;
  onSavePasswordToBook: (password: string, note: string) => void;
  onCopyText: (text: string, label?: string) => void;
  onOpenVolumeModal: (task: QueueTask) => void;
  onUpdateTaskOptions: (
    taskId: string,
    patch: {
      selectedCategories?: string[];
      excludePatterns?: string[];
      activePresetId?: string;
      flattenOutput?: boolean;
      customOutputName?: string | null;
    }
  ) => void;
  onSavePreset: (preset: FilterPreset) => Promise<void>;
  onDeletePreset: (presetId: string) => Promise<void>;
}

export const CommentPanel: React.FC<CommentPanelProps> = ({
  task,
  presets,
  onRedetectEncoding,
  onReinspectTask,
  onOpenFolder,
  onCommentContextMenu,
  onTryPassword,
  onSavePasswordToBook,
  onCopyText,
  onOpenVolumeModal,
  onUpdateTaskOptions,
  onSavePreset,
  onDeletePreset,
}) => {
  const [activeTab, setActiveTab] = useState<"comment" | "filter">("comment");

  if (!task) {
    return (
      <aside className="flex h-full w-96 shrink-0 flex-col border-l border-slate-800/80 bg-slate-900/35 p-4 text-xs text-slate-500">
        <div className="mb-2 text-[11px] font-semibold uppercase tracking-wider text-slate-400">
          注释 · 过滤 · 命名面板
        </div>
        <div className="flex flex-1 flex-col items-center justify-center text-center">
          <FileCode2 className="mb-2 h-7 w-7 text-slate-700" />
          <p>选中左侧任务查看详情</p>
        </div>
      </aside>
    );
  }

  const enc = task.encodingDetection;
  const insp = task.inspection;
  const commentText = insp.comment.text || enc.commentPreview;
  const candidates = insp.comment.passwordCandidates;
  const hasCustomFilter =
    task.activePresetId !== "all" || task.flattenOutput || task.customOutputNameIsManual;

  return (
    <aside className="flex h-full w-96 shrink-0 flex-col border-l border-slate-800/80 bg-slate-900/35 text-xs">
      {/* 顶部标签页切换 */}
      <div className="flex shrink-0 items-center justify-between border-b border-slate-800/80 px-3 py-2">
        <div className="inline-flex rounded-lg bg-slate-950/90 p-0.5 ring-1 ring-slate-800">
          <button
            type="button"
            onClick={() => setActiveTab("comment")}
            className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-[11px] font-medium transition ${
              activeTab === "comment"
                ? "bg-indigo-600 text-white shadow-sm"
                : "text-slate-400 hover:text-slate-200"
            }`}
          >
            <MessageSquareText className="h-3 w-3" />
            注释与详情
            {candidates.length > 0 && (
              <span className="rounded-full bg-amber-400/25 px-1 text-[9px] text-amber-200">
                {candidates.length}
              </span>
            )}
          </button>
          <button
            type="button"
            onClick={() => setActiveTab("filter")}
            className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-[11px] font-medium transition ${
              activeTab === "filter"
                ? "bg-indigo-600 text-white shadow-sm"
                : "text-slate-400 hover:text-slate-200"
            }`}
          >
            <Filter className="h-3 w-3" />
            WizTree / 命名
            {hasCustomFilter && (
              <span className="h-1.5 w-1.5 rounded-full bg-sky-400" />
            )}
          </button>
        </div>

        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={() => onReinspectTask(task.id)}
            title="重新预读目录树与注释"
            className="rounded p-1 text-slate-400 transition hover:bg-slate-800 hover:text-slate-100"
          >
            <RefreshCw className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            onClick={() => onOpenFolder(task.path)}
            title="在资源管理器中定位原压缩包"
            className="rounded p-1 text-slate-400 transition hover:bg-slate-800 hover:text-slate-100"
          >
            <FolderOpen className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>

      {/* 内容区 */}
      <div className="flex min-h-0 flex-1 flex-col overflow-y-auto p-3.5">
        {activeTab === "filter" ? (
          <div className="space-y-5">
            <WizTreeFilter
              task={task}
              presets={presets}
              onUpdateOptions={(id, patch) => onUpdateTaskOptions(id, patch)}
              onSavePreset={onSavePreset}
              onDeletePreset={onDeletePreset}
            />
            <div className="h-px bg-slate-800/80" />
            <BreadcrumbNamer
              task={task}
              onChangeOutputName={(id, name) =>
                onUpdateTaskOptions(id, { customOutputName: name })
              }
            />
          </div>
        ) : (
          <div className="flex flex-1 flex-col">
            <div className="rounded-xl border border-slate-800 bg-slate-950/70 p-3">
              <div className="break-all font-medium text-slate-100" data-selectable="true">
                {task.fileName}
              </div>

              <div className="mt-2 flex flex-wrap gap-1.5">
                <span className="rounded bg-slate-800 px-1.5 py-0.5 font-mono text-[10px] text-sky-300">
                  {task.formatLabel}
                </span>
                {insp.headerEncrypted && (
                  <span className="inline-flex items-center gap-1 rounded bg-rose-500/15 px-1.5 py-0.5 text-[10px] text-rose-300 ring-1 ring-rose-500/30">
                    <Lock className="h-2.5 w-2.5" />
                    加密文件名头
                  </span>
                )}
                {!insp.headerEncrypted && insp.contentEncrypted && (
                  <span className="inline-flex items-center gap-1 rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] text-amber-300 ring-1 ring-amber-500/30">
                    <KeyRound className="h-2.5 w-2.5" />
                    加密内容
                  </span>
                )}
                {insp.isSolid && (
                  <span className="rounded bg-violet-500/15 px-1.5 py-0.5 text-[10px] text-violet-300 ring-1 ring-violet-500/30">
                    固实压缩
                  </span>
                )}
                {task.passwordSource && (
                  <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] text-emerald-300 ring-1 ring-emerald-500/30">
                    密码: {task.passwordSource}
                  </span>
                )}
              </div>

              <div className="mt-2.5 grid grid-cols-2 gap-y-1.5 text-[11px] text-slate-400">
                <span>包体积</span>
                <span className="text-right font-mono text-slate-200">
                  {formatBytes(task.fileSize)}
                </span>
                {insp.inspected && !insp.headerEncrypted && (
                  <>
                    <span>内含文件</span>
                    <span className="text-right font-mono text-slate-200">
                      {insp.fileCount} 个 ({formatBytes(insp.totalUncompressedSize)})
                    </span>
                  </>
                )}
                <span>分卷组</span>
                <span className="text-right text-slate-200">
                  {task.volumeGroup ? (
                    <button
                      type="button"
                      onClick={() => onOpenVolumeModal(task)}
                      className={`inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10px] transition ${
                        task.volumeGroup.confidence === "low"
                          ? "bg-amber-500/20 text-amber-300 ring-1 ring-amber-500/40 hover:bg-amber-500/30"
                          : "bg-cyan-500/15 text-cyan-300 ring-1 ring-cyan-500/30 hover:bg-cyan-500/25"
                      }`}
                    >
                      <Layers className="h-2.5 w-2.5" />
                      {task.volumeGroup.orderedPaths.length} 卷 · 排序
                    </button>
                  ) : (
                    <button
                      type="button"
                      onClick={() => onOpenVolumeModal(task)}
                      className="text-[11px] text-slate-400 underline decoration-slate-700 underline-offset-2 hover:text-slate-200"
                    >
                      单卷
                    </button>
                  )}
                </span>
              </div>

              {task.badge && (
                <div className="mt-2 rounded-md bg-amber-500/10 px-2 py-1 text-[11px] text-amber-300 ring-1 ring-amber-500/25">
                  魔数识别：{task.badge}
                </div>
              )}
            </div>

            {/* 注释与密码正则高亮 */}
            <div className="mt-4 flex flex-1 flex-col">
              <div className="flex items-center justify-between">
                <span className="text-[11px] font-semibold uppercase tracking-wider text-slate-400">
                  压缩包注释
                </span>
                {insp.comment.source !== "none" && commentText && (
                  <span className="font-mono text-[10px] text-slate-500">
                    {insp.comment.source}
                  </span>
                )}
              </div>

              {candidates.length > 0 && (
                <div className="mt-2 rounded-xl border border-amber-500/30 bg-amber-500/10 p-2.5">
                  <div className="mb-1.5 flex items-center gap-1 text-[11px] font-medium text-amber-300">
                    <KeyRound className="h-3 w-3" />
                    <span>提取到 {candidates.length} 个密码线索</span>
                  </div>
                  <div className="space-y-1.5">
                    {candidates.map((cand) => (
                      <div
                        key={cand}
                        className="flex items-center justify-between gap-2 rounded-lg bg-slate-950/80 px-2 py-1.5 ring-1 ring-amber-500/20"
                      >
                        <span
                          className="truncate font-mono text-[11px] text-amber-200"
                          data-selectable="true"
                          title={cand}
                        >
                          {cand}
                        </span>
                        <div className="flex shrink-0 items-center gap-1">
                          <button
                            type="button"
                            title="复制密码"
                            onClick={() => onCopyText(cand, "已复制候选密码")}
                            className="rounded p-1 text-slate-400 transition hover:bg-slate-800 hover:text-white"
                          >
                            <Copy className="h-3 w-3" />
                          </button>
                          <button
                            type="button"
                            title="填入当前包并立即解压"
                            onClick={() => onTryPassword(task.id, cand)}
                            className="inline-flex items-center gap-0.5 rounded bg-indigo-600/80 px-1.5 py-0.5 text-[10px] font-medium text-white transition hover:bg-indigo-500"
                          >
                            <Play className="h-2.5 w-2.5" />
                            试密
                          </button>
                          <button
                            type="button"
                            title="加入本地明文密码本"
                            onClick={() => onSavePasswordToBook(cand, task.fileName)}
                            className="rounded p-1 text-emerald-400 transition hover:bg-emerald-500/15"
                          >
                            <BookmarkPlus className="h-3 w-3" />
                          </button>
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              )}

              <div
                data-selectable="true"
                onContextMenu={(e) => onCommentContextMenu(e, task)}
                className="mt-2 min-h-[110px] flex-1 whitespace-pre-wrap break-words rounded-xl border border-slate-800 bg-slate-950/70 p-3 font-mono text-[11px] leading-relaxed text-slate-300"
              >
                {commentText ? (
                  <HighlightedComment
                    text={commentText}
                    hints={insp.comment.text === commentText ? insp.comment.hints : []}
                    candidates={candidates}
                  />
                ) : (
                  <span className="text-slate-600">
                    {insp.headerEncrypted ? "加密头解锁后将自动读取注释" : "暂无注释"}
                  </span>
                )}
              </div>
            </div>

            {task.format === "zip" && (
              <div className="mt-4">
                <div className="flex items-center justify-between">
                  <span className="text-[11px] font-semibold uppercase tracking-wider text-slate-400">
                    ZIP 编码识别
                  </span>
                  <button
                    type="button"
                    onClick={() => onRedetectEncoding(task.id)}
                    className="inline-flex items-center gap-1 rounded px-2 py-0.5 text-[11px] text-indigo-400 transition hover:bg-indigo-500/15"
                  >
                    <RefreshCw className="h-3 w-3" />
                    重新识码
                  </button>
                </div>
                <div className="mt-2 rounded-xl border border-slate-800 bg-slate-950/70 p-3">
                  <div className="flex items-center justify-between">
                    <span className="text-slate-400">探测结果</span>
                    <span className="rounded bg-indigo-500/15 px-2 py-0.5 font-mono text-[11px] text-indigo-300">
                      {enc.displayLabel}
                    </span>
                  </div>
                  {enc.sampleNames.length > 0 ? (
                    <ul
                      className="mt-2 space-y-1 border-t border-slate-800/80 pt-2 font-mono text-[11px] text-slate-300"
                      data-selectable="true"
                    >
                      {enc.sampleNames.map((name, idx) => (
                        <li
                          key={idx}
                          className="truncate rounded bg-slate-900/90 px-2 py-1"
                          title={name}
                        >
                          {name}
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <p className="mt-2 text-[11px] text-slate-500">UTF-8 / ASCII</p>
                  )}
                </div>
              </div>
            )}
          </div>
        )}
      </div>
    </aside>
  );
};

const HighlightedComment: React.FC<{
  text: string;
  hints: PasswordHintMatch[];
  candidates: string[];
}> = ({ text, hints, candidates }) => {
  // 优先使用后端返回的精确 UTF-16 命中区间，避免 `"1"` / `"a"` 等短密码把整段注释误标黄
  const validRanges = hints
    .filter((h) => h.start >= 0 && h.end > h.start && h.end <= text.length)
    .sort((a, b) => a.start - b.start);

  if (validRanges.length > 0) {
    const merged: Array<{ start: number; end: number }> = [];
    for (const r of validRanges) {
      const prev = merged[merged.length - 1];
      if (!prev || r.start >= prev.end) {
        merged.push({ start: r.start, end: r.end });
      } else if (r.end > prev.end) {
        prev.end = r.end;
      }
    }
    const nodes: React.ReactNode[] = [];
    let cursor = 0;
    merged.forEach((r, idx) => {
      if (r.start > cursor) {
        nodes.push(
          <React.Fragment key={`t-${idx}`}>{text.slice(cursor, r.start)}</React.Fragment>
        );
      }
      nodes.push(
        <mark
          key={`m-${idx}`}
          className="rounded bg-amber-400/25 px-1 py-0.5 text-amber-200 ring-1 ring-amber-400/40"
        >
          {text.slice(r.start, r.end)}
        </mark>
      );
      cursor = r.end;
    });
    if (cursor < text.length) {
      nodes.push(<React.Fragment key="tail">{text.slice(cursor)}</React.Fragment>);
    }
    return <>{nodes}</>;
  }

  if (candidates.length === 0) return <>{text}</>;
  const escaped = candidates
    .filter((c) => c.length >= 2)
    .sort((a, b) => b.length - a.length)
    .map((c) => c.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  if (escaped.length === 0) return <>{text}</>;
  const regex = new RegExp(`(${escaped.join("|")})`, "g");
  const parts = text.split(regex);
  const candSet = new Set(candidates);

  return (
    <>
      {parts.map((part, idx) =>
        candSet.has(part) ? (
          <mark
            key={idx}
            className="rounded bg-amber-400/25 px-1 py-0.5 text-amber-200 ring-1 ring-amber-400/40"
          >
            {part}
          </mark>
        ) : (
          <React.Fragment key={idx}>{part}</React.Fragment>
        )
      )}
    </>
  );
};
