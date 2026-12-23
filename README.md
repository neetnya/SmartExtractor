# SmartExtractor

面向 Windows 10/11 的轻量级绿色便携批量解压与整理工具，基于 **Tauri v2 + Rust + React + Tailwind CSS** 构建，专为**网盘资源、日区 GAL（Shift-JIS）、Fanbox 合集以及加密 / 分卷 / 套娃压缩包**场景设计。

> 核心设计理念：底层解压引擎直接调用成熟的 `7z.exe` 与 `UnRAR.exe`，Rust 负责调度、识别、安全与整理，WebView2 提供克制高效的桌面 GUI；所有配置、密码本与浏览器缓存均存于 `.exe` 同级 `data/` 目录，**绝不写入 `%APPDATA%` / `%LOCALAPPDATA%`**，拷贝文件夹即可跨机无损迁移。

---

## 核心特性

### 1. 纯绿色便携 & 双引擎路由
* **全数据同级存储**：启动时自动校验 `.exe` 同级目录写权限，通过 `WebviewWindowBuilder::data_directory` 将 WebView2 缓存定向至 `data/webview2/`；JSON 持久化统一采用「临时文件 → 原子 `rename`」防止断电写空；支持单实例运行及拖文件到 `.exe` 图标直接入队。
* **7z + UnRAR 双引擎**：默认所有格式优先走 `7z.exe`（自动探测版本号并兼容 `-mcp=` 参数），RAR 失败或校验异常时自动 fallback 至 `UnRAR.exe`（也支持开关强制 RAR 直走 UnRAR）；支持并发队列与实时速度/进度显示，全程隐藏子进程黑框（`CREATE_NO_WINDOW`）。
* **接管原生右键与快捷键**：全局禁用 WebView2 默认右键菜单与 `F5` / `Ctrl+R` / `Ctrl+P` / `Ctrl+S`，提供自定义右键菜单（队列行操作、输入框复制/粘贴/全选、注释选中文本试密/加入密码本）。

### 2. 文件头魔数识别 & 日区编码自适应
* **魔数识包**：仅读取文件头前 300 字节识别无后缀 / 假后缀（ZIP、7Z、RAR4、RAR5、GZIP、XZ、ZSTD、BZIP2、TAR），标记 `[无后缀 → ZIP]` / `[假后缀 .dat → 7Z]` 且不改动原文件名。
* **防误判黑名单**：递归扫描文件夹时自动跳过 `.docx` / `.xlsx` / `.pptx` / `.apk` / `.jar` / `.epub` / `.vsix` 等 ZIP 封装容器（单文件直拖时按需处理）；不做图种/视频种尾部扫描。
* **Shift-JIS / GBK 自动转码**：解析 ZIP 中央目录（兼容 ZIP64 EOCD 与 Info-ZIP `0x7075` 扩展头），剔除纯 ASCII 路径后拼接全部非 UTF-8 文件名与注释字节交由 `chardetng` + 全角假名/半角片假名惩罚机制与「优先日文 CP932」开关二次校验，并自动映射 `-mcp=932/936/950/949`。

### 3. 右侧注释 + 5 级分层自动试密链 + 本地明文密码本
* **注释秒开与密码高亮**：支持 ZIP EOCD、`7z l -slt`（含多行注释）与 `UnRAR` 注释读取；内置中/日/英密码提示正则高亮，支持一键复制、一键填入当前包试密、一键入库。
* **极速试密，绝不堵死队列**：
  * **加密文件名头**（7z `-mhe=on` / RAR5 `-hp`）：使用 `7z l` / `UnRAR l` 毫秒级验证，解锁后自动补跑目录树、注释、WizTree 与面包屑。
  * **仅加密内容**：固实包（`Solid = +`）严格选取物理首个加密条目（`Block = 0`），非固实包选最小单文件执行单文件 `t` 验证，严禁对大包全量测试；同时区分坏包与密码错误，坏包立即终止试密。
  * **试密优先级**：`注释正则候选` → `直接父文件夹名（自动过滤 Downloads/下载/Desktop 等）` → `压缩包主干名` → `同目录旁车 .txt` → `本地明文 data/passwords.json（按历史命中次数降序）`。
  * 全部未命中仅黄标挂起当前行（支持行内输入密码重试），其余队列并发继续。

### 4. 乱名分卷识别 + 零拷贝硬链接虚拟重组
* 二进制解析 **RAR5** Main Archive Header 精确 0-based `volume number`、**RAR4** `MHD_VOLUME` / `MHD_FIRSTVOLUME`，并结合同目录等长无魔数切片特征归组 7z / ZIP 乱名分卷。
* 优先在源包同卷隐藏临时目录（`.se_tmp_vol_*`）使用 `hard_link` 规范化虚拟重组，**0 字节额外空间、0 拷贝耗时、不改原文件**，解压完成自动清理。
* 遇到 exFAT / FAT32 / SMB / 网盘挂载盘不支持硬链接时，通过「分卷排序与重组弹窗」提供手动排序、踢出误判、追加同目录切片，以及「临时复制重组」或「确认原地规范化重命名」降级方案。

