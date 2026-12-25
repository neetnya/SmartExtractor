import React, { useEffect, useRef, useState } from "react";
import { ChevronRight, FolderEdit, RotateCcw } from "lucide-react";
import { QueueTask } from "../types";

interface BreadcrumbNamerProps {
  task: QueueTask;
  onChangeOutputName: (taskId: string, customOutputName: string | null) => void;
}

export const BreadcrumbNamer: React.FC<BreadcrumbNamerProps> = ({
  task,
  onChangeOutputName,
}) => {
  const segments = task.inspection.breadcrumb.segments;
  const suggested = task.inspection.breadcrumb.suggestedIndices;
  const segmentsKey = segments.join("\u0000");
  const suggestedKey = suggested.join(",");

  const [multiMode, setMultiMode] = useState(false);
  const [selectedIndices, setSelectedIndices] = useState<number[]>(suggested);
  const [draftName, setDraftName] = useState<string>(task.customOutputName ?? "");

  const isFocusedRef = useRef(false);
  const isComposingRef = useRef(false);
  const debounceTimerRef = useRef<number | null>(null);

  // 仅在切换任务或目录树面包屑结构本身刷新时重置选中胶囊，绝不因自身 IPC 回写覆盖用户多选状态
  useEffect(() => {
    setSelectedIndices(suggested);
    setDraftName(task.customOutputName ?? "");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [task.id, segmentsKey, suggestedKey]);

  // 后台异步预读补齐推荐名且输入框未聚焦时，同步最新输出名
  useEffect(() => {
    if (!isFocusedRef.current) {
      setDraftName(task.customOutputName ?? "");
    }
  }, [task.customOutputName]);

  useEffect(() => {
    return () => {
      if (debounceTimerRef.current !== null) {
        window.clearTimeout(debounceTimerRef.current);
      }
    };
  }, []);

  const commitName = (val: string) => {
    if (debounceTimerRef.current !== null) {
      window.clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }
    const trimmed = val.trim();
    onChangeOutputName(task.id, trimmed ? trimmed : null);
  };

  const scheduleCommit = (val: string) => {
    if (debounceTimerRef.current !== null) {
      window.clearTimeout(debounceTimerRef.current);
    }
    debounceTimerRef.current = window.setTimeout(() => {
      debounceTimerRef.current = null;
      const trimmed = val.trim();
      onChangeOutputName(task.id, trimmed ? trimmed : null);
    }, 300);
  };

  const applyIndices = (nextIndices: number[]) => {
    if (debounceTimerRef.current !== null) {
      window.clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }
    const sorted = [...nextIndices].sort((a, b) => a - b);
    setSelectedIndices(sorted);
    if (sorted.length === 0) {
      setDraftName("");
      onChangeOutputName(task.id, null);
      return;
    }
    const joined = sorted.map((i) => segments[i]).filter(Boolean).join(" ");
    setDraftName(joined);
    onChangeOutputName(task.id, joined);
  };

  const handleClickSegment = (idx: number) => {
    if (!multiMode) {
      applyIndices([idx]);
    } else {
      if (selectedIndices.includes(idx)) {
        applyIndices(selectedIndices.filter((i) => i !== idx));
      } else {
        applyIndices([...selectedIndices, idx]);
      }
    }
  };

  const handleReset = () => {
    if (debounceTimerRef.current !== null) {
      window.clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }
    setSelectedIndices(suggested);
    const defaultJoined = suggested
      .map((i) => segments[i])
      .filter(Boolean)
      .join(" ");
    setDraftName(defaultJoined);
    // 传 null 清除手动覆盖标记，恢复自动命名与空壳上提策略
    onChangeOutputName(task.id, null);
  };

  return (
    <div className="space-y-2.5">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wider text-slate-400">
          <FolderEdit className="h-3.5 w-3.5" />
          <span>输出命名</span>
        </div>
        {segments.length > 1 && (
          <div className="inline-flex rounded-md border border-slate-800 bg-slate-950 p-0.5 text-[10px]">
            <button
              type="button"
              onClick={() => setMultiMode(false)}
              className={`rounded px-1.5 py-0.5 transition ${
                !multiMode ? "bg-indigo-600 text-white" : "text-slate-400 hover:text-slate-200"
              }`}
            >
              单选
            </button>
            <button
              type="button"
              onClick={() => setMultiMode(true)}
              className={`rounded px-1.5 py-0.5 transition ${
                multiMode ? "bg-indigo-600 text-white" : "text-slate-400 hover:text-slate-200"
              }`}
            >
              多选拼名
            </button>
          </div>
        )}
      </div>

      <div className="rounded-xl border border-slate-800 bg-slate-950/70 p-2.5">
        {segments.length > 0 && (
          <div className="mb-2 flex flex-wrap items-center gap-1">
            {segments.map((seg, idx) => {
              const active = selectedIndices.includes(idx);
              return (
                <React.Fragment key={`${idx}-${seg}`}>
                  {idx > 0 && <ChevronRight className="h-3 w-3 shrink-0 text-slate-600" />}
                  <button
                    type="button"
                    onClick={() => handleClickSegment(idx)}
                    className={`max-w-full truncate rounded-full px-2.5 py-0.5 text-[11px] transition ${
                      active
                        ? "bg-indigo-500/25 font-medium text-indigo-200 ring-1 ring-indigo-400/60"
                        : "bg-slate-900 text-slate-400 ring-1 ring-slate-800 hover:bg-slate-800 hover:text-slate-200"
                    }`}
                    title={seg}
                  >
                    {seg}
                  </button>
                </React.Fragment>
              );
            })}
          </div>
        )}

        {/* 手动微调输入框（支持空格与中日文 IME 组词，防抖提交） */}
        <div className="flex items-center gap-1.5">
          <input
            type="text"
            value={draftName}
            onFocus={() => {
              isFocusedRef.current = true;
            }}
            onBlur={(e) => {
              isFocusedRef.current = false;
              commitName(e.target.value);
            }}
            onCompositionStart={() => {
              isComposingRef.current = true;
            }}
            onCompositionEnd={(e) => {
              isComposingRef.current = false;
              scheduleCommit(e.currentTarget.value);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !isComposingRef.current) {
                commitName(e.currentTarget.value);
                e.currentTarget.blur();
              }
            }}
            onChange={(e) => {
              const val = e.target.value;
              setDraftName(val);
              if (!isComposingRef.current) {
                scheduleCommit(val);
              }
            }}
            placeholder="自定义输出名..."
            className="h-7 flex-1 rounded-lg border border-slate-700/80 bg-slate-900 px-2 text-[11px] text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
          />
          <button
            type="button"
            onClick={handleReset}
            title="重置为自动推荐命名"
            className="rounded-lg border border-slate-800 p-1.5 text-slate-400 hover:bg-slate-800 hover:text-white"
          >
            <RotateCcw className="h-3 w-3" />
          </button>
        </div>
      </div>
    </div>
  );
};
