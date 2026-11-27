# Quaker

用一个桌面窗口启动、重启和调试分散在不同仓库里的 Java/Kotlin 应用（含 Spring Boot）、Rust 程序和 Vue/React 前端。Quaker 采用 Rust 和 GPUI 构建，通过 MCP over stdio 让 AI 客户端从源码路径找到同组的前后端项目。

> [!NOTE]
> Quaker 正在开发中。桌面端和后台已接通 Cargo 工作区导入、启动参数保存、进程启停和历史日志。后台还支持项目组、Node 启动脚本、按类型设置默认参数和 MCP 只读查询。项目组的图形操作入口、JVM 适配和 AI 进程控制仍在开发中。

## 运行 Quaker

解压 Linux 发行包，在解压目录中双击 `quaker` 或执行 `./quaker`。同一个可执行文件提供桌面和后台：打开窗口时自动连接当前用户的后台，首次使用会按需启动。关闭窗口后，运行中的项目和后台继续工作。

在桌面中输入受信任的 Cargo 目录并导入，选择 bin，保存启动参数后点击启动。每次运行都有独立的构建输出、标准输出和标准错误。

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
- **分层保存启动参数。** 为 Cargo 或 Node 设置全局默认参数，按项目或启动入口覆盖。恢复继承后，下次启动使用上层的最新值。
- **按次管理进程和日志。** 从启动入口运行或停止服务，按运行记录读取构建输出、stdout 和 stderr。关闭窗口后，服务可继续运行。

## 项目支持计划

| 启动目标 | 从哪里启动 | 修改代码后 |
| --- | --- | --- |
| Java / Kotlin 应用（含 Spring Boot） | 选择 Maven 模块或 Gradle 子项目的主类；Spring Boot 可配置 Spring profile 和应用参数 | 兼容的方法体改动可用 JVM HotSwap；启用 DevTools 的 Spring Boot 项目可在重新编译后自动重启应用上下文 |
| Rust 程序 | 选择 Cargo workspace 成员及其 bin 目标 | 手动或在保存后重新构建并重启；编译失败时保留原进程 |
| Vue / React 前端 | 通过 npm、pnpm 或 Yarn 运行所选包的开发脚本 | 沿用项目开发服务器的能力，例如 Vue 单文件组件 HMR 或 React Fast Refresh |

首版面向提供 systemd 用户服务的 Linux 开发机。JVM 项目需要匹配的 JDK，构建优先使用仓库中的 Maven Wrapper 或 Gradle Wrapper。Rust 项目使用 Cargo，前端使用 Node.js 和项目声明的包管理器。其他前端项目也可选择已有的开发脚本，热更新能力按项目配置识别。

## AI 接入

将 MCP 客户端的 `command` 设为本机 `quaker` 可执行文件的绝对路径，将 `args` 设为 `["mcp", "--stdio"]`。首次查询会按需启动后台，无需打开窗口。

例如，在后端模块下问 AI「和这个服务同组的前端源码在哪里？」。工具 `quaker_resolve_path` 接受源码文件或目录的绝对路径，返回已登记的项目、所属组及其他成员的源码目录和启动入口。`quaker_group_projects` 可以按组 ID 再次查询成员。这两个只读工具仅返回目录元数据，启动参数和运行日志留在本地管理接口。[本地 IPC 接口](docs/ipc.md)

## 路线图

- [x] 完成架构、启动配置和 MCP 工具契约设计
- [x] 打通 Cargo 项目的桌面启动、停止和日志查看
- [x] 实现项目组后台、Node 开发脚本和 AI 按源码路径查询同组项目
- [ ] 接入桌面项目组管理和分层参数编辑
- [ ] 接入 Maven、Gradle 的 Java/Kotlin 应用（含 Spring Boot）
- [ ] 实现 JVM HotSwap、Rust 文件监听重启，以及 Vue/React 开发服务器的热更新状态展示
- [ ] 为 MCP 增加授权的进程控制和日志工具，验证并发控制、故障恢复和日志保留策略

## 参与贡献

欢迎通过 [GitHub Issues](https://github.com/izhimu/Quaker/issues) 讨论设计和使用场景。提出项目适配需求时，请附上项目类型、当前启动命令，以及修改代码后期望的行为。配置和日志片段请先脱敏。