### 5. 迷你 WizTree 过滤 + 面包屑拼名 + 拍平防重名 + 聪明套娃
* **迷你 WizTree 过滤**：按视频 / 图片 / 音频 / 工程原稿 / 文档 / 其他 / 系统垃圾统计文件数与解压后体积占比，支持自定义预设（存于 `data/presets.json`）。解压时通过 UTF-8 `@listfile.txt` 精准提取，**未勾选文件绝不落盘**；真套娃外壳自动将过滤延后至最内层生效。
* **单链空壳面包屑**：检测多层单链空壳路径，默认跳过 `video`/`pic`/`img` 等通用末层高亮语义层，支持「单选 / 多选拼名」与输入框微调，解压时自动剥离冗余套壳。
* **拍平输出与借父目录防重名**：适用于 Fanbox 等“只要视频、去深层目录”场景；遇 `1.mp4`、`01.mp4`、`video.mp4` 等无意义名或目标重名时，自动向上跳过通用目录借用语义父目录名并编号（如 `06.21爱丽丝_01.mp4`）；内置 Windows 非法字符清洗、保留设备名规避与 `\\?\` 长路径兜底。
* **聪明套娃递归（防误拆游戏本体）**：仅扫描每层新产物，真套娃自动继续递归并继承密码与外层新解出的 `.txt` 线索、逐层重新识码；`.tar.gz`/`.tar.xz`/`.tar.zst` 透明展开不消耗深度配额；遇 `.exe`/`.dll`/`.xp3`/`.pfs`/`.arc`/`.rpa` 或大量图片立即停止递归并提示「检测到内含子压缩包，点击手动解压」；内置 SHA-256 防自引用死循环。
* **队列与实时日志**：支持「清空列表」「清已完成」，底部可折叠运行日志抽屉支持按级别筛选、关键字检索、一键复制与清空。

---

## 便携运行目录结构

```text
SmartExtractor/
├── SmartExtractor.exe          # 绿色单文件主程序
├── tools/                      # 可选（最高优先级）：放置 7z.exe, 7z.dll, UnRAR.exe
│   ├── 7z.exe
│   ├── 7z.dll
│   └── UnRAR.exe
└── data/                       # 首次运行自动创建，全部用户数据均在此
    ├── config.json             # 应用设置（并发数、编码倾向、套娃深度、回收站收尾等）
    ├── passwords.json          # UTF-8 明文 JSON 高频密码本（可直接文本编辑或整夹迁移）
    ├── presets.json            # 迷你 WizTree 过滤预设
    └── webview2/               # WebView2 便携缓存目录
```

> **外置引擎说明**：程序优先读取 `.exe` 同级 `tools/` 目录下的 `7z.exe`（需连同 `7z.dll` 一起放入，推荐 **7-Zip 22.00+** 以支持 `-mcp=` 代码页参数）与 `UnRAR.exe`；若 `tools/` 中未放置，会自动回退探测系统注册表、默认安装路径（`C:\Program Files\7-Zip`、`C:\Program Files\WinRAR`）与系统 `PATH`。

---

## 开发与构建

### 环境要求
* Windows 10 / 11（已安装 WebView2 Runtime）
* Rust 稳定版（含 MSVC Build Tools）
* Node.js 20+ 与 npm

### 常用命令

```powershell
# 安装前端依赖
npm install

# 运行 Rust 单元测试
cargo test --manifest-path src-tauri/Cargo.toml

# 本地开发模式（Debug 下默认数据目录指向工程根目录 data/，避免 cargo clean 误删）
npm run tauri dev

# 构建 Release 绿色便携版（已设置 bundle.active = false，不生成 MSI/NSIS 安装包）
npm run tauri build
```

> **Windows PowerShell 提示**：若系统执行策略拦截了 `npm.ps1`，改用 `npm.cmd install` / `npm.cmd run tauri build` 即可。

编译产物位置：`src-tauri/target/release/SmartExtractor.exe`。

---

## 项目目录概览

```text
SmartExtractor/
├── src/                                  # React + TypeScript + Tailwind CSS 前端
│   ├── main.tsx                          # 全局右键与无用浏览器快捷键拦截
│   ├── App.tsx                           # 主界面、Tauri 原生拖放、事件流与工具栏
│   ├── types.ts                          # 前后端 IPC 类型定义
│   └── components/
│       ├── QueueTable.tsx                # 队列列表、实时进度、行内密码与子包提示
│       ├── CommentPanel.tsx              # 右侧注释密码高亮 + WizTree/面包屑标签面板
│       ├── WizTreeFilter.tsx             # 迷你 WizTree 体积占比勾选与预设管理
│       ├── BreadcrumbNamer.tsx           # 单链空壳面包屑单选/多选拼名
│       ├── VolumeReorderModal.tsx        # 乱名分卷排序与非 NTFS 降级弹窗
│       ├── PasswordBookModal.tsx         # 明文密码本增删/检索/批量导入弹窗
│       ├── LogDrawer.tsx                 # 可折叠底部实时运行日志抽屉
│       └── ContextMenu.tsx               # 全局轻量自定义右键菜单
└── src-tauri/
    ├── tauri.conf.json                   # bundle.active = false, app.windows = []
    └── src/
        ├── lib.rs                        # 单实例、动态窗口 data_directory 绑定与 IPC 命令
        ├── paths.rs                      # 便携路径解析、写权限校验与 JSON 原子写入
        ├── config.rs                     # 配置、明文密码本与预设数据结构
        ├── engine/                       # 7z.exe / UnRAR.exe 双引擎封装与实时进度解析
        ├── scanner/                      # 文件头魔数识别（含黑名单）与乱名分卷硬链接重组
        ├── inspect/                      # ZIP 编码探测、多源注释解析、目录树/WizTree/面包屑
        ├── password/                     # 5 级分层快速试密链与明文密码本持久化
        └── pipeline/                     # 过滤解压、聪明套娃递归、拍平防重名与路径清洗
```
