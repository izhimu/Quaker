# Quaker 更新日志

## 0.1.9 · 2026-12-21

- 升级至 GPUI `0.3.0` 与 `perch-ui` `3b93580` (`v0.1.1`)，适配全屏宽屏流式布局、动态留白与响应式设置弹窗。
- 新增零停机源码监听热重载（`reload.rs`）、JVM 字节码 HotSwap（`hotswap.rs`）及 Linux / macOS / Windows 跨平台应用内自更新模块。
- 优化系统托盘、运行看板、DAG 编排蓝图、Gradle/Maven 构建及后端集成测试覆盖。

## 0.1.8 · 2026-12-16

### JVM（Gradle / 多框架）与 Node / JS 全栈生态扩展

- 新增 **Gradle 适配器（`gradle`）**：支持 Groovy（`build.gradle`）与 Kotlin DSL（`build.gradle.kts`）单项目及 `settings.gradle(.kts)` 多模块工作区（含自定义 `projectDir` 映射），优先调用项目 `gradlew` 并支持在「设置 → 运行环境」按需探测与一键托管安装 Gradle；通过临时只读初始化脚本解析 `main.runtimeClasspath` 后直接以 `java` 启动进程，支持完整的三层 JVM 参数（`--jvm`）与环境变量继承。
- 升级 **Java / Kotlin 多框架入口发现**：抽取统一的注释剥离源码扫描器与类路径校验（支持校验依赖 JAR 中的启动主类），除 Spring Boot 外原生支持自动识别 **Ktor**（`fun main` 与 `EngineMain`）、**Quarkus**（`@QuarkusMain` 及无自定义主类的 `quarkus-app` Fast-Jar 模式）、**Micronaut**、Vert.x、Netty、Kotlin `object` / `companion object` `@JvmStatic fun main` 与标准 Java `main` 入口。
- 升级 **Node / JS 全栈与 Bun 支持**：原生支持 **Bun** 运行时与包管理器（识别 `"packageManager": "bun@..."`、`bun.lock`、`bun.lockb` 及 `~/.bun/bin`，无需强依赖本机安装 Node.js，支持在「设置 → 运行环境」一键托管安装 Bun），兼容 Corepack `^` 版本前缀与 Yarn Berry PnP（`.pnp.cjs`）；扩展全栈脚本识别规则，自动发现 Next.js、Nuxt、NestJS、Astro、Remix / React Router、SvelteKit、Cloudflare Wrangler、Storybook、VitePress、Docusaurus、Rsbuild / Rspack、Electron-Vite、Tauri、`tsx watch`、`nodemon`、`bun --watch/--hot`、`node --watch` 等服务脚本并严格过滤构建/测试/检查钩子。

### 日志搜索与自动清理

- 日志控制台新增关键词搜索栏（`Ctrl/Cmd+F` 快捷打开，工具栏同步提供搜索按钮），支持大小写切换（`Aa`）、高亮全部匹配与当前焦点匹配、匹配总数计数及 `Enter` / `Shift+Enter` 上下跳转定位，跳转时自动暂停底部跟随并在 `Esc` 关闭时清除高亮。
- 新增历史运行日志保留策略与自动清理能力：后台启动时及每 6 小时自动按保留天数（默认 7 天）与总容量上限（默认 1 GiB）淘汰最旧的已结束历史记录与日志文件，运行中实例不受影响；可在「设置 → 运行与日志」查看当前日志磁盘占用、调整策略或手动执行清理，CLI 新增 `log-retention`、`set-log-retention`、`cleanup-logs`。

### 编排蓝图导入、侧栏筛选与 AI 接入升级

