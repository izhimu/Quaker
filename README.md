# Quaker

集中启动和停止分散在不同仓库的 Java/Kotlin 应用（含 Spring Boot）、Rust 程序和 Vue/React 前端，在同一个桌面窗口查看日志。Quaker 采用 Rust 和 GPUI 构建，通过 Skill + CLI 让 AI 客户端从源码路径找到同组的前后端项目。

> [!NOTE]
> Quaker 正在开发中。当前可运行 Maven、Cargo 和前端包脚本，支持分层启动参数、进程启停、历史日志和项目组查询。Gradle、JVM HotSwap 和 AI 进程控制见路线图。

## 运行 Quaker

在 [GitHub Releases](https://github.com/izhimu/Quaker/releases) 选择与系统和处理器匹配的附件。

| 系统 | 安装与启动 |
| --- | --- |
| Windows x64 | 双击 `*-Setup.exe` 安装，或用 `.msi` 部署，两者都提供开始菜单入口。使用便携版时，解压 `*-portable.zip`，运行其中的 `quaker.exe`。 |
| macOS Apple Silicon / Intel | 分别选择 `aarch64.dmg` / `x86_64.dmg`，将 Quaker 拖到「应用程序」。CLI 位于 `/Applications/Quaker.app/Contents/MacOS/quaker`。 |
| Linux x86_64 / ARM64 | Debian / Ubuntu 用 `sudo apt install ./文件名.deb`，Fedora 用 `sudo dnf install ./文件名.rpm`。单文件版给 `.AppImage` 加执行权限后直接运行；选 `.tar.gz` 则解压并运行 `./quaker`。 |

同一可执行文件提供桌面、CLI 和当前用户的后台。关闭桌面后，后台和项目继续运行。Windows 和 macOS 可将窗口最小化到任务栏或 Dock。Linux 在支持 StatusNotifierItem 的桌面上可选择收起到托盘。勾选「本次不再提醒」会记住本次会话的收起方式，可从托盘菜单重新打开或退出 Quaker。移动 Linux 便携包后，重新运行 `./quaker --install-desktop` 可更新快捷方式。

在桌面中点击「打开项目」，通过系统目录选择器选择受信任的目录；左侧「＋」菜单也可扫描项目组和多选管理成员。从项目树选择主类、Cargo bin 或前端脚本后，右侧会显示该入口的分层启动参数、启停操作和按次日志。参数支持类型、项目、入口三个作用域，显式空数组与恢复继承具有不同语义。每次运行都有独立的构建输出、标准输出和标准错误。

### 从源码启动

在系统图形会话中，从仓库根目录执行：

```sh
cargo run --locked --manifest-path desktop/Cargo.toml --bin quaker
```

### 打包

在目标系统上构建。macOS 使用 Xcode Command Line Tools 或 Xcode，执行 `./scripts/package-macos.sh`。Windows x64 使用 MSVC、Windows SDK 和 WiX CLI 4.0.6，先执行 `wix extension add --global WixToolset.Bal.wixext/4.0.6`，再在 PowerShell 执行 `.\scripts\package-windows.ps1`。安装包生成在 `target/dist/`。macOS 包采用本地 ad-hoc 签名，Windows 安装程序未配置发布者签名，首次安装可能出现系统身份验证提示。

Linux 脚本默认生成 `.tar.gz`。以下命令可在 Debian 或 Ubuntu 构建机上为当前架构生成四个包。

```sh
./scripts/package-linux.sh
./scripts/package-linux.sh --deb
./scripts/package-linux.sh --rpm
./scripts/package-linux.sh --appimage
```

除 Rust 和桌面构建依赖外，DEB 需要 `dpkg-dev`，RPM 需要 `rpm`，AppImage 需要 `curl`、`patchelf` 和 `squashfs-tools`。AppImage 构建时会下载并校验对应架构的运行时。四种包均包含 Quaker、项目查询 Skill 和第三方许可。运行图形界面需要兼容的系统库与图形驱动，启动 Cargo 项目需要 Cargo 和支持 `--expand-environment=no` 的 systemd 用户服务。

### 检查更新

打开「设置 → 软件更新」，点击「检查更新」。Linux `.tar.gz` 用户可以在发现新版本后点击「下载并安装」，保存当前编辑，再退出并重新打开 Quaker。安装会校验 GitHub 提供的 SHA-256，并在安装目录保留 `quaker.previous`。源码构建和安装目录不可写时，可以从 GitHub 下载并解压新版。已运行的后台进程在下一次启动时载入新版。

DEB 和 RPM 通过包管理器升级，AppImage 退出后替换原文件。Windows 和 macOS 通过设置页的 GitHub Releases 链接下载安装包升级。推送 `vMAJOR.MINOR.PATCH` 标签会触发八种格式、共 13 个发行附件的构建和验证，全部通过后发布到同一个 Release。[发行与升级流程](docs/release-updates.md)

### 分模块开发

桌面 crate 位于 `desktop/`，后台 crate 位于仓库根目录。单独调试后台可执行 `cargo run --locked --bin quakerd`；随后打开 Quaker 会复用该实例。Linux 后台的 IPC 端点为 `$XDG_RUNTIME_DIR/quaker/control.sock`，自动启动日志位于同目录的 `daemon.log`。Linux 状态目录默认为 `~/.local/state/quaker/`。Windows 状态目录为 `%LOCALAPPDATA%\quaker`，macOS 为 `~/Library/Application Support/quaker`。[本地 IPC 接口](docs/ipc.md)

## 主要功能

- **按项目组组织源码。** 后台支持单独导入项目、扫描父目录自动建组，也支持多选已登记的项目加入同一组。一个项目可同时属于多个组。
- **分层保存启动参数。** 为 Maven、Cargo 或 Node 设置全局默认参数，按项目或启动入口覆盖。恢复继承后，下次启动使用上层的最新值。
- **按次管理进程和日志。** 从启动入口运行或停止服务，按运行记录读取构建输出、stdout 和 stderr。日志默认跟随最新输出，可通过工具栏的「跟随」开关固定当前位置。在「运行历史」中选中已结束或失败的记录，点击垃圾桶图标并确认，即可永久删除记录及日志。关闭窗口后，服务可继续运行。
- **软件设置。** 点击标题栏齿轮，调整界面动画、全局启动参数和日志刷新行为，获取 AI 接入资料，查看后台状态并复制诊断信息。

## 支持的项目

| 项目 | 导入目录 | 启动入口 |
| --- | --- | --- |
| Java / Kotlin（含 Spring Boot） | 含 `pom.xml` 的 Maven 模块或聚合根 | 选择 POM 声明的主类或源码中识别的 Spring Boot 主类。Quaker 编译选定模块及其依赖，再直接启动 JVM。 |
| Rust | 含 `Cargo.toml` 的包或工作区 | 选择 Cargo 报告的 bin。 |
| Vue / React 等前端 | 含 `package.json` 的包、npm / Yarn workspace 或 pnpm 工作区根目录 | 选择 `dev`、`serve`、`start`、`preview` 或命名变体（例如 `dev:test`）。文件热更新由所选开发服务器提供。 |

**Maven 启动参数。** 从「设置 → 全局启动参数 → Maven → JVM 参数」配置所有 Maven 项目的额外 JVM 参数。单独配置时，选中 Maven 启动入口，点击「配置参数」，切到「JVM 参数」并选择「项目」或「启动入口」。可以通过「批量粘贴」导入剪贴板中的整段 JVM 选项。项目需要 `--add-opens` 时，可在 JVM 参数中显式配置。默认 profile 为 `dev`。Spring Boot 的 `--server.port=8081` 等选项在「应用参数」里添加。保存的参数在下次启动时生效。

**Maven 运行环境。** Quaker 优先使用聚合根的 `mvnw`（Windows 为 `mvnw.cmd`），其次使用 PATH 中的 Maven。需要指定 JDK、默认 profile 或环境变量时，可创建 `~/.config/quaker/maven.toml`（Linux 遵循 `XDG_CONFIG_HOME`），Windows 和 macOS 将 `maven.toml` 放在上述状态目录中。在 `[global]` 或 `[programs."/模块绝对目录"]` 下可设置 `java_home`、`profile` 和 `env`。

**前端工具链。** 先在项目中安装依赖，并确保项目使用的 Node.js 和包管理器位于 Quaker 后台的 PATH 中。Quaker 在包目录执行脚本，用该次运行的 stdout / stderr 显示开发服务器地址或启动错误。

## AI 接入

在「设置 → AI 接入」可检查 Skill 安装状态并一键安装或更新到 `~/.agents/skills/quaker/SKILL.md`。使用其他 Skill 目录的客户端可从设置页复制内容后手动安装，或通过 `quaker skill status` / `quaker skill install` 管理。将 `quaker` 加到客户端的 `PATH`，或把设置页显示的可执行文件路径提供给客户端。 [Quaker Skill](skills/quaker/SKILL.md)

在项目中可让 AI 查询同组前后端目录与启动入口、列出配置与实时状态（`list` / `dashboard` / `status`）、启停或重启服务（`start` / `stop` / `restart`）、排查构建与运行日志（`runs` / `logs`），以及导入目录、管理分组或调整启动参数。所有命令在 stdout 返回 JSON（`quaker skill` 输出原始 `SKILL.md`），失败时在 stderr 给出原因并以非零状态退出。首次查询会按需启动后台。`quaker check` 返回已登记项目数。 [本地 IPC 接口](docs/ipc.md)

已有的 `quaker mcp --stdio` 配置可以继续查询项目组。

## 路线图

- [x] 完成架构、启动配置和 AI 项目查询设计
- [x] 打通 Cargo 项目的桌面启动、停止和日志查看
- [x] 实现项目组后台、Node 开发脚本和 AI 按源码路径查询同组项目
- [x] 在桌面打开项目、扫描项目组并通过项目树切换启动入口
- [x] 接入桌面多选入组、分层参数编辑、草稿保存和故障日志定位
- [x] 接入 Maven Java/Kotlin（含 Spring Boot）及前端工作区
- [ ] 接入 Gradle 的 Java/Kotlin 应用
- [ ] 实现 JVM HotSwap、Rust 文件监听重启，以及 Vue/React 开发服务器的热更新状态展示
- [ ] 为 AI 接入增加授权的进程控制和日志查询，验证并发控制、故障恢复和日志保留策略

## 参与贡献

欢迎通过 [GitHub Issues](https://github.com/izhimu/Quaker/issues) 讨论设计和使用场景。提出项目适配需求时，请附上项目类型、当前启动命令，以及修改代码后期望的行为。配置和日志片段请先脱敏。
