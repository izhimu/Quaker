---
name: quaker
description: 在 Quaker 中管理本地多语言项目与服务编排：按源码路径查找同组前后端项目、列出已登记项目与启动入口、查询实时运行状态与端口/资源监控、启停/重启单服务或 DAG 编排组、开启源码监听自动热重载（编译失败不断服）与前端 HMR 状态监控、对运行中 Maven/Gradle 服务执行 JVM 字节码 HotSwap 热更新、导入导出编排蓝图、读取构建与运行日志及管理日志保留清理策略、导入项目、配置分层参数与环境变量、检测及按需安装运行环境。用户询问关联仓库、查看服务状态、启停或热更新本地服务、排查运行日志时使用。
---

# Quaker 本地项目与服务编排管理

`quaker` 可来自 `PATH`，或使用用户在 Quaker「设置 → AI 接入」中提供的可执行文件绝对路径（若客户端已接入 `quaker stdio` / `quaker mcp --stdio` 原生 MCP 服务，也可直接调用对应的 `quaker_*` MCP 工具）。

- 所有 CLI 子命令成功时向 stdout 输出 JSON，失败时在 stderr 输出带错误码前缀（如 `INVALID:`、`NOT_FOUND:`、`BUSY:`、`BUILD_FAILED:`、`STALE_RUN:`、`TOOLCHAIN_MISSING:`）的错误信息并以非零状态码退出。
- 对包含空格或 shell 特殊字符的参数正确加引号；路径参数必须是已存在的绝对路径。
- 首次调用命令时若本机后台守护进程未运行，CLI 会按需自动连接或启动后台。

## 1. 查询项目、项目组与启动入口

```sh
quaker check
quaker resolve-path "$source_path"
quaker group-projects "$group_id"
quaker groups
quaker projects
quaker list
```

- `check` 检查本地后台连接，成功返回 `{"registered_projects": N}`。
- `resolve-path` 按源码文件或目录路径查找最近的已登记项目与所属组，返回 `projects` 和 `groups`（含成员 `targets[].config_id` 与 `targets[].name`）。路径匹配到扫描根时 `projects` 可为空，直接使用 `groups` 中成员即可；返回 `NOT_FOUND` 表示该路径未在 Quaker 登记。
- `groups` / `group-projects` 查询全部项目组或指定组的成员。
- `projects` 列出全部已登记项目及启动入口。
- `list` 列出全部启动配置（`Config`），包含 `id`（即 `config_id`）、`project_id`、`name`、`kind`（`maven` / `gradle` / `cargo` / `node`）、`root`、`package`、`bin`、有效 `args` / `jvm_args` / `env` 及来源 `args_source` / `jvm_args_source` / `env_source`，以及当前活跃的 `current_run`。

## 2. 运行状态与资源监控

```sh
quaker dashboard
quaker status "$config_id"
```

- `dashboard` 获取实时运行看板快照（`instances`、`interfaces`、`disks`），包含每个活跃实例的 `config_id`、`run_id`、`status`、`pid`、`processes`、监听端口 `listeners`（`protocol`、`address`、`port`）、CPU/内存/IO/网络计数。
- `status "$config_id"` 查询单个启动配置，返回 `{"config": ..., "instance": ...}`（未运行时 `instance` 为 `null`）。

## 3. 启动、停止、重启服务与 DAG 编排组

```sh
quaker start "$config_id"
quaker stop "$config_id" ["$run_id"]
quaker restart "$config_id" ["$run_id"]
quaker watch ["$config_id"] [on|off]
quaker hotswap "$config_id"
quaker stacks
quaker stack "$stack_id"
quaker create-stack "$name" [--desc "$desc"] [--config "$config_id"...] [--env KEY=VALUE...]
quaker delete-stack "$stack_id"
quaker export-stack "$stack_id"
quaker import-stack <file-or-json> [--name "$name"]
quaker start-stack "$stack_id"
quaker stop-stack "$stack_id"
quaker restart-stack "$stack_id"
```

