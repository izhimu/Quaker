# 本地后台接口 v1

第一阶段交付 Cargo 工作区的可运行 bin。桌面端连接 `$XDG_RUNTIME_DIR/quaker/control.sock`，连接缺失时由同一 `quaker` 可执行文件以 `--daemon` 模式启动后台。并发打开窗口时按用户运行目录串行激活；重连会复用或重新启动后台。开发者仍可单独运行 `quakerd`。客户端在后台线程进行 I/O，每次打开一个 Unix stream，写入一行 UTF-8 JSON 并读取一行响应。

请求外层为 `{"version":1,"method":"list","params":{}}`。成功为 `{"ok":true,"data":...}`，失败为 `{"ok":false,"error":{"code":"...","message":"..."}}`。本版为本机桌面 IPC。启动、停止返回时动作已完成；耗时构建期间其他连接仍能查询状态。

| method | params 字段 | 成功时的 data |
| --- | --- | --- |
| list | 无 | Config 数组 |
| import | path: string，用户选择且信任的 Cargo 目录 | 本次发现或复用的 Config 数组，每个 package/bin 一份 |
| configure | config_id: string，args: string[] | 修改后的 Config，参数逐项传递到下一次启动 |
| start | config_id: string | Run |
| stop | config_id: string，run_id: string（用户当时看到的活跃实例） | Run |
| runs | config_id: string | Run 数组，新到旧 |
| logs | run_id: string，stream: stdout 或 stderr 或 build | {"text":string,"truncated":bool}，最近 64 KiB |

Config 包含 id、name、root、package、bin（均为字符串），args（字符串数组）和 current_run（Run 或 null）。Run 包含 id、config_id、status（building / starting / running / stopping / exited / failed / unknown）、detail（字符串）。current_run 仅在配置被占用时存在；历史可通过 runs 查询。构建失败时在历史中保留 run 及 build 输出。空列表显示真实空态。错误码包括 INVALID、NOT_FOUND、BUSY、STALE_RUN、BUILD_FAILED、SYSTEM、INTERNAL。

单个请求含换行最多 256 KiB。重复导入同一 workspace 的 package/bin 保留其配置 ID 和参数。重复启动已运行的配置返回现有实例，同一工作区在构建或启动过程中再次提交构建返回 BUSY。后台先构建所选 Cargo bin，再由 systemd 用户管理器托管该可执行文件；工作目录为该包的清单目录。自然退出且 unit 已回收时显示“退出码未知”。当前日志只限单次读取大小，尚未实现磁盘保留期限。

集成验证先运行 `cargo build --locked`，再运行 `QUAKER_TEST_SYSTEMD=1 python3 tests/backend.py -v`。测试使用临时状态库、Unix socket 和独立命名的用户服务，并通过 IPC 实际启动本仓库编译的程序。
