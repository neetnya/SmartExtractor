# SmartExtractor (Tauri v2 + Rust) 开发规格书

面向 Windows 10/11 的轻量级批量解压与整理工具，专为**网盘资源、日区 GAL（Shift-JIS）、Fanbox 合集与加密/分卷/套娃场景**设计。核心原则：**底层引擎直接调用成熟的 `7z.exe` / `UnRAR.exe`，Rust 专注调度、识别、安全与整理，Tauri v2 提供高颜值且交互克制的 GUI。**

## 1. 技术栈与硬性工程约束

* **框架**：Tauri v2（Rust 后端 + React + TypeScript + Tailwind CSS 前端）

* **禁止打包 Bundle & 简化构建命令（硬约束）**：
  * `src-tauri/tauri.conf.json` 中必须设置 `"bundle": { "active": false }`，**不要生成 MSI / NSIS 安装包**。
  * 构建命令统一使用：**`npm run tauri build`**（因已关闭 `bundle.active`，直接输出绿色便携版 `.exe`）。

* **全数据绿色便携存储于 `.exe` 同级目录（硬约束）**：
  * **禁止向 `%APPDATA%` / `%LOCALAPPDATA%` 写入应用数据**。
  * **Tauri v2 窗口创建时序约束**：`src-tauri/tauri.conf.json` 中 `app.windows` **必须留空（`[]`）**，禁止静态声明主窗口；必须在 Rust `setup` 钩子中先解析 `.exe` 同级 `data/webview2/` 目录，再通过 `WebviewWindowBuilder::new(...).data_directory(...)` 动态创建主窗口，确保 WebView2 缓存绝不回退到 `%LOCALAPPDATA%`。
  * **单实例与原子写入**：集成 `tauri-plugin-single-instance`（防止多开抢写配置与密码本，并支持拖文件到 `.exe` 图标直接入队）；所有 JSON 持久化文件（`config.json`、`passwords.json`、`presets.json`）写入必须采用「写临时文件 → 原子 `rename` 替换」，防止异常退出/断电写空文件。
  * **开发/发布路径策略**：Release 版严格绑定 `std::env::current_exe()` 父目录下的 `data/`；Debug 模式（`tauri dev`）允许通过环境变量（如 `SMART_EXTRACTOR_DATA_DIR`）或工程内本地测试目录定向，避免 `cargo clean` 误删测试配置。
  * 启动时检查 `.exe` 同级目录写权限：若用户将程序放在只读目录（如 `C:\Program Files\`），弹出明确提示引导移至可写目录，避免静默崩溃。
  * 所有持久化文件统一放在 `.exe` 同级的 `data/` 目录下（自动创建）：
    * `data/config.json`（应用设置、并发数、默认编码倾向、收尾动作等）
    * `data/passwords.json`（**UTF-8 明文 JSON** 存储的本地高频密码本，字段包含 `password`、`note`、`hits`、`last_used`，直接拷贝整个文件夹即可跨机无损迁移，方便随时手动编辑与批量导入）
    * `data/presets.json`（迷你 WizTree 过滤预设）
    * `data/webview2/`（WebView2 缓存目录，彻底绿色便携）
  * 外置工具发现顺序与版本校验：优先读取 `.exe` 同级 `tools/` 目录下的 `7z.exe`（含 `7z.dll`）与 `UnRAR.exe`，其次自动探测 Windows 注册表/常见安装路径（`C:\Program Files\7-Zip`、`C:\Program Files\WinRAR`）。探测 `7z.exe` 时需检查版本号（`-mcp=` 需 7-Zip 22.00+，低版本给出明确提示并在传参时安全降级）。

* **彻底接管 Tauri 默认 WebView2 弱智右键菜单（硬约束）**：
  * 全局拦截原生 `contextmenu` 事件（`e.preventDefault()`），禁用浏览器默认的「检查 / 刷新 / 打印 / 另存为」菜单。
  * 禁用无用浏览器快捷键（`F5`、`Ctrl+R`、`Ctrl+Shift+R`、`Ctrl+P`、`Ctrl+S`），保留中文/日文输入法及输入框内的 `Ctrl+C / V / A / Z`。
  * 提供**自定义轻量右键菜单组件**：
    * 在队列条目上：立即解压 / 重新识别编码 / 查看或排序分卷 / 从队列移除 / 打开所在目录。
    * 在右侧注释区与输入框内：复制 / 粘贴 / 全选 /（注释区选中文本后）**「作为密码尝试」/「加入密码本」**。

* **CLI 调用底线规范（防黑框 / 防卡死 / 防乱码 / 实时进度）**：
  * **防黑框闪屏**：Windows 上所有外部子进程必须设置 `creation_flags(0x08000000)`（`CREATE_NO_WINDOW`），禁止弹出 CMD 控制台窗口。
  * **实时进度与编码**：调用 `7z.exe` 时必须显式传入 `-bsp1 -bso1 -bse2`（将进度重定向到 stdout）与 `-sccUTF-8 -scsUTF-8`（强制控制台输出与 `@listfile.txt` 均为 UTF-8，避免中文/日文 Windows 下路径乱码）；调用 `UnRAR.exe` 传入列表文件时显式加 `-scul`（UTF-8），同时注意 `UnRAR` 在 Windows 下 stdout 默认可能为系统 ANSI/OEM 代码页，读取列表/注释/错误信息时需配合对应 `-sc` 选项或通过 `encoding_rs` 兜底解码。
  * **流式进度解析**：`7z -bsp1` 与 `UnRAR` 的百分比进度均通过 `\r` 原地覆盖刷新，必须按字节流分块读取并切分 `\r` / `\n` 解析（**禁止使用 `BufRead::lines()`**，否则进度会阻塞至进程退出才输出）。
  * **防交互挂起与覆盖策略**：所有子进程必须关闭标准输入（`Stdio::null()`）；无密码探测/解压时通过 `Command::arg` 直接传 `"-p"`（`7z`，**严禁手动在字符串里包双引号** `"-p\"\""`）或 `"-p-"`（`UnRAR`）；解压时显式传 `-y`（及明确覆盖策略如 `-aoa` / `-aou`），确保遇到加密包或重名询问时绝不挂起。
  * **参数安全与长路径**：通过 Rust `Command::arg` 逐项传递参数（严禁拼接 shell 字符串），安全处理含空格、引号或以 `-` 开头的密码；调 CLI 解压时使用极短临时目录名（如 `<vol>\.se_tmp\<id>`）规避 CLI 对 `\\?\` 长路径支持不全的问题，`@listfile.txt` 严格按 `7z l -slt` 返回的原始 `Path` 写入并防范通配符/首字符 `-` 误解析。

* **推荐 Rust Crates**：
  * `tauri-plugin-single-instance`（单实例防并发写配置 + 支持文件拖入 `.exe` 启动）
  * `tokio`（async-process / 多任务并发池、子进程 stdout 字节流式读取）
  * `chardetng` + `encoding_rs`（精准探测 Shift-JIS / GBK / Big5 / EUC-KR / UTF-8）
  * `serde` + `serde_json`（配置、明文密码本、队列状态、前后端 IPC）
  * `walkdir` + `regex`（目录扫描、注释密码提取）
  * `sha2`（套娃自引用防死循环指纹）
  * `trash`（原压缩包安全移入回收站）

## 2. 建议目录结构

```text
smart-extractor/
├── src/                          # 前端 (React + TS + Tailwind)
│   ├── components/
│   │   ├── ContextMenu.tsx       # 全局自定义右键菜单（取代 WebView2 默认菜单）
│   │   ├── QueueTable.tsx        # 拖入/状态/进度/密码挂起行内输入
│   │   ├── CommentPanel.tsx      # 右侧注释面板（防乱码 + 密码正则高亮）
│   │   ├── WizTreeFilter.tsx     # 迷你 WizTree：类型/体积统计勾选 + 预设
│   │   ├── BreadcrumbNamer.tsx   # 单链空壳面包屑（单选/多选拼名/微调）
│   │   └── VolumeReorderModal.tsx# 低置信度乱名分卷手动排序兜底弹窗
│   ├── App.tsx
│   └── main.tsx                  # 注册全局 contextmenu 与快捷键拦截
└── src-tauri/
    ├── tauri.conf.json           # bundle.active = false, app.windows = []
    └── src/
        ├── main.rs / lib.rs      # Tauri commands、setup 动态创建窗口与 data_directory
        ├── paths.rs              # 统一解析 exe_dir/data/ 与 exe_dir/tools/ + 写权限校验
        ├── engine/               # 7z.exe / UnRAR.exe 调用与双引擎路由
        │   ├── mod.rs
        │   ├── sevenzip.rs
        │   └── unrar.rs
        ├── scanner/              # 文件头魔数（含 ZIP 容器黑名单）、乱名分卷识别与硬链接重组
        │   ├── magic.rs
        │   └── volumes.rs
        ├── inspect/              # ZIP/RAR 预读、全量拼接 chardetng 识码、注释、面包屑、类型统计
        │   ├── encoding.rs
        │   ├── comment.rs
        │   └── tree.rs
        ├── password/             # 分层试密链（单文件快速验证）+ 明文 JSON 密码本
        │   ├── store.rs
        │   └── matcher.rs
        └── pipeline/             # 过滤解压、聪明套娃、拍平防重名（含非法字符清洗）、回收站收尾
            ├── extract.rs
            ├── nested.rs
            └── flatten.rs
