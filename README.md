# SmartExtractor

面向 Windows 10/11 的轻量级绿色便携批量解压与整理工具，基于 **Tauri v2 + Rust + React + Tailwind CSS** 构建，专为**网盘资源、日区 GAL（Shift-JIS）、Fanbox 合集、视频/图种伪装包以及加密 / 分卷 / 套娃压缩包**场景设计。

> 核心思路：底层调用成熟的 `7z.exe` 与 `UnRAR.exe`，Rust 负责调度、识别、安全防护与目录整理；所有配置、密码本与 WebView2 缓存统一保存在 `.exe` 同级 `data/` 目录，**不写入 `%APPDATA%` / `%LOCALAPPDATA%`**，整夹拷贝即可迁移。

---

## 主要功能

### 1. 纯绿色便携 & 双引擎路由
* **全数据同级存储**：启动自动校验同级目录写权限，通过 `WebviewWindowBuilder::data_directory` 将 WebView2 缓存定向至 `data/webview2/`；JSON 持久化采用临时文件原子 `rename` 替换；支持单实例运行及拖入 `.exe` 图标入队。
* **7z + UnRAR 双引擎**：默认优先调用 `7z.exe`（自动校验版本与 `-mcp=` 支持），RAR 失败自动 fallback 至 `UnRAR.exe`（可开关强制 RAR 直用 UnRAR）；并发队列实时解析进度与吞吐速度，全程 `CREATE_NO_WINDOW` 隐藏黑框。
* **克制高效的桌面界面**：顶部快捷控制条一键全局切换「拍平输出 / 过滤预设 / 聪明套娃 / 编码 / 优先日文 / 移入回收站」，队列默认全宽固定列宽展示，右侧详情面板与底部运行日志抽屉按需折叠；全局接管 WebView2 原生右键菜单与无用浏览器快捷键。

### 2. 魔数识包 + 视频/图种极速剥壳 + 编码自适应
* **魔数识别与黑名单**：读文件头前 300 字节识别无后缀 / 假后缀（ZIP、7Z、RAR4、RAR5、GZIP、XZ、ZSTD、BZIP2、TAR），不改动原文件名；目录扫描自动跳过 `.docx` / `.xlsx` / `.apk` / `.jar` / `.epub` / `.vsix` 等 ZIP 封装文档与应用包。
* **结构化媒体伪装探测（`< 0.2ms` 零全盘扫描）**：通过 MP4 顶层 atom 跳转、PNG chunk 跳转至 `IEND`、JPEG 尾 EOCD 双签名校验，精准识别 MP4 视频伪装（兼容尾部追加 `mdat` 防检测混淆字节）与 PNG/JPG 图种，支持零拷贝预读内部目录与解压时自动流式剥壳。
* **Shift-JIS / GBK 自动编码识别**：解析 ZIP 中央目录（兼容 ZIP64 EOCD 与 Info-ZIP `0x7075` 扩展头），过滤纯 ASCII 路径后拼接全部非 UTF-8 文件名与注释字节，结合 `chardetng`、全角假名特征与半角片假名惩罚机制精准区分 Shift-JIS / GBK / Big5 / EUC-KR，自动下发 `-mcp=` 代码页。

### 3. 5 级分层自动试密 + 右侧注释高亮 + 本地明文密码本
* **注释读取与密码高亮**：支持 ZIP EOCD、`7z l -slt`（含多行注释）与 `UnRAR` 注释提取；内置中/日/英密码提示正则高亮，支持一键复制、试密、加入密码本。
* **极速单文件验证，绝不堵死队列**：
  * 加密文件名头（7z `-mhe=on` / RAR5 `-hp`）用 `l` 命令毫秒级验证，解锁后自动补读目录树与注释。
  * 仅加密内容时，固实包（`Solid = +`）严格选 `Block = 0` 物理首个加密文件，非固实包选最小单文件执行单文件 `t` 探测；自动区分坏包与密码错，坏包立即中止试密。
  * **试密优先级**：`注释候选` → `直接父目录名（过滤泛用名）` → `压缩包主干名` → `同目录旁车 .txt` → `本地明文 data/passwords.json（按历史命中降序）`。未命中仅挂起当前行供行内输入，其余任务并发继续。

### 4. 乱名分卷识别 + 零拷贝硬链接虚拟重组
* 二进制解析 **RAR5** 精确 0-based `volume number`、**RAR4** `MHD_FIRSTVOLUME`、**WinZip Split ZIP**（`.z01`~`.zNN` + 改后缀末卷如 `.EBUP`，自动校验 EOCD 卷数并硬链接为 `.z01..` + `.zip` 入口）以及 7z / ZIP 等长切片。
* 优先在源包同卷隐藏目录用 `hard_link` 零拷贝虚拟重组，0 额外空间且不改原文件，解压结束自动清理；非 NTFS（exFAT / SMB 等）提供弹窗手动排序与「临时复制 / 原地重命名」降级选项。

