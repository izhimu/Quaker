---
name: quaker
description: 在 Quaker 中管理本地项目与服务：按源码路径查找同组前后端项目、列出已登记项目与启动入口、查询运行状态与端口/资源监控、启动/停止/重启服务、查看构建与运行日志，以及导入项目或调整启动参数。用户询问关联仓库、查看服务状态、启停本地服务或排查运行日志时使用。
---

# Quaker 本地项目与服务管理

`quaker` 可来自 `PATH`，或使用用户在 Quaker「设置 → AI 接入」中提供的可执行文件绝对路径。

- 所有命令成功时向 stdout 输出 JSON，失败时在 stderr 输出错误信息并以非零状态码退出。
- 对包含空格或 shell 特殊字符的参数正确加引号；路径参数必须是已存在的绝对路径。
- 首次调用命令时若后台未运行，CLI 会按需自动连接或启动本机后台。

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
- `list` 列出全部启动配置（`Config`），包含 `id`（即 `config_id`）、`name`、`kind`（`maven` / `cargo` / `node`）、`root`、`package`、`bin`、有效 `args` / `jvm_args` 及来源 `args_source` / `jvm_args_source`，以及当前活跃的 `current_run`。

## 2. 运行状态与资源监控

```sh
quaker dashboard
quaker status "$config_id"
```

- `dashboard` 获取实时运行看板快照（`instances`、`interfaces`、`disks`），包含每个活跃实例的 `config_id`、`run_id`、`status`、`pid`、`processes`、监听端口 `listeners`（`protocol`、`address`、`port`）、CPU/内存/IO/网络计数。
- `status "$config_id"` 查询单个启动配置，返回 `{"config": ..., "instance": ...}`（未运行时 `instance` 为 `null`）。

## 3. 启动、停止与重启服务

```sh
quaker start "$config_id"
quaker stop "$config_id" ["$run_id"]
quaker restart "$config_id" ["$run_id"]
quaker stacks
quaker stack "$stack_id"
quaker create-stack "$name" [--desc "$desc"] [--config "$config_id"...] [--env KEY=VALUE...]
quaker delete-stack "$stack_id"
quaker start-stack "$stack_id"
quaker stop-stack "$stack_id"
quaker restart-stack "$stack_id"
```

- `start` 构建（Maven / Cargo）并启动指定配置，返回 `Run`。若已在运行则直接返回当前运行实例；若返回 `BUILD_FAILED`，可用 `quaker runs "$config_id"` 找到最新失败记录并通过 `quaker logs "$run_id" --stream build` 查看构建错误。
- `stop` 停止活跃实例。建议传入已知的 `run_id` 防止 `STALE_RUN` 竞态误停新实例；省略 `run_id` 时自动查询并停止当前活跃运行。
- `restart` 先停止当前活跃实例（若存在），再重新构建并启动，返回新的 `Run`。
- `stacks` / `start-stack` / `stop-stack` / `restart-stack` 用于管理与一键启停逻辑「编排组」；启动编排组时，不同工作区并发启动、同工作区串行构建，并将编排组环境变量覆盖到组内各项目启动参数之上。

## 4. 运行历史与日志排查

```sh
quaker runs "$config_id"
quaker logs "$run_id" [--stream stdout|stderr|build]
quaker delete-run "$config_id" "$run_id"
```

- `runs` 按从新到旧列出指定启动配置的运行记录（`id`、`status`、`detail`）。
- `logs` 读取指定运行记录最近 64 KiB 日志（`--stream` 默认 `stdout`，可选 `stdout` / `stderr` / `build`），返回 `{"text": "...", "truncated": bool}`。排查编译报错看 `build`，排查运行时报错应同时检查 `stderr` 和 `stdout`。
- `delete-run` 删除已结束或失败（`exited` / `failed`）的运行记录及日志。

## 5. 导入目录、分组与启动参数

```sh
quaker import "$project_dir"
quaker delete-project "$project_id"
quaker scan-group "$root_dir"
quaker create-group "$name" ["$project_id"...]
quaker add-to-group "$group_id" "$project_id"...
quaker remove-from-group "$group_id" "$project_id"...
quaker type-settings <maven|cargo|node> [--jvm|--env]
quaker project-settings "$project_id" [--jvm|--env]
quaker configure "$config_id" [--jvm|--env] (--inherit | --empty | -- [arg...])
quaker project-configure "$project_id" [--jvm|--env] (--inherit | --empty | -- [arg...])
quaker type-configure <maven|cargo|node> [--jvm|--env] (--inherit | --empty | -- [arg...])
```

- `delete-project` 从 Quaker 删除已登记项目、所属分组关系、启动配置及全部历史运行记录与日志（不删除磁盘源码文件）；若该项目下仍有运行中或未结束的实例，返回 `BUSY`。
- 参数优先级从高到低为：启动入口（`configure`）> 项目（`project-configure`）> 类型（`type-configure`）> 默认值。环境变量（`--env`，格式 `KEY=VALUE`）按 Key 逐层合并覆盖，通过编排组启动时编排组环境变量优先级最高。
- `--inherit` 恢复继承上层参数；`--empty` 显式设为空列表 `[]`；`-- [arg...]` 按原样传递参数列表（可安全包含以 `-` 或 `--` 开头的选项）；`--jvm` 仅支持 `maven` 项目。

## 6. 运行环境检查与按需安装

```sh
quaker env check [--refresh]
quaker env toggle <env_id> <on|off>
quaker env preflight <on|off>
quaker env policy <system_first|managed_first>
quaker env mirror <official|cn>
quaker env install <env_id> [--version <ver>] [--with-deps] [--async]
quaker env status [<job_id>]
quaker env cancel <job_id>
quaker env uninstall <env_id>
```

- `env check` 返回宿主系统能力（`host_checks`）、各工具链状态（`environments`）与已登记项目缺失提醒（`project_issues`）。
- 当 `import` 或 `start` 返回 `TOOLCHAIN_MISSING` 时，按报错 ID 查看 `quaker env check` 返回的工具链。对 `installable=true` 的条目可在获得用户授权后执行 `quaker env install <env_id> --with-deps`。桌面用户可在「设置 → 运行环境」安装 mvnd，并在「Maven 与 Kotlin 构建」按全局或模块设置构建工具、增量编译和 Kotlin 编译守护进程。`quaker env toggle <env_id> off` 仅关闭检测。

## 7. 操作边界

- 只读查询（`check`、`resolve-path`、`list`、`dashboard`、`status`、`runs`、`logs`、`env check`、`env status` 等）可直接执行。
- 涉及启停或重启服务、删除运行记录、导入或删除项目、修改配置参数或安装/卸载运行环境时，应符合用户本次任务的明确授权，并严格依据命令真实输出汇报结果。