```

编译后的便携运行目录形态：
```text
SmartExtractor/
├── SmartExtractor.exe
├── tools/                        # 可选：放入 7z.exe, 7z.dll, UnRAR.exe
└── data/                         # 运行时自动生成，所有配置/密码/缓存均在此
    ├── config.json
    ├── passwords.json            # 明文 UTF-8 JSON，跨机拷贝即用
    ├── presets.json
    └── webview2/
```

## 3. 完整功能需求（分三阶段全部实现）

### 阶段 1：MVP 骨架 + 双引擎 + 编码自适应 + 便携目录 + 右键接管

1. **Tauri v2 工程初始化**：
   * `tauri.conf.json` 设置 `"bundle": { "active": false }` 且 `"app": { "windows": [] }`，确保直接运行 `npm run tauri build` 输出绿色 `.exe`。
   * 实现 `paths.rs`：校验 `.exe` 同级目录写权限，区分 debug/release 便携路径，在 Rust `setup` 中用 `WebviewWindowBuilder::data_directory` 将 WebView2 缓存与所有配置文件统一指向 `.exe` 同级 `data/` 目录；接入 `tauri-plugin-single-instance` 与 JSON 原子写入；拖入文件/文件夹使用 Tauri 原生窗口 `onDragDropEvent` 获取真实本地绝对路径。
   * 全局拦截 WebView2 默认右键与浏览器快捷键，接入自定义 `ContextMenu`。
2. **双引擎路由**：
   * 默认所有格式（ZIP / 7Z / RAR / TAR / GZ / BZ2 / XZ / ZSTD / ISO 等）优先走 `7z.exe`。
   * `.rar` 解压报错 / 校验失败 / 怀疑含恢复记录时，自动 fallback 到 `UnRAR.exe`（设置里提供「RAR 直接使用 UnRAR」开关）。
   * 严格落实 CLI 规范：设置 `CREATE_NO_WINDOW` 防黑框；探测并校验 `7z.exe` 版本（低版本兼容降级 `-mcp=`）；`7z` 必带 `-bsp1 -bso1 -bse2 -sccUTF-8 -scsUTF-8 -y`；所有子进程 `Stdio::null()` 且无密码时传 `"-p"` / `"-p-"`；按字节流切分 `\r` / `\n` 实时解析进度百分比与吞吐量；`UnRAR` 输出做编码兜底解码。
   * 支持可配置并发数（如默认 2~3 个包并行）。
3. **拖入文件/文件夹 + 魔数识别（不做真·图种/视频种）**：
   * **目录级递归扫描**：只读文件头前 300 字节识别无后缀/假后缀（ZIP、7Z、RAR4、RAR5、GZIP、XZ、ZSTD、TAR）。同时保留同目录下非黑名单的无后缀/未知后缀疑似分卷切片（如无魔数的 `.7z.002` / `.zip.002`），交由分卷归组逻辑统一归并，避免单文件阶段误杀后续卷。
   * **ZIP 容器后缀黑名单**：递归扫描目录时，自动跳过已知基于 ZIP 封装的办公文档与应用包后缀（`.docx`、`.xlsx`、`.pptx`、`.apk`、`.jar`、`.odt`、`.ods`、`.odp`、`.epub`、`.xpi`、`.vsix` 等），防止误报为 `[假后缀 → ZIP]`（仅当用户单独拖入该文件时才按需处理）。
   * UI 给伪装/无后缀文件打标签（如 `[无后缀 → ZIP]`、`[假后缀 .dat → 7Z]`），**不改动原文件名**。
   * **明确不做**：不扫描 `.jpg` / `.png` / `.mp4` 末尾拼接的图种/视频种，避免误扫与性能浪费。
4. **Shift-JIS / GBK 自动编码识别**：
   * 预读 ZIP 中央目录原始字节（兼容 **ZIP64 EOCD** 与 **Info-ZIP Unicode Path Extra Field `0x7075`**）：若条目未置 UTF-8 flag（bit 11）且无 `0x7075` 扩展头，**剔除纯 ASCII 文件名后，将所有含非 ASCII 字节的文件名与注释原始字节以 `\n` 拼接为统一 buffer** 再送入 `chardetng` 探测（避免大量纯 ASCII 路径稀释统计或单个短名误判），并结合 `Shift_JIS` / `GBK` 解码有效性（无 `\u{FFFD}`、假名特征）与「优先日文（CP932）」开关做二次校验。
   * 自动给 `7z.exe` 映射代码页参数：`Shift_JIS` → `-mcp=932`，`GBK` → `-mcp=936`，`Big5` → `-mcp=950`，`EUC-KR` → `-mcp=949`（列目录 `l` 与解压 `x` 必须传一致的 `-mcp=`；仅在 `7z.exe` 支持版本下生效）。
   * 界面提供手动编码下拉（Auto / Shift-JIS / GBK / UTF-8）及「优先日文（CP932）」默认倾向开关。

### 阶段 2：右侧注释 + 分层试密链 + 乱名分卷硬链接重组

5. **右侧注释面板**：
   * 选中队列项时秒开显示压缩包注释（ZIP 直接从文件末尾 EOCD 读取原始字节并走 `chardetng` 防乱码；RAR / 7z 通过 `7z l -slt` 或 `UnRAR` 读取）。
   * 正则高亮常见密码提示（如 `pw:`、`pass:`、`pass=`、`password:`、`密码:`、`パスワード:`），支持一键复制、一键填入当前包密码、或右键选中文本设为密码。
6. **分层自动试密链与加密头状态机（绝不堵死队列）**：
   * **状态机分流**：
     * **普通/仅加密内容包**：先预读目录树与编码 → 展示注释/迷你 WizTree/面包屑 → 遇加密文件时走试密链 → 解压。
     * **加密文件名头包**（7z `-mhe=on` / RAR5 `-hp`）：解锁前无法读取文件列表、编码或 RAR5 分卷序号；先走分层自动试密链解锁（未命中则黄标挂起）→ 解锁成功后再自动补跑目录树解析、编码识别、迷你 WizTree 与面包屑渲染。
   * **快速验证策略（严禁对大包全量 `7z t`）**：
     * 加密文件名头：使用 `7z l -p<pwd>`（或 `UnRAR l`）毫秒级验证密码。
     * 仅加密文件内容：解析 `7z l -slt` 的 `Solid` 标志区分策略——**固实包（`Solid = +`）必须严格选取归档物理顺序首个非目录条目（`Block = 0`）**，防止选中固实块末尾小文件导致触发数 GB 全量解压；**非固实包（ZIP / `Solid = -`）才选体积最小的单个文件**，仅针对该单文件执行 `7z t` / `UnRAR t` 探测。
     * **错误分类**：解析 stderr 严格区分「密码错误」与「文件损坏 / 缺分卷 / 被占用」，坏包立即终止试密并报错，不空跑密码本。
   * **试密优先级**：
     1. 注释正则提取出的候选词（覆盖中/日/英常见提示词及全角符号，支持首尾清洗）
     2. **直接父文件夹名**（自动跳过 `Downloads` / `下载` / `Desktop` 等泛用名）
     3. 压缩包原文件名本身（同时覆盖去后缀名与去 `.part1`/`.7z.001` 分卷号的主干名）
     4. 同目录旁车 `.txt`（可选开关：`同名.txt` / `pass.txt` / `密码.txt`）
     5. 本地 **明文 JSON 高频密码本**（存于 `<exe_dir>/data/passwords.json`，按历史命中次数降序排列，支持备注、去重与批量导入）
   * 全部未命中 → 当前包状态变为「待输入密码」（黄标挂起，行内可直接输密码或跳过），**其余队列任务继续解压**；手动输对后可选自动存入 `passwords.json` 并累加命中次数。
7. **乱名分卷识别 + 零拷贝硬链接虚拟重组（含非 NTFS 降级）**：
   * **RAR5**：读取 Main Archive Header 的 `Volume` 标志与精确 `volume number`（0-based），即使文件名被改成完全无关的名字也能精准归组与排序（注：若 RAR5 开启 `-hp` 加密头导致无法读取 `volume number`，则回退至等长特征归组或弹出手动排序）。
   * **RAR4**：读取 `MHD_VOLUME` / `MHD_FIRSTVOLUME` 识别首卷。
   * **7z / ZIP 及缺序号后续卷**：结合同目录字节大小等长特征（前 N-1 卷相等、末卷 ≤ 该值）与自然数字/前缀相似度归组。
   * 低置信度时，提供 `VolumeReorderModal` 弹窗允许用户拖动排序或踢出误判文件。
   * **重组方式、双卷临时目录与降级**：
     * **同卷原则**：硬链接虚拟分卷目录必须建在**源包所在卷**（如源目录下 `.se_tmp_vol_<id>`），用 `std::fs::hard_link` 创建规范命名硬链接（如 `archive.part01.rar`、`archive.7z.001`），**0 字节额外空间、0 拷贝耗时、不改原文件**；解压/套娃/拍平的工作临时目录则建在**目标输出所在卷**（如输出目录下 `.se_tmp_work_<id>`），保证最终 `std::fs::rename` 瞬时原子移动，不因跨盘符失败。解压完成后自动清理临时目录；启动时检测并提示清理上次崩溃/断电残留的 `.se_tmp_*` 孤儿目录。
     * **非 NTFS 降级**：若文件位于 exFAT / FAT32 / SMB 网络共享 / 网盘挂载盘导致 `hard_link` 失败，标准命名分卷直接原生解压；乱名分卷则提示用户选择「临时复制到系统盘/同目录重组」或「确认原地规范化重命名」，不静默报错。

### 阶段 3：迷你 WizTree 过滤 + 面包屑多选拼名 + 拍平防重名 + 聪明套娃

8. **迷你 WizTree（解压前类型/体积过滤）**：
   * 基于解压前读到的目录树，按扩展名类别统计数量与解压后总体积（视频 / 图片 / 音频 / 工程原稿 / 文档 / 杂项垃圾）。
   * 提供可保存的一键预设（存于 `<exe_dir>/data/presets.json`，内置：「全部」「只要视频」「视频+图片」「过滤系统垃圾 `.DS_Store`/`Thumbs.db`/`.url`」）。
   * 未勾选的文件**绝对不落盘**：生成临时 UTF-8 `@listfile.txt` 传给 `7z x -scsUTF-8` / `UnRAR x -scul`。
   * **与套娃联动**：若外层包被判定为「真套娃」（仅包裹内层压缩包），用户选中的过滤预设（如「只要视频」）**不会过滤掉中间层压缩包，而是自动延后作用于最内层实际解出的内容**。
9. **面包屑单选 / 多选拼名**：
   * 检测单链空壳目录（如 `作者名/2026/6月/06.21爱丽丝/video/1.mp4`），渲染为可点击胶囊面包屑。
   * 默认智能高亮合理层，用户可：
     * **单选**某一层（如点 `06.21爱丽丝`）
     * **多选拼接**（如依次点 `2026` 和 `6月` → 实时预览输出名 `2026 6月`）
     * 在输入框内手动微调最终输出名称。
10. **拍平（Flatten）与借父目录防重名**：
    * 适用于 Fanbox 等“过滤后只要视频、不想保留深层目录”的场景。
    * 勾选「拍平输出」后，将过滤解压到**目标输出同卷**短临时目录的文件统一通过 `std::fs::rename` 移动到目标目录（未勾选拍平时协同面包屑剥离冗余空壳目录）。
    * 遇无意义文件名（如 `1.mp4`、`01.mp4`、`video.mp4`）或目标重名时，自动向上跳过通用目录名（`video` / `pic` / `img` / `cg` / `data` / `files`），借用有语义的父目录名重命名（如 `.../06.21爱丽丝/video/1.mp4` → **`06.21爱丽丝.mp4`**；同作品多个视频则 `06.21爱丽丝_01.mp4`、`06.21爱丽丝_02.mp4`）。
    * **Windows 路径与文件名清洗**：重命名与移动前统一替换非法字符（`\ / : * ? " < > |` → `_`），剔除首尾空格与末尾点号，规避保留设备名（`CON`/`PRN`/`AUX`/`NUL`/`COM1-9`/`LPT1-9`）；解压阶段用极短临时路径降低超长风险，Rust 侧扫描/移动阶段按需使用 `\\?\` 扩展路径兜底 `MAX_PATH`。
