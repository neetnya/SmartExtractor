import React, { useEffect, useMemo, useState } from "react";
import {
  BookKey,
  Copy,
  FileUp,
  FolderOpen,
  Plus,
  Search,
  Trash2,
  X,
} from "lucide-react";
import { PasswordEntry } from "../types";

interface PasswordBookModalProps {
  open: boolean;
  passwords: PasswordEntry[];
  passwordsFilePath: string;
  onClose: () => void;
  onAdd: (password: string, note: string) => Promise<void>;
  onRemove: (password: string) => Promise<void>;
  onBulkImport: (rawText: string) => Promise<void>;
  onOpenFileLocation: () => void;
  onCopy: (text: string) => void;
}

export const PasswordBookModal: React.FC<PasswordBookModalProps> = ({
  open,
  passwords,
  passwordsFilePath,
  onClose,
  onAdd,
  onRemove,
  onBulkImport,
  onOpenFileLocation,
  onCopy,
}) => {
  const [query, setQuery] = useState("");
  const [newPwd, setNewPwd] = useState("");
  const [newNote, setNewNote] = useState("");
  const [showImport, setShowImport] = useState(false);
  const [bulkText, setBulkText] = useState("");

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return passwords;
    return passwords.filter(
      (p) => p.password.toLowerCase().includes(q) || p.note.toLowerCase().includes(q)
    );
  }, [passwords, query]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open) return null;

  const handleSubmitAdd = async (e: React.FormEvent) => {
    e.preventDefault();
    if (newPwd.length === 0) return;
    await onAdd(newPwd, newNote.trim());
    setNewPwd("");
    setNewNote("");
  };

  const handleSubmitImport = async () => {
    if (!bulkText.trim()) return;
    await onBulkImport(bulkText);
    setBulkText("");
    setShowImport(false);
  };

  return (
    <div
      onClick={onClose}
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/75 p-4 backdrop-blur-sm"
    >
      <div
        onClick={(e) => e.stopPropagation()}
        className="flex max-h-[84vh] w-full max-w-2xl flex-col overflow-hidden rounded-2xl border border-slate-700/80 bg-slate-900 shadow-2xl"
      >
        {/* 头部 */}
        <div className="flex items-center justify-between border-b border-slate-800 px-5 py-3.5">
          <div className="flex items-center gap-2">
            <BookKey className="h-4 w-4 text-amber-400" />
            <h2 className="text-sm font-semibold text-white">本地高频密码本</h2>
            <span className="rounded bg-slate-800 px-1.5 py-0.5 font-mono text-[10px] text-slate-300">
              {passwords.length} 条
            </span>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={onOpenFileLocation}
              title={passwordsFilePath}
              className="inline-flex items-center gap-1 rounded-lg border border-slate-700 px-2.5 py-1 text-[11px] text-slate-300 hover:bg-slate-800"
            >
              <FolderOpen className="h-3 w-3" />
              打开 passwords.json
            </button>
            <button
              type="button"
              onClick={onClose}
              className="rounded-lg p-1 text-slate-400 hover:bg-slate-800 hover:text-white"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        </div>

        {/* 新增与搜索 */}
        <div className="space-y-3 border-b border-slate-800/80 px-5 py-3.5 text-xs">
          <form onSubmit={(e) => void handleSubmitAdd(e)} className="flex items-center gap-2">
            <input
              type="text"
              value={newPwd}
              onChange={(e) => setNewPwd(e.target.value)}
              placeholder="输入新密码..."
              className="h-8 flex-1 rounded-lg border border-slate-700 bg-slate-950 px-2.5 text-xs text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
            />
            <input
              type="text"
              value={newNote}
              onChange={(e) => setNewNote(e.target.value)}
              placeholder="备注"
              className="h-8 w-44 rounded-lg border border-slate-700 bg-slate-950 px-2.5 text-xs text-slate-100 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
            />
            <button
              type="submit"
              className="inline-flex h-8 items-center gap-1 rounded-lg bg-indigo-600 px-3 text-xs font-medium text-white hover:bg-indigo-500"
            >
              <Plus className="h-3.5 w-3.5" />
              添加
            </button>
            <button
              type="button"
              onClick={() => setShowImport((v) => !v)}
              className="inline-flex h-8 items-center gap-1 rounded-lg border border-slate-700 bg-slate-800 px-2.5 text-xs text-slate-200 hover:bg-slate-700"
            >
              <FileUp className="h-3.5 w-3.5" />
              批量导入
            </button>
          </form>

          {showImport && (
            <div className="space-y-2 rounded-xl border border-slate-800 bg-slate-950/70 p-3">
              <div className="text-[11px] text-slate-400">
                每行一条，支持 <code className="text-slate-200">密码</code> 或{" "}
                <code className="text-slate-200">密码 # 备注</code>，自动去重：
              </div>
              <textarea
                rows={4}
                value={bulkText}
                onChange={(e) => setBulkText(e.target.value)}
                placeholder={"终点\n2dfan # 日区常用\n123456"}
                className="w-full rounded-lg border border-slate-700 bg-slate-900 p-2 font-mono text-xs text-slate-100 focus:border-indigo-500 focus:outline-none"
              />
              <div className="flex justify-end gap-2">
                <button
                  type="button"
                  onClick={() => setShowImport(false)}
                  className="rounded px-2.5 py-1 text-[11px] text-slate-400 hover:bg-slate-800"
                >
                  取消
                </button>
                <button
                  type="button"
                  onClick={() => void handleSubmitImport()}
                  className="rounded bg-emerald-600 px-3 py-1 text-[11px] font-medium text-white hover:bg-emerald-500"
                >
                  确认导入
                </button>
              </div>
            </div>
          )}

          <div className="relative">
            <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-slate-500" />
            <input
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="搜索密码或备注..."
              className="h-7 w-full rounded-lg border border-slate-800 bg-slate-950/80 pl-8 pr-3 text-xs text-slate-200 placeholder-slate-500 focus:border-indigo-500 focus:outline-none"
            />
          </div>
        </div>

        {/* 列表 */}
        <div className="flex-1 overflow-y-auto px-5 py-3">
          {filtered.length === 0 ? (
            <div className="py-12 text-center text-xs text-slate-500">
              {passwords.length === 0 ? "暂无密码记录" : "没有匹配结果"}
            </div>
          ) : (
            <table className="w-full border-collapse text-left text-xs">
              <thead className="text-[11px] text-slate-500">
                <tr className="border-b border-slate-800">
                  <th className="py-1.5">密码</th>
                  <th className="py-1.5">备注</th>
                  <th className="w-20 py-1.5 text-right">命中</th>
                  <th className="w-36 py-1.5 text-right">上次命中</th>
                  <th className="w-16 py-1.5 text-right">操作</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-slate-800/60">
                {filtered.map((entry) => (
                  <tr key={entry.password} className="hover:bg-slate-800/40">
                    <td className="py-2 pr-2 font-mono text-amber-200" data-selectable="true">
                      {entry.password}
                    </td>
                    <td className="max-w-[160px] truncate py-2 pr-2 text-slate-400" title={entry.note}>
                      {entry.note || "—"}
                    </td>
                    <td className="py-2 text-right font-mono text-emerald-400">{entry.hits}</td>
                    <td className="py-2 text-right font-mono text-[10px] text-slate-500">
                      {entry.lastUsed || "未使用"}
                    </td>
                    <td className="py-2 text-right">
                      <div className="flex items-center justify-end gap-1">
                        <button
                          type="button"
                          onClick={() => onCopy(entry.password)}
                          title="复制"
                          className="rounded p-1 text-slate-400 hover:bg-slate-800 hover:text-white"
                        >
                          <Copy className="h-3 w-3" />
                        </button>
                        <button
                          type="button"
                          onClick={() => void onRemove(entry.password)}
                          title="删除"
                          className="rounded p-1 text-slate-500 hover:bg-rose-500/15 hover:text-rose-400"
                        >
                          <Trash2 className="h-3 w-3" />
                        </button>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      </div>
    </div>
  );
};
