import React, { useState } from "react";
import { BookmarkPlus, Filter, Layers2, Sparkles, Trash2 } from "lucide-react";
import { FilterPreset, QueueTask } from "../types";
import { formatBytes } from "./QueueTable";

interface WizTreeFilterProps {
  task: QueueTask;
  presets: FilterPreset[];
  onUpdateOptions: (
    taskId: string,
    patch: {
      selectedCategories?: string[];
      excludePatterns?: string[];
      activePresetId?: string;
      flattenOutput?: boolean;
    }
  ) => void;
  onSavePreset: (preset: FilterPreset) => Promise<void>;
  onDeletePreset: (presetId: string) => Promise<void>;
}

const ALL_CATEGORIES = ["video", "image", "audio", "project", "document", "other", "junk"];

const CATEGORY_COLORS: Record<string, string> = {
  video: "bg-indigo-500",
  image: "bg-sky-400",
  audio: "bg-emerald-400",
  project: "bg-fuchsia-400",
  document: "bg-amber-400",
  other: "bg-slate-400",
  junk: "bg-rose-400",
};

const BUILTIN_IDS = new Set(["all", "video_only", "video_image", "no_junk"]);

export const WizTreeFilter: React.FC<WizTreeFilterProps> = ({
  task,
  presets,
  onUpdateOptions,
  onSavePreset,
  onDeletePreset,
}) => {
  const [savingPreset, setSavingPreset] = useState(false);
  const [presetName, setPresetName] = useState("");

  const stats = task.inspection.categoryStats;
  const totalSize = Math.max(
    1,
    stats.reduce((sum, s) => sum + s.totalSize, 0)
  );

  const selectedSet = new Set(task.selectedCategories);

  const applyPreset = (preset: FilterPreset) => {
    const cats =
      preset.id === "all"
        ? [...ALL_CATEGORIES]
        : preset.categories.length > 0
          ? [...preset.categories]
          : [...ALL_CATEGORIES];
    onUpdateOptions(task.id, {
      selectedCategories: cats,
      excludePatterns: preset.excludePatterns,
      activePresetId: preset.id,
    });
  };

  const toggleCategory = (cat: string) => {
    const next = new Set(selectedSet);
    if (next.has(cat)) {
      next.delete(cat);
    } else {
      next.add(cat);
    }
    onUpdateOptions(task.id, {
      selectedCategories: Array.from(next),
      activePresetId: "custom",
    });
  };

  const handleSaveNewPreset = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = presetName.trim();
    if (!trimmed) return;
    const id = `custom_${Date.now()}`;
    await onSavePreset({
      id,
      name: trimmed,
      categories: [...task.selectedCategories],
      excludePatterns: [...task.excludePatterns],
    });
    onUpdateOptions(task.id, { activePresetId: id });
    setPresetName("");
    setSavingPreset(false);
  };

  const selectedSummary = stats.reduce(
    (acc, s) => {
      if (selectedSet.has(s.category)) {
        acc.count += s.fileCount;
        acc.size += s.totalSize;
      }
      return acc;
    },
    { count: 0, size: 0 }
  );

  return (
    <div className="space-y-3">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-wider text-slate-400">
          <Filter className="h-3.5 w-3.5" />
          <span>迷你 WizTree 过滤</span>
        </div>
        <button
          type="button"
          onClick={() => setSavingPreset((v) => !v)}
          className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10px] text-indigo-400 hover:bg-indigo-500/15"
          title="将当前勾选保存为预设"
        >
          <BookmarkPlus className="h-3 w-3" />
          存预设
        </button>
      </div>

      {/* 套娃外壳提示 */}
      {task.inspection.isLikelyNestedShell && (
        <div className="flex items-start gap-1.5 rounded-lg border border-sky-500/30 bg-sky-500/10 px-2.5 py-2 text-[11px] text-sky-200">
          <Sparkles className="mt-0.5 h-3.5 w-3.5 shrink-0 text-sky-400" />
          <span>检测到真套娃外壳：下方过滤规则不会过滤中间层压缩包，将自动延后作用于最内层内容。</span>
        </div>
      )}

      {/* 一键预设胶囊 */}
      <div className="flex flex-wrap gap-1.5">
        {presets.map((p) => {
          const active = task.activePresetId === p.id;
          return (
            <div key={p.id} className="inline-flex items-center">
              <button
                type="button"
                onClick={() => applyPreset(p)}
                className={`rounded-md px-2 py-1 text-[11px] transition ${
                  active
                    ? "bg-indigo-600 text-white shadow-sm"
                    : "border border-slate-800 bg-slate-950/70 text-slate-300 hover:border-slate-700 hover:text-white"
                }`}
              >
                {p.name}
              </button>
              {!BUILTIN_IDS.has(p.id) && (
                <button
                  type="button"
                  onClick={() => void onDeletePreset(p.id)}
                  title="删除自定义预设"
                  className="-ml-1 rounded p-0.5 text-slate-500 hover:text-rose-400"
                >
                  <Trash2 className="h-2.5 w-2.5" />
                </button>
              )}
            </div>
          );
        })}
      </div>

      {savingPreset && (
        <form onSubmit={(e) => void handleSaveNewPreset(e)} className="flex items-center gap-1.5">
          <input
            type="text"
            value={presetName}
            onChange={(e) => setPresetName(e.target.value)}
            placeholder="预设名称（如 Fanbox 仅视频）"
            className="h-7 flex-1 rounded border border-slate-700 bg-slate-950 px-2 text-[11px] text-slate-100 focus:border-indigo-500 focus:outline-none"
          />
          <button
            type="submit"
            className="h-7 rounded bg-indigo-600 px-2.5 text-[11px] font-medium text-white hover:bg-indigo-500"
          >
            保存
          </button>
        </form>
      )}

      {/* 类别体积占比条 */}
      {stats.length > 0 ? (
        <div className="space-y-1.5 rounded-xl border border-slate-800 bg-slate-950/70 p-2.5">
          {stats.map((s) => {
            const checked = selectedSet.has(s.category);
            const ratio = Math.max(2, Math.round((s.totalSize / totalSize) * 100));
            return (
              <label
                key={s.category}
                className={`block cursor-pointer rounded-lg p-1.5 transition ${
                  checked ? "bg-slate-900/90" : "opacity-55 hover:opacity-80"
                }`}
              >
                <div className="flex items-center justify-between gap-2 text-[11px]">
                  <span className="flex items-center gap-2">
                    <input
                      type="checkbox"
                      checked={checked}
                      onChange={() => toggleCategory(s.category)}
                      className="h-3.5 w-3.5 accent-indigo-500"
                    />
                    <span className="font-medium text-slate-200">{s.label}</span>
                    <span className="text-[10px] text-slate-500">
                      ({s.fileCount} · {s.topExtensions.slice(0, 3).join(" ")})
                    </span>
                  </span>
                  <span className="shrink-0 font-mono text-[10px] text-slate-300">
                    {formatBytes(s.totalSize)}
                  </span>
                </div>
                <div className="mt-1 h-1 w-full overflow-hidden rounded-full bg-slate-800">
                  <div
                    className={`h-full rounded-full ${CATEGORY_COLORS[s.category] ?? "bg-slate-400"}`}
                    style={{ width: `${ratio}%` }}
                  />
                </div>
              </label>
            );
          })}
          <div className="flex items-center justify-between border-t border-slate-800/80 pt-1.5 text-[10px] text-slate-400">
            <span>将解压（未勾选绝不落盘）</span>
            <span className="font-mono text-indigo-300">
              {selectedSummary.count} 个 · {formatBytes(selectedSummary.size)}
            </span>
          </div>
        </div>
      ) : (
        <div className="rounded-xl border border-slate-800 bg-slate-950/60 p-3 text-[11px] text-slate-500">
          {task.inspection.headerEncrypted
            ? "加密头解锁后将自动展示类型体积分布；现在仍可预设过滤条件（如「只要视频」）。"
            : "尚未读取到文件列表（可点击右上刷新，或直接预设过滤条件）。"}
        </div>
      )}

      {/* 拍平输出开关 */}
      <label className="flex cursor-pointer items-start justify-between gap-2 rounded-xl border border-slate-800 bg-slate-950/70 p-2.5 transition hover:border-slate-700">
        <div className="flex items-start gap-2">
          <Layers2 className="mt-0.5 h-3.5 w-3.5 shrink-0 text-sky-400" />
          <div>
            <div className="text-[11px] font-medium text-slate-200">拍平输出（借父目录防重名）</div>
            <div className="mt-0.5 text-[10px] leading-relaxed text-slate-500">
              去除深层目录；遇 <code className="text-slate-400">1.mp4</code> 等无意义名时自动借语义父目录重命名并编号防冲突。
            </div>
          </div>
        </div>
        <input
          type="checkbox"
          checked={task.flattenOutput}
          onChange={(e) => onUpdateOptions(task.id, { flattenOutput: e.target.checked })}
          className="mt-0.5 h-3.5 w-3.5 shrink-0 accent-indigo-500"
        />
      </label>
    </div>
  );
};