11. **聪明套娃递归（防误拆游戏本体）**：
    * 每次解压进目标输出同卷临时目录后，仅扫描该次**新产生**的产物（复用目录级魔数 + 乱名分卷识别）。
    * **自动继续解（真套娃）**：忽略少量小体积附带文件（如 ≤3 个 `.txt`/`.url`/`.nfo` 或 1~2 张小体积封面预览图）后，剩余主体体积占比 ≥85% 为可识别压缩包（1 个/一组分卷或若干子压缩包），且不含可执行/游戏资源文件。每层重新走 `chardetng` 识码，并继承上一层的命中密码、包名以及**外层新解出的 `.txt` 内容正则密码线索**；用户预设的 WizTree 过滤规则延后至最内层生效；`.tar.gz` / `.tar.xz` / `.tar.zst` 组合归档不消耗最大深度配额。
    * **自动停下并提示（防误拆）**：产物含 `.exe`、`.dll`、大量图片或游戏资源封包（如 `.xp3`/`.pfs`/`.arc`/`.rpa`/`.pak`/`.rgss*` 等）时立即停止递归，仅在 UI 提示「检测到内含子压缩包，点击手动解压」。
    * 安全底线：最大深度默认 `3` 层；记录解压链 `SHA-256` 防自引用死循环；**只有所有层级全部成功后**，才清理中间层并按用户设定处理最外层原包（默认保留 / 可选 `trash` 移入回收站）。