- `start` 构建（Maven / Gradle / Cargo）并启动指定配置，返回 `Run`。若已在运行则直接返回当前运行实例；若返回 `BUILD_FAILED`，可用 `quaker runs "$config_id"` 找到最新失败记录并通过 `quaker logs "$run_id" --stream build` 查看构建错误。
- `stop` 停止活跃实例。建议传入已知的 `run_id` 防止 `STALE_RUN` 竞态误停新实例；省略 `run_id` 时自动查询并停止当前活跃运行。
- `restart` 先停止当前活跃实例（若存在），再重新构建并启动，返回新的 `Run`。
- `watch ["$config_id"] [on|off]` 查询或切换源码监听零停机热重载与前端 HMR 状态（对应 MCP `quaker_watch`）：省略 `on|off` 时返回框架热更新能力（如 `Vue HMR (Vite)`、`React Fast Refresh`、`Next.js Fast Refresh`、`Spring DevTools`、`JVM HotSwap`、`Cargo 源码热重载`）及实时 HMR 更新计数；传 `on`/`off` 时为 Cargo / Maven / Gradle / 常驻脚本开启或关闭「先后台编译、成功后平滑切换、编译失败保留旧实例不断服」的源码监听。
- `hotswap "$config_id"` 对运行中的 Maven / Gradle JVM 服务执行增量编译与字节码热更新（对应 MCP `quaker_hotswap`）：利用 JDK `jcmd JVMTI.agent_load` 与 `Instrumentation.redefineClasses` 在不改变 PID 和内存会话的前提下替换方法体字节码；若检测到 `spring-boot-devtools` 则自动触发增量上下文热重载；若包含新增字段或方法签名等结构性变更则返回 `HOTSWAP_STRUCTURAL_CHANGE` 提示完整重启。
- `stacks` / `stack "$stack_id"` 查询全部编排组或单个编排组详情（含成员节点、就绪探针 `started` / `tcp` / `http` / `log` / `auto_port`、节点与组级环境变量、失败策略 `abort` / `continue` / `rollback` 及 DAG 依赖边 `edges`）。
- `start-stack` / `restart-stack` 按 DAG 依赖拓扑分层并发启动（共享同一工作区的构建自动串行化），前置节点通过就绪探针后才触发下游节点，并按失败策略处理异常或回滚；`stop-stack` 按依赖逆序停止（叶子节点先停）。组级与节点级环境变量支持 `${VAR}` 引用解析（最多 4 轮），并覆盖到目标启动环境之上。
- `export-stack "$stack_id"` 导出可跨机器共享的 `quaker.orchestration/v2-blueprint` 蓝图 JSON（剥离本机 `config_id` 与绝对路径，保留探针、环境变量、失败策略与依赖连线）。
- `import-stack <file-or-json> [--name "$name"]` 从蓝图文件路径或原始 JSON 字符串导入编排组（可选 `--name` 指定新名称），自动按 `(project_name, target_name, kind)` 匹配本机已登记启动入口并重映射 DAG 连线，返回 `{stack, matched_nodes, unmatched_nodes, imported_edges, skipped_edges}`。

## 4. 运行历史、日志排查与自动清理

```sh
quaker runs "$config_id"
quaker logs "$run_id" [--stream stdout|stderr|build]
quaker delete-run "$config_id" "$run_id"
quaker log-retention
quaker set-log-retention [--auto true|false] [--max-age-days N] [--max-total-mb N]
quaker cleanup-logs [--all]
```

- `runs` 按从新到旧列出指定启动配置的运行记录（`id`、`status`、`detail`、所属编排组 `stack_id` / `stack_name` 等）。
- `logs` 读取指定运行记录最近 64 KiB 日志（`--stream` 默认 `stdout`，可选 `stdout` / `stderr` / `build`），返回 `{"text": "...", "truncated": bool}`。排查编译报错看 `build`，排查运行时报错应同时检查 `stderr` 和 `stdout`。
- `delete-run` 删除单条已结束或失败（`exited` / `failed`）的运行记录及日志。
- `log-retention` 查询历史日志磁盘占用统计（`total_bytes`、`cleanable_bytes`、`finished_runs`、`active_runs`、`expired_runs`、`expired_bytes`）与当前保留策略 `policy`（默认开启自动清理、保留 7 天、上限 1024 MiB）。
- `set-log-retention` 更新自动清理开关、最大保留天数或总容量上限（`0` 表示不限制该维度）；`cleanup-logs` 立即按当前策略清理过期日志，加 `--all` 则清理全部已结束的历史运行记录（运行中实例不受影响）。