- 补全编排组蓝图导入闭环：支持在桌面端「导入蓝图」弹窗（可一键从剪贴板粘贴并实时预览本地匹配结果与缺失节点）或 CLI `import-stack` / `export-stack` 导入导出 `quaker.orchestration/v2-blueprint` JSON，跨机器导入时自动按项目名、入口名与类型匹配本地启动配置并重映射 DAG 依赖连线。
- 左侧项目树与服务编排栏新增状态筛选（全部 / 运行中 / 异常）与 `Ctrl/Cmd+K` 快捷聚焦搜索，筛选时自动展开匹配项目与入口并提供一键重置。
- 同步升级内置 `quaker` AI Skill（`SKILL.md`）并扩充原生 Stdio MCP 服务端（`quaker stdio` / `quaker mcp --stdio`）：从原有的 2 个只读查询工具扩充至 20 个完整结构化工具（11 个只读查询 + 9 个受控变更，严格标注 `readOnlyHint` / `destructiveHint`），全面覆盖工作区快照、实时看板指标、单服务与 DAG 编排组启停、蓝图导入导出、分层参数配置、运行环境检测及日志读取与自动清理；「设置 → AI 接入」新增原生 MCP 配置预览与一键复制。

### 修复

- 修复 Linux GNOME 桌面下收起到系统托盘后台运行的 Quaker 在每次锁屏解锁后会意外重新弹出主窗口的问题：锁屏时 AppIndicator 扩展临时下线触发 `StatusNotifierWatcher` 离线回调，现改为仅保持 `ksni` 常驻监听并在解锁后自动恢复托盘图标，不再唤醒前台窗口。

## 0.1.7 · 2026-12-14

### 单包架构与跨平台脚手架升级

- 合并后台、命令行与 GPUI 桌面端为单一根级 `quaker` 包（默认开启 `gui` 特性，`--no-default-features` 可构建纯无头版本），统一 `src/{cli,platform,update,gui}` 与 `packaging/{linux,macos,windows}` 跨平台打包与 CI 流水线。
- 命令行引入 `clap` 顶层子命令（`quaker gui`、`quaker serve`、`quaker stdio`、`quaker update [--check|-y]`），并完整兼容全部原有 JSON IPC 子命令、`--daemon` 与 `quaker mcp --stdio`。

### 窗口外壳、默认主题与动态光晕

- 统一 macOS 原生窗口按钮与 Linux / Windows 无边框自定义窗口控制栏，支持合成器背景高斯模糊自动探测（DirectComposition / CoreAnimation / Wayland KWin / GNOME `Blur my Shell`）与无模糊环境自动纯色回退，并在「设置 → 外观与交互」中新增「窗口背景高斯模糊」开关，同时修复窗口右侧上下内圆角裁剪。
- 升级默认主题（**Obsidian · 曜石蓝宝深色** 与 **Porcelain · 凝脂钴蓝浅色**）及多语言项目类型徽标色相分离；主体 Hero 卡片切换为与 Waldo 同源的双层斜向呼吸光晕与扩散涟漪细弧，并修复服务编排蓝图胶囊在窄宽下的折行重叠。

## 0.1.6 · 2026-12-10

### 桌面与编排

- 修复 Linux 重复点击桌面图标会启动多个窗口并增加托盘图标的问题；重复启动现在会激活现有窗口，已收起到托盘时恢复原窗口。
- 修复编排组全部运行后仍显示「一键启动编排」的问题；全部运行时仅保留重启和停止操作，部分运行时显示「启动剩余」数量。

## 0.1.5 · 2026-12-09

### 编排组与蓝图画布