## 4. 可直接复制给 Gemini Antigravity 的阶段 1 启动指令

```text
请严格按照项目根目录的 spec.md，开始执行【阶段 1：MVP 骨架 + 双引擎 + 编码自适应 + 便携目录 + 右键接管】。

本轮要求：
1. 初始化 Tauri v2 + React + TypeScript + Tailwind 工程；tauri.conf.json 中必须设置 `"bundle": { "active": false }` 且 `"app": { "windows": [] }`（禁止静态声明主窗口），确保直接执行 `npm run tauri build` 输出绿色 `.exe`。
2. 实现 src-tauri/src/paths.rs 与动态窗口创建：禁止向 %APPDATA% / %LOCALAPPDATA% 写数据；启动时校验 `.exe` 同级目录写权限，区分 debug/release 便携路径，在 Rust `setup` 钩子中通过 `WebviewWindowBuilder::data_directory` 将 WebView2 缓存与配置（含预留的明文 `data/passwords.json` 路径）统一指向 `.exe` 同级 `data/` 目录；接入 `tauri-plugin-single-instance` 与 JSON 原子写入；拖入文件/文件夹使用 Tauri 原生 `onDragDropEvent` 获取真实本地绝对路径。
3. 在前端全局拦截 WebView2 默认 contextmenu 与 F5/Ctrl+R/Ctrl+Shift+R/Ctrl+P/Ctrl+S 快捷键，实现干净的自定义 ContextMenu 组件（输入框内保留复制/粘贴/全选，队列行支持立即解压、移除与打开目录）。
4. 实现 src-tauri/src/engine/：优先从 `.exe` 同级 `tools/` 目录探测 7z.exe 与 UnRAR.exe（其次探测系统默认安装路径），校验 `7z.exe` 版本号（低版本降级 `-mcp=`），实现双引擎路由（默认 7z.exe，RAR 失败自动 fallback UnRAR.exe），支持并行队列与按字节流切分 `\r`/`\n` 的实时进度解析。硬约束：Windows 子进程必设 `CREATE_NO_WINDOW`（`0x08000000`）；`7z.exe` 必带 `-bsp1 -bso1 -bse2 -sccUTF-8 -scsUTF-8 -y`；所有子进程设 `Stdio::null()` 且无密码时通过 `Command::arg` 直接传 `"-p"`（7z，不要包引号）或 `"-p-"`（UnRAR）；`UnRAR` stdout 做编码兜底解码；参数一律用 `Command::arg` 逐项传递。
5. 实现 src-tauri/src/scanner/magic.rs：支持拖入文件/文件夹按目录级递归扫描，只读文件头前 300 字节识别无后缀/假后缀（ZIP/7Z/RAR4/RAR5/GZIP/XZ/ZSTD/TAR），同时保留同目录非黑名单的无魔数疑似分卷切片供后续归组，不做图种/视频种检测；递归扫描目录时必须跳过 ZIP 容器办公/应用后缀黑名单（.docx/.xlsx/.pptx/.apk/.jar/.odt/.epub 等）防误判。
6. 实现 src-tauri/src/inspect/encoding.rs：ZIP 预读兼容 ZIP64 EOCD 与 `0x7075` 扩展头，检测 UTF-8 flag（bit 11），剔除纯 ASCII 文件名后将所有含非 ASCII 字节的文件名与注释以 `\n` 拼接为统一 buffer 再用 chardetng 探测 Shift-JIS/GBK/Big5/EUC-KR，并结合解码有效性及“优先日文 CP932”开关二次校验，将一致的 `-mcp=` 参数传给 7z.exe；UI 留手动编码切换与“优先日文 CP932”开关。
7. 完成后确保 `npm run tauri build` 可编译通过，并简要列出已实现文件与下一步阶段 2 计划。
```