## 5. 导入目录、分组与分层启动参数

```sh
quaker import "$project_dir"
quaker delete-project "$project_id"
quaker scan-group "$root_dir"
quaker create-group "$name" ["$project_id"...]
quaker add-to-group "$group_id" "$project_id"...
quaker remove-from-group "$group_id" "$project_id"...
quaker type-settings <maven|gradle|cargo|node> [--jvm|--env]
quaker project-settings "$project_id" [--jvm|--env]
quaker configure "$config_id" [--jvm|--env] (--inherit | --empty | -- [arg...])
quaker project-configure "$project_id" [--jvm|--env] (--inherit | --empty | -- [arg...])
quaker type-configure <maven|gradle|cargo|node> [--jvm|--env] (--inherit | --empty | -- [arg...])
```

- `delete-project` 从 Quaker 删除已登记项目、所属分组关系、启动配置及全部历史运行记录与日志（不删除磁盘源码文件）；若该项目下仍有运行中或未结束的实例，返回 `BUSY`。
- 参数优先级从高到低为：启动入口（`configure`）> 项目（`project-configure`）> 类型（`type-configure`）> 默认值。环境变量（`--env`，格式 `KEY=VALUE`）按 Key 逐层合并覆盖，通过编排组启动时节点与编排组环境变量优先级最高。
- `--inherit` 恢复继承上层参数；`--empty` 显式设为空列表 `[]`；`-- [arg...]` 按原样传递参数列表（可安全包含以 `-` 或 `--` 开头的选项）；`--jvm` 支持 `maven` 与 `gradle` 项目，且 `--jvm` 与 `--env` 不能同时指定。

## 6. 运行环境检查与按需安装

```sh
quaker env check [--refresh]
quaker env toggle <env_id> <on|off>
quaker env preflight <on|off>
quaker env policy <system_first|managed_first>
quaker env mirror <official|cn>
quaker env mirror custom "$mirror_url"
quaker env install <env_id> [--version <ver>] [--with-deps] [--async]
quaker env status [<job_id>]
quaker env cancel <job_id>
quaker env uninstall <env_id>
```

- `env check` 返回宿主系统能力（`host_checks`）、各工具链状态（`environments`）与已登记项目缺失提醒（`project_issues`）。
- 当 `import` 或 `start` 返回 `TOOLCHAIN_MISSING` 时，按报错 ID 查看 `quaker env check` 返回的工具链。对 `installable=true` 的条目可在获得用户授权后执行 `quaker env install <env_id> --with-deps`。桌面用户可在「设置 → 运行环境」安装 mvnd，并在「Maven 与 Kotlin 构建」按全局或模块设置构建工具、增量编译和 Kotlin 编译守护进程。`quaker env toggle <env_id> off` 仅关闭检测。

## 7. 操作边界

- 只读查询（`check`、`resolve-path`、`group-projects`、`groups`、`projects`、`list`、`dashboard`、`status`、`watch` 不带 `on|off`、`stacks`、`stack`、`export-stack`、`runs`、`logs`、`log-retention`、`type-settings`、`project-settings`、`env check`、`env status`）可直接执行。
- 涉及启停或重启服务/编排组、切换源码监听（`watch ... on|off`）、触发 JVM 字节码热更新（`hotswap`）、创建/导入/删除编排组、清理运行记录或调整保留策略、导入或删除项目、修改配置参数或安装/卸载运行环境时，应符合用户本次任务的明确授权，并严格依据命令真实输出汇报结果。
