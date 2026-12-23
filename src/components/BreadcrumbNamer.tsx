import React, { useEffect, useState } from "react";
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
  const [multiMode, setMultiMode] = useState(false);
  const [selectedIndices, setSelectedIndices] = useState<number[]>(suggested);
  const [draftName, setDraftName] = useState<string>(task.customOutputName ?? "");

  useEffect(() => {
    setSelectedIndices(task.inspection.breadcrumb.suggestedIndices);
    setDraftName(task.customOutputName ?? "");
  }, [task.id, task.inspection.breadcrumb.suggestedIndices, task.customOutputName]);

  const applyIndices = (nextIndices: number[]) => {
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
    setSelectedIndices(suggested);
    const defaultJoined = suggested
      .map((i) => segments[i])
      .filter(Boolean)
      .join(" ");
    setDraftName(defaultJoined);
    onChangeOutputName(task.id, defaultJoined || null);
  };

  return (
    <div className="space-y-2.5">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wider text-slate-400">
          <FolderEdit className="h-3.5 w-3.5" />
          <span>面包屑命名 / 空壳剥离</span>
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
        {segments.length > 0 ? (
          <>
            <div className="mb-1.5 text-[10px] text-slate-500">
              检测到 {segments.length} 层单链空壳目录（点击胶囊{multiMode ? "多选拼接" : "单选"}输出名，解压时自动剥离冗余套壳）：
            </div>
            <div className="flex flex-wrap items-center gap-1">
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
          </>
        ) : (
          <div className="text-[11px] text-slate-500">
            未检测到多层单链空壳目录，可直接在下方微调输出文件夹/重命名基础名。
          </div>
        )}

        {/* 手动微调输入框 */}
        <div className="mt-2.5 flex items-center gap-1.5">
          <input
            type="text"
            value={draftName}
            onChange={(e) => {
              const val = e.target.value;
              setDraftName(val);
              onChangeOutputName(task.id, val.trim() ? val : null);
            }}
            placeholder="留空则使用压缩包默认名..."
            className="h-7 flex-1 rounded-lg border border-slate-700/80 bg-slate-900 px-2 text-[11px] text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
          />
          <button
            type="button"
            onClick={handleReset}
            title="重置为智能推荐名"
            className="rounded-lg border border-slate-800 p-1.5 text-slate-400 hover:bg-slate-800 hover:text-white"
          >
            <RotateCcw className="h-3 w-3" />
          </button>
        </div>
      </div>
    </div>
  );
};