- 新增编排组（Stack）：把多个启动入口组织成一张蓝图画布，拖拽节点标题即可移动，点击节点右侧圆点连线到下游节点，点击连线上的 × 删除依赖。成环的连线会被拒绝并提示「会产生循环依赖」，重复连线同样给出提示；「一键自动布局」按 DAG 拓扑层级排列节点。
- 启动编排组改为按 DAG 分层并发启动，前置节点通过就绪探针后才触发下游节点；停止编排组按依赖逆序停止，叶子节点先停。
- 节点可配置就绪探针（`started`、`tcp`、`http`、`log`、`auto_port`）与超时、延迟，以及节点专属环境变量。探针未通过、进程提前退出或超时都会标记该节点失败，并将其下游节点标记为阻塞。
- 编排组可设置失败策略：`abort` 遇错中止、`continue` 继续其余节点、`rollback` 自动逆序停止本次已启动的节点。
- 编排执行过程可查询阶段、总节点数、完成数、失败数及每个节点的状态与详情，并可请求取消。
- 支持复制编排组、导出蓝图 JSON（`quaker.orchestration/v2-blueprint`）到剪贴板；组级与节点级环境变量的值支持 `${VAR}` 引用，最多解析 4 轮。
- CLI 新增 `stacks`、`stack`、`create-stack`、`delete-stack`、`start-stack`、`stop-stack`、`restart-stack`。

### 项目与参数

- 支持删除已登记项目，连同其启动配置、运行历史与日志一并清理，磁盘上的源码文件保留；项目下仍有活动实例或正在执行操作时拒绝删除。CLI 新增 `delete-project`。
- `configure`、`project-settings`、`project-configure`、`type-settings`、`type-configure` 新增 `--env`，可按层读写环境变量（`KEY=VALUE` 列表）；`--jvm` 与 `--env` 不能同时指定。
- 运行记录会带上所属编排组 ID、名称与环境指纹，便于区分同一入口在不同编排组下的启动。

### 桌面与后台

- 关闭窗口的提示可勾选「不再提醒」并记住选择，之后点击关闭按钮会直接执行该动作（退出或最小化到托盘）。

### 兼容性

- 状态库升级到版本 4，新增编排组失败策略、节点探针、节点环境变量与坐标字段，以及依赖连线表。升级自动迁移，迁移后旧版后台无法再打开该状态库。
- 本版本与 0.1.4 的后台接口不兼容：编排组保存会携带探针、连线、失败策略等新字段，0.1.4 后台会直接拒绝。桌面端与后台需同时升级到 0.1.5。

## 0.1.4 · 2026-12-03

### 日志与通知

- 在日志工具栏选择「日志级别」即可按最低严重程度筛选构建输出、标准输出和标准错误。选择 `INFO` 会显示 `INFO`、`WARN`、`ERROR` 和 `FATAL`，异常堆栈跟随所属日志。「全部」也包含没有级别的输出。
- 日志只渲染可见行，追加输出时复用已解析的级别、高亮和链接。长日志切换级别和持续刷新更流畅，支持长行换行、跨屏选择及复制完整筛选结果。上翻可暂停跟随，点击「回到最新」恢复跟随。滚动动画可在设置中开关。
- 点击日志工具栏中的运行 ID 即可复制。提示通知显示 3 秒，警告显示 8 秒，错误可手动关闭。历史消息可从右上角铃铛查看。

### 运行环境与构建

- 「设置 → 运行环境」集中显示 JDK、Maven、mvnd、Node.js、pnpm、Yarn 和 Rust 工具链的检测结果及项目缺失项。可为支持托管的工具选择安装、查看进度或卸载。CLI 提供相应的 `quaker env` 命令。
- Maven 项目可以在自动选择构建工具（优先 Wrapper）与 mvnd 之间切换。JDK、Spring profile、环境变量、Kotlin 增量编译和编译守护进程均支持全局默认与模块覆盖，下次启动时生效。
- 修复 Windows 上已安装的 Node.js 或 Maven 因版本检查未完成而被误报为缺失、导致项目无法启动的问题。
- 扫描 Cargo 项目时复用目标解析结果，减少重复调用 `cargo metadata`。取消工具链安装时保留已登记的可用版本。

### 桌面与后台

- 外观设置增加浅色和深色主题，包括 Darcula、VS Code、GitHub、One Dark 和 Nord 风格。
- 「设置 → 后台与诊断」支持请求后台安全重启，并在重连后刷新项目。后台正在构建或安装工具链时会提示稍后重试。
- 自动检查软件更新遇到网络错误时，会保留已发现的版本。手动检查仍会显示失败原因。
