import React, { useEffect, useMemo, useRef, useState } from "react";
import { Copy, Search, Terminal, Trash2, X } from "lucide-react";
import { AppLogEntry } from "../types";

interface LogDrawerProps {
  open: boolean;
  logs: AppLogEntry[];
  onClose: () => void;
  onClear: () => void;
  onCopyAll: (text: string) => void;
}

export const LogDrawer: React.FC<LogDrawerProps> = ({
  open,
  logs,
  onClose,
  onClear,
  onCopyAll,
}) => {
  const [levelFilter, setLevelFilter] = useState<string>("all");
  const [keyword, setKeyword] = useState("");
  const containerRef = useRef<HTMLDivElement>(null);
  const isAtBottomRef = useRef(true);

  const filtered = useMemo(() => {
    const kw = keyword.trim().toLowerCase();
    return logs.filter((entry) => {
      if (levelFilter !== "all" && entry.level !== levelFilter) return false;
      if (
        kw &&
        !entry.message.toLowerCase().includes(kw) &&
        !entry.category.toLowerCase().includes(kw)
      ) {
        return false;
      }
      return true;
    });
  }, [logs, levelFilter, keyword]);

  const lastLogId = filtered.length > 0 ? filtered[filtered.length - 1].id : "";

  useEffect(() => {
    if (open) {
      isAtBottomRef.current = true;
      const el = containerRef.current;
      if (el) el.scrollTop = el.scrollHeight;
    }
  }, [open]);

  // 依赖最后一条日志 ID（避免达到 500 条上限后长度不变导致停滚），且仅在贴近底部时自动滚动不打断回看
  useEffect(() => {
    if (open && isAtBottomRef.current) {
      const el = containerRef.current;
      if (el) el.scrollTop = el.scrollHeight;
    }
  }, [open, lastLogId]);

  if (!open) return null;

  const handleCopy = () => {
    const formatted = filtered
      .map((l) => `[${l.timestamp}] [${l.level.toUpperCase()}] [${l.category}] ${l.message}`)
      .join("\n");
    onCopyAll(formatted);
  };

  return (
    <section className="flex h-52 shrink-0 flex-col border-t border-slate-800 bg-slate-950/95">
      <div className="flex items-center justify-between gap-2 border-b border-slate-800/80 bg-slate-900/80 px-4 py-1.5 text-xs">
        <div className="flex items-center gap-2">
          <Terminal className="h-3.5 w-3.5 text-indigo-400" />
          <span className="font-semibold text-slate-200">运行日志</span>
          <span className="rounded bg-slate-800 px-1.5 py-0.5 font-mono text-[10px] text-slate-400">
            {filtered.length} / {logs.length}
          </span>
          <div className="ml-2 flex items-center gap-1 text-[10px]">
            {[
              { id: "all", label: "全部" },
              { id: "info", label: "信息" },
              { id: "success", label: "成功" },
              { id: "warn", label: "警告" },
              { id: "error", label: "错误" },
            ].map((lv) => (
              <button
                key={lv.id}
                type="button"
                onClick={() => setLevelFilter(lv.id)}
                className={`rounded px-1.5 py-0.5 transition ${
                  levelFilter === lv.id
                    ? "bg-indigo-600 text-white"
                    : "text-slate-400 hover:bg-slate-800 hover:text-slate-200"
                }`}
              >
                {lv.label}
              </button>
            ))}
          </div>
        </div>

        <div className="flex items-center gap-2">
          <div className="relative">
            <Search className="pointer-events-none absolute left-2 top-1.5 h-3 w-3 text-slate-500" />
            <input
              type="text"
              value={keyword}
              onChange={(e) => setKeyword(e.target.value)}
              placeholder="过滤关键字..."
              className="h-6 w-40 rounded border border-slate-800 bg-slate-950 pl-6 pr-2 text-[11px] text-slate-200 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
            />
          </div>
          <button
            type="button"
            onClick={handleCopy}
            className="inline-flex items-center gap-1 rounded border border-slate-800 px-2 py-0.5 text-[11px] text-slate-300 hover:bg-slate-800"
            title="复制当前日志"
          >
            <Copy className="h-3 w-3" />
            复制
          </button>
          <button
            type="button"
            onClick={onClear}
            className="inline-flex items-center gap-1 rounded border border-slate-800 px-2 py-0.5 text-[11px] text-slate-400 hover:bg-rose-500/15 hover:text-rose-300"
            title="清空日志"
          >
            <Trash2 className="h-3 w-3" />
            清空
          </button>
          <button
            type="button"
            onClick={onClose}
            className="rounded p-1 text-slate-400 hover:bg-slate-800 hover:text-white"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>

      <div
        ref={containerRef}
        data-selectable="true"
        onScroll={(e) => {
          const el = e.currentTarget;
          isAtBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 28;
        }}
        className="flex-1 overflow-y-auto px-4 py-2 font-mono text-[11px] leading-relaxed"
      >
        {filtered.length === 0 ? (
          <div className="py-6 text-center text-slate-600">暂无匹配的日志记录</div>
        ) : (
          filtered.map((entry) => (
            <div
              key={entry.id}
              className="flex items-start gap-2 border-b border-slate-900/70 py-0.5 hover:bg-slate-900/50"
            >
              <span className="shrink-0 text-slate-600">{entry.timestamp}</span>
              <span
                className={`shrink-0 rounded px-1 text-[10px] ${
                  entry.level === "error"
                    ? "bg-rose-500/15 text-rose-300"
                    : entry.level === "warn"
                      ? "bg-amber-500/15 text-amber-300"
                      : entry.level === "success"
                        ? "bg-emerald-500/15 text-emerald-300"
                        : "bg-slate-800 text-sky-300"
                }`}
              >
                {entry.category}
              </span>
              <span
                className={`break-all ${
                  entry.level === "error"
                    ? "text-rose-300"
                    : entry.level === "warn"
                      ? "text-amber-200"
                      : entry.level === "success"
                        ? "text-emerald-200"
                        : "text-slate-300"
                }`}
              >
                {entry.message}
              </span>
            </div>
          ))
        )}
      </div>
    </section>
  );
};