### 5. 迷你 WizTree 过滤 + 智能拍平（保护游戏）+ 聪明套娃
* **迷你 WizTree 过滤**：按视频 / 图片 / 音频 / 工程原稿 / 文档 / 其他 / 垃圾统计体积占比并支持自定义预设（`data/presets.json`），解压时通过 UTF-8 `@listfile.txt` 精准提取，未勾选文件绝不落盘；真套娃外壳自动延后至最内层生效。
* **智能拍平与游戏本体熔断保护**：
  * 拍平前自动检测 `.exe` / `.dll` / `.rpgmvp` / `.xp3` / `.rpa` / `package.json + www` 等游戏或程序结构，**一旦识别自动跳过拍平保护完整游戏目录**。
  * 对视频/图片合集彻底拍平：在拖入根目录边界内自动上提单包空壳子目录并清理空壳；遇 `1.mp4`、`1014(1).mp4`、`cleaned_MiniMax_*`、`ComfyUI_*` 等无意义或机器生成文件名时，自动借用语义父目录名编号重命名（如 `2026.9.2 雛鶴あい_01.mp4`）；统一清洗 Windows 非法字符、规避保留设备名并以 `\\?\` 兜底长路径。
* **聪明套娃递归**：自动连解多层套娃及「MP4 伪装 → PNG 图种」组合链，逐层重新识码并继承密码与新增 `.txt` 线索；`.tar.*` 透明展开不耗深度配额；遇游戏本体或大量图片立即停止递归并提供「手动解压子包」入口；内置 SHA-256 防自引用死循环。

---

## 便携运行目录

```text
SmartExtractor/
├── SmartExtractor.exe          # 绿色单文件主程序
├── tools/                      # 优先读取：放入 7z.exe, 7z.dll, UnRAR.exe
│   ├── 7z.exe
│   ├── 7z.dll
│   └── UnRAR.exe
└── data/                       # 首次运行自动生成
    ├── config.json             # 应用设置
    ├── passwords.json          # UTF-8 明文 JSON 高频密码本（可直接编辑/迁移）
    ├── presets.json            # 迷你 WizTree 过滤预设
    └── webview2/               # WebView2 便携缓存目录
```

> 若 `tools/` 目录未放置引擎，程序会自动回退探测 Windows 注册表、默认安装路径（`C:\Program Files\7-Zip`、`C:\Program Files\WinRAR`）及系统 `PATH`。推荐使用 **7-Zip 22.00+** 以完整支持 `-mcp=` 代码页参数。

---

## 开发与构建

### 环境要求
* Windows 10 / 11（已安装 WebView2 Runtime）
* Rust 稳定版（MSVC 工具链）
* Node.js 20+ 与 npm

### 常用命令

```powershell
# 安装前端依赖
npm install

# 运行 Rust 单元测试
cargo test --manifest-path src-tauri/Cargo.toml

# 本地开发
npm run tauri dev

# 构建 Release 绿色便携版（bundle.active = false，直接输出单文件 .exe）
npm run tauri build
```

> 若 PowerShell 执行策略拦截 `npm.ps1`，改用 `npm.cmd install` / `npm.cmd run tauri build`。

编译产物：`src-tauri/target/release/SmartExtractor.exe`。

---

## 目录结构

```text
SmartExtractor/
├── src/                                  # React + TypeScript + Tailwind CSS 前端
│   ├── main.tsx                          # 全局右键与浏览器快捷键拦截
│   ├── App.tsx                           # 主界面、全局快捷控制条、Tauri 原生拖放
│   ├── types.ts                          # 前后端 IPC 类型定义
│   └── components/
│       ├── QueueTable.tsx                # 固定列宽队列、实时进度、行内密码与子包入口
│       ├── CommentPanel.tsx              # 可折叠右侧详情与注释密码高亮面板
│       ├── WizTreeFilter.tsx             # 迷你 WizTree 体积分布与预设管理
│       ├── BreadcrumbNamer.tsx           # 单链空壳面包屑单选/多选拼名
│       ├── VolumeReorderModal.tsx        # 分卷排序与非 NTFS 降级弹窗
│       ├── PasswordBookModal.tsx         # 明文密码本管理与批量导入弹窗
│       ├── LogDrawer.tsx                 # 可折叠底部实时运行日志抽屉
│       └── ContextMenu.tsx               # 全局自定义右键菜单
└── src-tauri/
    ├── tauri.conf.json                   # bundle.active = false, app.windows = []
    └── src/
        ├── lib.rs                        # 单实例、动态便携窗口与 Tauri IPC 命令
        ├── paths.rs                      # 便携路径解析、写权限检测与 JSON 原子写入
        ├── config.rs                     # 配置、密码本与过滤预设结构
        ├── engine/                       # 7z.exe / UnRAR.exe 双引擎封装与实时进度流
        ├── scanner/                      # 魔数 + MP4/PNG/JPEG 伪装探测、分卷硬链接重组
        ├── inspect/                      # ZIP 编码/嵌入预读、多源注释、目录树与 WizTree
        ├── password/                     # 5 级分层快速试密链与明文密码本存储
        └── pipeline/                     # 过滤解压、流式剥壳、聪明套娃与拍平防毁游戏
```
