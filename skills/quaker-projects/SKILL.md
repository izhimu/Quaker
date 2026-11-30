---
name: quaker-projects
description: 在 Quaker 已登记的本地项目中查找与当前源码同组的前端、后端和启动入口。用户询问关联仓库、项目组成员或跨仓库联调入口时使用。
---

# 查询 Quaker 项目组

从用户提供的源码文件、目录或当前工作区取得实际存在的绝对路径。通过 shell 运行以下命令，并对包含空格或 shell 特殊字符的参数正确加引号。

```sh
quaker resolve-path "$source_path"
quaker group-projects "$group_id"
```

- `resolve-path` 返回 `projects` 与 `groups`。每个项目包含 `id`、`name`、`kind`、`path` 与 `targets`。每个组包含自己的 `id`、`name`、`projects`。路径匹配到扫描根时，`projects` 可以为空，使用 `groups` 中的成员即可。
- `group-projects` 接受已知组 ID，返回该组的成员。一次 `resolve-path` 已经带齐组内成员时，直接使用其结果。存在多个组时按组列出结果。`targets` 提供 `config_id` 和 `name`，用于定位启动入口。
- `groups` 为空时，说明匹配到的项目未加入任何组。看到 `NOT_FOUND` 时，说明该路径在 Quaker 中没有匹配记录。按命令的真实输出回答。
- `quaker` 可以来自 `PATH`，也可以使用用户在 Quaker「设置 → AI 接入」中复制的可执行文件绝对路径。命令失败时读取 stderr。可运行 `quaker check` 检查本机是否能连到后台，成功时返回已登记项目数。

这些命令只查询已登记的目录和启动入口。涉及改动源码或运行项目时，按用户本次任务的授权处理。
