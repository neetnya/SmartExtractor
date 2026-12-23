import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./index.css";

// 全局硬拦截 WebView2 默认右键菜单
window.addEventListener(
  "contextmenu",
  (e) => {
    e.preventDefault();
  },
  { capture: false }
);

// 禁用无用浏览器快捷键（F5 / Ctrl+R / Ctrl+Shift+R / Ctrl+P / Ctrl+S），
// 同时严格保留中文/日文 IME 组合输入与输入框内的 Ctrl+C / V / A / Z / X
window.addEventListener("keydown", (e) => {
  if (e.isComposing) return;

  const key = e.key.toLowerCase();
  const ctrlOrMeta = e.ctrlKey || e.metaKey;

  if (
    e.key === "F5" ||
    (ctrlOrMeta && key === "r") ||
    (ctrlOrMeta && key === "p") ||
    (ctrlOrMeta && key === "s")
  ) {
    e.preventDefault();
    e.stopPropagation();
  }
});

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>
);
