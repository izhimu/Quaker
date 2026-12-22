# Quaker

[![官方网站](https://img.shields.io/badge/Website-quaker.izhimu.cn-2563eb)](https://quaker.izhimu.cn/)
[![最新正式版](https://img.shields.io/github/v/release/izhimu/Quaker?label=Release)](https://github.com/izhimu/Quaker/releases/latest)
[![发行附件总下载量](https://img.shields.io/github/downloads/izhimu/Quaker/total?label=Downloads)](https://github.com/izhimu/Quaker/releases)
[![支持 Linux、macOS 和 Windows](https://img.shields.io/badge/Platforms-Linux%20%7C%20macOS%20%7C%20Windows-455a64)](#安装与运行)

集中启动和停止分散在不同仓库的 **Java / Kotlin 应用（Spring Boot / Ktor / Quarkus / Micronaut 等，支持 Maven 与 Gradle）**、**Rust 程序** 与 **Node.js / Bun 全栈前端开发服务**，在同一桌面窗口实时查看日志、编排依赖与运行状态。

Quaker 基于 **Rust** 与 **GPUI** 构建，通过 **桌面端 + 单文件 CLI + 22 工具原生 Stdio MCP 服务 + Skill**，让开发者与 AI 助手都能按源码路径定位同组前后端项目、开启零停机源码热重载与 JVM 字节码 HotSwap、按 DAG 编排启停服务并排查日志。

[官方网站](https://quaker.izhimu.cn/) · [0.1.9 更新日志](CHANGELOG.md) · [功能特性](#主要功能) · [支持的项目](#支持的项目) · [安装与运行](#安装与运行) · [AI 接入](#ai-接入) · [从源码开发](#从源码开发) · [路线图](#路线图) · [赞助支持](#赞助支持)

> [!NOTE]
> Quaker 正在积极开发中。当前已完整支持 Maven 与 Gradle（Java / Kotlin / Spring Boot / Ktor / Quarkus / Micronaut，含运行期 JVM 字节码 HotSwap 与 Spring DevTools 协同）、Cargo 与常驻服务零停机源码监听热重载（编译失败不断服）、Node.js / Bun 全栈前端开发服务与实时 HMR 遥测、三层参数覆盖、DAG 服务编排蓝图（含跨机 JSON 导入导出与就绪探针）、实时运行看板、日志关键词搜索与保留期限自动清理、Linux / macOS / Windows 全平台应用内自更新，以及 CLI + 22 工具原生 Stdio MCP 全流程控制。

![Quaker 桌面主工作台](docs/screenshots/workspace.png)

## 主要功能

- **按项目组组织多仓库源码**
  - 支持单目录导入、扫描父目录自动建组，以及多选已登记项目加入同一项目组；同一个项目可同时属于多个组。
  - 左侧项目树支持关键字过滤、一键折叠/展开、`Ctrl+B` 快捷收起侧栏及拖拽调节宽度。
- **分层保存与预览启动参数**
  - 为 Maven、Gradle、Cargo、Node 设置「类型默认 → 项目 → 启动入口」三层参数覆盖；Maven 与 Gradle 均支持独立配置 **JVM 参数**（支持剪贴板批量粘贴）与**应用参数**。
  - 区分「显式空列表 `[]`」与「恢复继承」，实时标注草稿未保存状态与参数生效来源。
- **可视化 DAG 服务编排与跨机蓝图**
  - 在「编排组」按有向无环图（DAG）分层编排多服务启动顺序，支持 `started`、`tcp`、`http`、`log` 与 `auto_port` 就绪探针、组级/节点级环境变量注入及失败回滚策略。
  - 支持将编排组导出为 `quaker.orchestration/v2-blueprint` JSON 并在其他机器按项目名、入口名与类型自动匹配导入。
- **JVM 字节码 HotSwap、零停机源码监听与前端 HMR 遥测**
  - **JVM 字节码热更新**：运行中的 Maven / Gradle 服务支持一键「热更新」（或 `quaker hotswap`），通过 JDK `jcmd` 动态挂载内置 `Instrumentation` Agent，在不重启 JVM、不改变 PID 与内存会话的前提下原子替换方法体字节码；检测到 `spring-boot-devtools` 时自动切换为增量编译触发上下文热重载，遇到新增字段/方法签名变更时明确提示结构性变更而不中断进程。
  - **源码监听热重载（编译失败不断服）**：Cargo、Maven、Gradle 及非 HMR 常驻脚本支持按入口开启「源码监听」（350ms 防抖），保存代码后先在后台暂存完成构建，构建成功才平滑切换到新进程，编译报错时保留旧实例继续提供服务。
  - **前端 HMR 实时状态**：自动识别 Vite（Vue HMR / React Fast Refresh / Svelte）、Next.js、Nuxt、SvelteKit、Astro、Bun `--hot` 等开发服务器并在服务顶栏实时展示模块热更新计数与最近事件。
- **按次管理进程、日志搜索与自动清理**
  - 每次运行独立记录**构建输出（`build`）**、**标准输出（`stdout`）**与**标准错误（`stderr`）**，支持 `Ctrl/Cmd+F` 关键词高亮检索（`Enter` / `Shift+Enter` 跳转、大小写切换）与按保留天数、单入口运行条数及磁盘上限自动回收历史日志。
  - 同一 `quaker` 可执行文件同时提供桌面端、CLI、原生 Stdio MCP 服务与按用户隔离的后台守护进程（Linux 使用 `systemd` 用户服务，macOS 使用 `launchd`，Windows 使用 Job Object）；关闭桌面窗口后，已启动的服务继续在后台运行。
  - 在「日志级别」选择最低级别。例如选 `INFO` 可查看 INFO、WARN、ERROR 和 FATAL 及其堆栈。「全部」包含未标级别的输出。点击运行 ID 可复制标识，点击日志复制按钮可复制当前筛选结果。
  - 长日志按可见行渲染。手动上翻可暂停跟随，点击「回到最新」继续跟随输出。
- **运行环境检查与管理**
  - 在「设置 → 运行环境」查看项目缺失的工具链（JDK、Maven、mvnd、Gradle、Rust、Node.js、pnpm、Yarn、Bun）、检测到的版本和路径，支持官方/国内镜像或自定义 HTTPS 镜像前缀一键托管安装与卸载。命令行可运行 `quaker env check` 获取同类信息。
- **实时运行看板与端口监控**
  - 标题栏一键打开运行看板，每 2 秒采样展示实例 CPU、常驻内存、磁盘 I/O 与本机网络吞吐，以及每个托管实例的 PID、进程数与 TCP/UDP 监听端口；点击实例可直接跳转至对应日志视图。
- **外观定制与键盘工作流**
  - 外观设置提供深色与浅色外观，内置 10 款工作台主题（含默认深/浅、IDEA Darcula / Light、VS Code Dark+ / Light+、GitHub Dark / Light、One Dark Pro 与 Nord）。
  - 在「设置」中支持界面缩放（`75%–150%`）、界面与终端字体大小调节、等宽字体选择、日志自动刷新策略，以及「减弱界面动画」（支持 `QUAKER_REDUCE_MOTION=1` 强制开启）。
  - 全界面支持 `Tab` / `Shift+Tab`、`↑` / `↓`、`←` / `→`、`Enter` 与 `Esc` 键盘流和模态框焦点隔离。

### 界面预览

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/launch-params.png" alt="分层启动参数配置" />
      <br />
      <sub><b>分层启动参数配置</b>：支持类型默认 / 项目 / 启动入口三层作用域与 JVM 参数管理</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/dashboard.png" alt="实时运行看板" />
      <br />
      <sub><b>实时运行看板</b>：集中监控多实例 CPU、内存、I/O 与 TCP/UDP 监听端口</sub>
    </td>
  </tr>
</table>

<details>
<summary>查看「设置 → AI 接入」界面预览（已对本机路径脱敏）</summary>
<br />
<p align="center">
  <img src="docs/screenshots/settings-ai.png" alt="AI 接入设置页" width="85%" />
</p>
</details>

## 支持的项目

| 项目类型 | 导入目录 | 启动入口识别与运行方式 |
| --- | --- | --- |
| **Java / Kotlin（Maven）** | 含 `pom.xml` 的 Maven 模块或聚合根 | 解析 POM 主类声明、Quarkus `quarkus-maven-plugin` fast-jar 及源码主入口（Spring Boot、Ktor、Quarkus `@QuarkusMain`、Micronaut、Vert.x、Netty、Kotlin 顶层 `fun main` 与 `@JvmStatic`）；编译后直接启动 `java`。 |
| **Java / Kotlin（Gradle）** | 含 `build.gradle` / `build.gradle.kts` / `settings.gradle(.kts)` 的单工程或多子模块工作区 | 解析 Groovy / Kotlin DSL 的 `mainClass`、Quarkus 插件及源码主入口；提取运行时 classpath 或 `quarkus-run.jar` 后直接启动 `java`，完整支持三层 JVM 与应用参数覆盖。 |
| **Rust（Cargo）** | 含 `Cargo.toml` 的包或工作区 | 自动解析 `cargo metadata` 报告的可执行 `bin` 目标，编译并托管产物。 |
| **Node.js / Bun 全栈** | 含 `package.json` 的包，或 npm / Yarn（含 Berry PnP `.pnp.cjs`）/ pnpm / Bun 工作区根目录 | 自动识别 `packageManager`（含 Corepack `^`）与锁文件（`bun.lock` / `bun.lockb` / `pnpm-lock.yaml` / `yarn.lock`），发现 `dev`、`serve`、`start`、`preview` 及 Next.js、Nuxt、Astro、Remix、React Router、SvelteKit、NestJS、Wrangler、Tauri、Storybook 等全栈开发脚本。 |

<details>
<summary>Maven 与前端运行环境说明</summary>

- **Maven 启动参数**：可在「设置 → 全局启动参数 → Maven → JVM 参数」设置全局 JVM 参数，或在入口「启动参数」中按项目或入口覆盖；支持「批量粘贴」整段 JVM 选项。需要 `--add-opens` 时请在 JVM 参数中显式配置；默认 profile 为 `dev`，Spring Boot 的 `--server.port=8081` 等选项添加在「应用参数」中。
- **Maven 与 Kotlin 构建设置**。打开「设置 → 运行环境 → Maven 与 Kotlin 构建」，在「应用范围」选择全局默认或已导入的 Maven 模块。构建工具可选「自动（优先 Wrapper）」或「mvnd」，后者使用 `mvnd -T1`。Kotlin 增量编译和 Kotlin 编译守护进程均可选择「跟随项目」「开启」或「关闭」。模块还可逐项选择「继承全局」。点击即保存，下次通过 Quaker 启动时生效。
- **JDK、Profile 与环境变量**。展开同一卡片中的「配置 JDK、Profile 与环境变量」，即可设置 JDK 目录、默认 Spring profile，以及添加、修改或移除环境变量。模块按变量名覆盖全局值，移除模块设置后会重新继承。已有环境变量仅显示名称。设置与 `maven.toml` 共用，项目 POM 保持原样。
- **安装 mvnd**。在同一页的「各语言与工具链环境」选择「全部」，打开 Apache Maven Daemon 的检测开关，点击「安装」。Quaker 根据平台下载发行包、校验 SHA-512 并登记托管路径。已安装的托管版本可在该卡片卸载。[官方发行包](https://maven.apache.org/download.cgi)
- **前端工具链**。先在项目中安装依赖，再通过「设置 → 运行环境」检查 Node.js 与项目使用的包管理器。可按配置优先使用系统工具或 Quaker 托管工具。

</details>

## 安装与运行

前往 **[Quaker 官网](https://quaker.izhimu.cn/#download)** 或 [GitHub Releases](https://github.com/izhimu/Quaker/releases) 下载与操作系统和 CPU 架构匹配的安装包：

| 系统与架构 | 安装与启动方式 |
| --- | --- |
| **Windows x64** | 运行 `*-Setup.exe` 安装或使用 `.msi` 部署，均提供开始菜单入口；便携版解压 `*-portable.zip` 后直接运行 `quaker.exe`。 |
| **macOS**（Apple Silicon / Intel） | 分别选择 `aarch64.dmg` / `x86_64.dmg`，将 Quaker 拖入「应用程序」；CLI 路径为 `/Applications/Quaker.app/Contents/MacOS/quaker`。 |
| **Linux**（x86_64 / ARM64） | Debian / Ubuntu：`sudo apt install ./文件名.deb`；Fedora：`sudo dnf install ./文件名.rpm`；`.AppImage` 赋予执行权限后直接运行；`.tar.gz` 解压后运行 `./quaker`（移动目录后可运行 `./quaker --install-desktop` 更新桌面快捷方式）。 |

### 桌面托盘与软件更新

- **重启后台**。在「软件设置 → 后台与诊断」点击「重启后台」。桌面会连接到新后台并刷新项目列表。后台正在构建或安装工具链时可在操作结束后重试。Windows 上需先停止运行中的项目。
- **后台与托盘**：关闭主窗口后后台服务与已启动项目继续运行。Linux（`StatusNotifierItem`）、Windows 与 macOS 均支持常驻系统托盘与一键快捷启停；在关闭确认框勾选「记住我的选择」将持久化记住关闭动作偏好，后续可在「设置 → 外观与交互 → 窗口行为」中修改。
- **桌面入门**：点击「打开项目」选择受信任的目录，或通过左侧「＋」菜单扫描父目录自动建组、多选管理项目成员。
- **检查更新**：在「设置 → 软件更新」点击「检查更新」（或命令行执行 `quaker update`）。Linux（`tar.gz`、`AppImage`、`deb`、`rpm` 及 `headless.tar.gz`）、macOS（`Quaker.app` `.dmg` 及 `headless.tar.gz`）和 Windows（`portable.zip`、WiX `.msi` 及 `headless.zip`）官方发行包均支持应用内在线下载、SHA-256 校验、安装与平滑重启切换；已托管的后台服务在桌面端重启升级期间保持不中断。详见[发行与升级流程](docs/release-updates.md)。

## AI 接入

在桌面端打开 **「设置 → AI 接入」**，可检查本地 CLI 连通性并一键将 Skill 安装或更新至 `~/.agents/skills/quaker/SKILL.md`；使用其他 Skill 目录的客户端可从设置页复制内容，或运行 `quaker skill` 导出与管理：

```sh
quaker skill status   # 检查 ~/.agents/skills/quaker/SKILL.md 安装状态
quaker skill install  # 安装或更新 Quaker Skill
quaker check          # 检查本机后台连接与已登记项目数
```

将 `quaker` 加入 AI 客户端的 `PATH`（或填写设置页展示的绝对路径）后，AI 即可通过 JSON CLI 管理本地服务，详见 [Quaker Skill](skills/quaker/SKILL.md) 与[本地 IPC 接口](docs/ipc.md)：

| 能力分类 | 常用命令 | 说明 |
| --- | --- | --- |
| **项目与组查询** | `resolve-path`、`groups`、`group-projects`、`projects`、`list` | 按源码路径定位所属项目与同组前后端入口 |
| **运行环境** | `env check`、`env install`、`env status`、`env cancel`、`env uninstall`、`env mirror` | 检查缺失工具链，配置镜像源并管理托管工具版本 |
| **运行态监控** | `dashboard`、`status <config-id>` | 获取托管实例状态、PID、监听端口及资源占用 |
| **启停、热更新与服务编排** | `start`、`stop`、`restart`、`watch`、`hotswap`、`stacks`、`start-stack`、`stop-stack`、`export-stack`、`import-stack` | 单实例或按 DAG 编排组启停服务，开启源码监听热重载、执行 JVM 字节码热更新及导入导出跨机编排蓝图 |
| **日志与保留策略** | `runs <config-id>`、`logs <run-id>`、`delete-run`、`log-retention`、`set-log-retention`、`cleanup-logs` | 排查构建或运行时日志，查询与自动清理过期运行日志 |
| **导入与参数** | `import`、`scan-group`、`create-group`、`configure`、`project-configure`、`type-configure` | 导入项目、维护分组并管理三层启动参数（`app` / `jvm` / `env`） |

所有 CLI 命令成功时向 `stdout` 输出 JSON（`quaker skill` 输出原始 `SKILL.md`），失败时向 `stderr` 输出原因并以非零状态码退出；首次调用会按需自动启动本机后台。同时支持在 Claude Code、Cursor、Windsurf、Codex 等客户端配置 `quaker stdio`（或 `quaker mcp --stdio`）接入内置的 **22 工具原生 Stdio MCP 服务**（可在「设置 → AI 接入」一键复制 JSON 配置）。

## 从源码开发

### 启动桌面端与后台

在图形会话中从仓库根目录运行桌面端（单一根包默认开启 `gui` 特性）：

```sh
cargo run --locked
```

如需单独在前台调试本机 IPC 后台或编译纯无头 CLI 版本（`--no-default-features`），可执行：

```sh
cargo run --locked -- serve
cargo build --locked --no-default-features
```

随后启动的桌面端会复用该后台实例。各平台状态目录与 IPC 端点如下：

| 平台 | 状态目录 | IPC 端点 |
| --- | --- | --- |
| **Linux** | `${XDG_STATE_HOME:-~/.local/state}/quaker/` | `$XDG_RUNTIME_DIR/quaker/control.sock`（日志位于同目录 `daemon.log`） |
| **macOS** | `~/Library/Application Support/quaker` | 当前用户临时目录下的 `quaker/control.sock` |
| **Windows** | `%LOCALAPPDATA%\quaker` | `%LOCALAPPDATA%\quaker\control.sock`（需支持 AF_UNIX） |

### 集成测试

```sh
cargo build --locked
QUAKER_TEST_SYSTEMD=1 python3 tests/backend.py -v
```

### 构建发行包

请在目标平台上执行对应打包脚本，产物生成于 `target/dist/`：

- **macOS**：安装 Xcode Command Line Tools 或 Xcode 后运行 `./packaging/macos/bundle-macos.sh`（本地 ad-hoc 签名）。
- **Windows x64**：安装 MSVC、Windows SDK 与 WiX CLI 4.0.6，执行 `wix extension add --global WixToolset.Bal.wixext/4.0.6` 后在 PowerShell 运行 `.\packaging\windows\package-windows.ps1`。
- **Linux**：默认生成 `.tar.gz`，也可按需生成 DEB（需 `dpkg-dev`）、RPM（需 `rpm`）、AppImage（需 `curl`、`patchelf`、`squashfs-tools`）或无头包 `--headless`：

```sh
./packaging/linux/package-linux.sh
./packaging/linux/package-linux.sh --deb
./packaging/linux/package-linux.sh --rpm
./packaging/linux/package-linux.sh --appimage
./packaging/linux/package-linux.sh --headless
```

运行桌面端需要兼容的图形库与驱动；在 Linux 上启动托管服务需要支持 `--expand-environment=no` 的 `systemd` 用户服务。推送 `vMAJOR.MINOR.PATCH` 标签会触发 GitHub Actions 构建并验证 8 种格式共 13 个发行附件，详情见[发行与升级流程](docs/release-updates.md)。

## 路线图

- [x] 完成架构、启动配置和 AI 项目查询设计
- [x] 打通 Cargo 项目的桌面启动、停止和日志查看
- [x] 实现项目组后台、Node 开发脚本和 AI 按源码路径查询同组项目
- [x] 在桌面打开项目、扫描项目组并通过项目树切换启动入口
- [x] 接入桌面多选入组、分层参数编辑、草稿保存和故障日志定位
- [x] 接入 Maven Java/Kotlin（含 Spring Boot）及前端工作区
- [x] 上线实时运行看板（资源占用与监听端口）与 AI CLI 进程控制
- [x] 接入 Gradle Java/Kotlin（Spring Boot / Ktor / Quarkus / Micronaut）与 Bun 全栈工作区
- [x] 上线可视化 DAG 服务编排蓝图（跨机导入导出与就绪探针）、日志搜索与保留期限自动清理、22 工具原生 Stdio MCP 服务
- [x] 实现 JVM 字节码 HotSwap（含 Spring Boot DevTools 协同）、零停机源码监听自动热重载（编译失败不断服）、前端开发服务器实时 HMR 状态展示，以及 Linux / macOS / Windows 全平台应用内自更新
- [ ] 完善 AI 接入的细粒度权限确认策略与异常自愈编排

## 参与贡献

欢迎通过 [GitHub Issues](https://github.com/izhimu/Quaker/issues) 讨论设计与使用场景。提出项目适配需求时，请附上项目类型、当前启动命令以及修改代码后期望的行为；**分享配置或日志片段前请先脱敏**。

官方网站：[https://quaker.izhimu.cn/](https://quaker.izhimu.cn/)（静态官网源码见 [website/](website/)，零构建依赖）。

## 赞助支持

Quaker 永久免费且开源。如果它帮你省去了多仓库来回切换终端、排查端口与日志的麻烦，欢迎请作者喝杯咖啡：

| 微信赞赏 | 支付宝 |
| :---: | :---: |
| <img src="website/sponsor-wx.png" width="160" alt="微信赞赏码" /> | <img src="website/sponsor-alipay.png" width="160" alt="支付宝收款码" /> |
| 微信扫码 | 支付宝扫码 |

海外及信用卡用户可前往爱发电支持：

[![爱发电](https://img.shields.io/badge/爱发电-支持作者-946ce6)](https://afdian.com/a/izhimu)
<!-- SPONSORS:START -->
还没有赞助者，来当第一个
<!-- SPONSORS:END -->
