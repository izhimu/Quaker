# Quaker

集中启动和停止分散在不同仓库的 Java/Kotlin 应用（含 Spring Boot）、Rust 程序和 Vue/React 前端，在同一个桌面窗口查看日志。Quaker 采用 Rust 和 GPUI 构建，通过 MCP over stdio 让 AI 客户端从源码路径找到同组的前后端项目。

> [!NOTE]
> Quaker 正在开发中。当前可运行 Maven、Cargo 和前端包脚本，支持分层启动参数、进程启停、历史日志和项目组查询。Gradle、JVM HotSwap 和 AI 进程控制见路线图。

## 运行 Quaker

解压 Linux 发行包，在解压目录中双击 `quaker` 或执行 `./quaker`。同一个可执行文件提供桌面和后台：打开窗口时自动连接当前用户的后台，首次使用会按需启动。关闭窗口后，运行中的项目和后台继续工作。

在桌面中点击「打开项目」，通过系统目录选择器选择受信任的目录；左侧「＋」菜单也可扫描项目组和多选管理成员。从项目树选择主类、Cargo bin 或前端脚本后，右侧会显示该入口的分层启动参数、启停操作和按次日志。参数支持类型、项目、入口三个作用域，显式空数组与恢复继承具有不同语义。每次运行都有独立的构建输出、标准输出和标准错误。

### 从源码启动

在 Linux 图形会话中，从仓库根目录执行：

```sh
cargo run --locked --manifest-path desktop/Cargo.toml --bin quaker
```

### 打包

```sh
./scripts/package-linux.sh
```

脚本构建 Release 版本，在 `target/dist/` 生成 `quaker-<版本>-linux-<架构>.tar.gz`，其中包含一个可执行文件及第三方许可。运行环境需要兼容的 Linux 系统库和图形驱动；启动 Cargo 项目时需要 Cargo 和支持 `--expand-environment=no` 的 systemd 用户服务。

### 分模块开发

桌面 crate 位于 `desktop/`，后台 crate 位于仓库根目录。单独调试后台可执行 `cargo run --locked --bin quakerd`；随后打开 Quaker 会复用该实例。后台的 IPC 端点为 `$XDG_RUNTIME_DIR/quaker/control.sock`，自动启动日志位于同目录的 `daemon.log`。配置与运行历史按 `XDG_STATE_HOME` 保存，默认在 `~/.local/state/quaker/`。[本地 IPC 接口](docs/ipc.md)

## 主要功能

- **按项目组组织源码。** 后台支持单独导入项目、扫描父目录自动建组，也支持多选已登记的项目加入同一组。一个项目可同时属于多个组。
- **分层保存启动参数。** 为 Maven、Cargo 或 Node 设置全局默认参数，按项目或启动入口覆盖。恢复继承后，下次启动使用上层的最新值。
- **按次管理进程和日志。** 从启动入口运行或停止服务，按运行记录读取构建输出、stdout 和 stderr。关闭窗口后，服务可继续运行。

## 支持的项目

| 项目 | 导入目录 | 启动入口 |
| --- | --- | --- |
| Java / Kotlin（含 Spring Boot） | 含 `pom.xml` 的 Maven 模块或聚合根 | 选择 POM 声明的主类或源码中识别的 Spring Boot 主类。Quaker 编译选定模块及其依赖，再直接启动 JVM。 |
| Rust | 含 `Cargo.toml` 的包或工作区 | 选择 Cargo 报告的 bin。 |
| Vue / React 等前端 | 含 `package.json` 的包、npm / Yarn workspace 或 pnpm 工作区根目录 | 选择 `dev`、`serve`、`start`、`preview` 或命名变体（例如 `dev:test`）。文件热更新由所选开发服务器提供。 |

**已有 JDock 项目。** 直接导入原 Maven 工程即可。Quaker 优先使用聚合根的 `mvnw`，其次使用 PATH 中的 Maven。启动时读取已有的 `~/.config/jdock/config.toml`（遵循 `XDG_CONFIG_HOME`），按全局配置和模块绝对路径应用 JDK、profile、JVM 参数、环境及应用参数。Quaker 中显式保存的应用参数优先，空数组也可覆盖 JDock 的应用参数。默认 profile 为 `dev`，保留 JDock 使用的 14 项 Java 模块开放设置。

**前端工具链。** 先在项目中安装依赖，并确保项目使用的 Node.js 和包管理器位于 Quaker 后台的 PATH 中。Quaker 在包目录执行脚本，用该次运行的 stdout / stderr 显示开发服务器地址或启动错误。

## AI 接入

将 MCP 客户端的 `command` 设为本机 `quaker` 可执行文件的绝对路径，将 `args` 设为 `["mcp", "--stdio"]`。首次查询会按需启动后台，无需打开窗口。

例如，在后端模块下问 AI「和这个服务同组的前端源码在哪里？」。工具 `quaker_resolve_path` 接受源码文件或目录的绝对路径，返回已登记的项目、所属组及其他成员的源码目录和启动入口。`quaker_group_projects` 可以按组 ID 再次查询成员。这两个只读工具仅返回目录元数据，启动参数和运行日志留在本地管理接口。[本地 IPC 接口](docs/ipc.md)

## 路线图

- [x] 完成架构、启动配置和 MCP 工具契约设计
- [x] 打通 Cargo 项目的桌面启动、停止和日志查看
- [x] 实现项目组后台、Node 开发脚本和 AI 按源码路径查询同组项目
- [x] 在桌面打开项目、扫描项目组并通过项目树切换启动入口
- [x] 接入桌面多选入组、分层参数编辑、草稿保存和故障日志定位
- [x] 接入 Maven Java/Kotlin（含 Spring Boot）、JDock 启动配置及前端工作区
- [ ] 接入 Gradle 的 Java/Kotlin 应用
- [ ] 实现 JVM HotSwap、Rust 文件监听重启，以及 Vue/React 开发服务器的热更新状态展示
- [ ] 为 MCP 增加授权的进程控制和日志工具，验证并发控制、故障恢复和日志保留策略

## 参与贡献

欢迎通过 [GitHub Issues](https://github.com/izhimu/Quaker/issues) 讨论设计和使用场景。提出项目适配需求时，请附上项目类型、当前启动命令，以及修改代码后期望的行为。配置和日志片段请先脱敏。
