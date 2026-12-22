# 本地后台接口 v1

后台管理项目组、源码项目和启动入口。Linux 桌面端连接 `$XDG_RUNTIME_DIR/quaker/control.sock`，macOS 使用当前用户临时目录下的 `quaker/control.sock`，Windows 使用 `%LOCALAPPDATA%\quaker\control.sock`（需要支持 AF_UNIX 的 Windows），连接缺失时由同一 `quaker` 可执行文件以 `--daemon` 模式启动后台。并发打开窗口时按用户运行目录串行激活；重连会复用或重新启动后台。开发者仍可单独运行 `quakerd`。客户端在后台线程进行 I/O，每次打开一个 Unix stream，写入一行 UTF-8 JSON 并读取一行响应。

请求外层为 `{"version":1,"method":"list","params":{}}`。成功为 `{"ok":true,"data":...}`，失败为 `{"ok":false,"error":{"code":"...","message":"..."}}`。桌面和查询 CLI 共享这份本机接口。启动、停止返回时动作已完成；耗时构建期间其他连接仍能查询状态。

| method | params 字段 | 成功时的 data |
| --- | --- | --- |
| list | 无 | Config 数组 |
| env_preflight | 无 | 自动预检开启时返回含环境快照的 snapshot 字段。关闭时该字段为 null，后台跳过探测。 |
| env_check | refresh: bool（可省略） | 手动请求环境快照，传 true 重新探测。 |
| runtime_dashboard | 无 | {instances, interfaces, disks, sampled_at}，包含托管实例、本机网络接口和磁盘的采样数据 |
| import | path: string，用户选定的受信任目录（绝对路径） | 本次发现或复用的 Config 数组，每个主类、bin 或启动脚本一份；项目可独立存在 |
| configure | config_id: string，args: string[] 或 null | 修改后的 Config，参数逐项传递到下一次启动 |
| start | config_id: string，stack_id: string（可选） | Run；传入 stack_id 时叠加该编排组已启用的环境变量 |
| stop | config_id: string，run_id: string（用户当时看到的活跃实例） | Run |
| reload_status | config_id: string（可省略） | 传 config_id 时返回单个 ReloadStateView；省略时返回 config_id 到 ReloadStateView 的映射（含源码监听状态、编译阶段、热重载次数、框架 HMR 能力与实时 HMR 更新计数） |
| set_watch | config_id: string，enabled: bool | 开启或关闭指定入口的源码监听自动热重载（先后台暂存编译、编译成功再切换进程，编译失败保留原实例不断服），返回更新后的 ReloadStateView |
| hotswap | config_id: string | 对运行中的 Maven / Gradle JVM 实例执行增量编译并通过 `jcmd JVMTI.agent_load` + `Instrumentation.redefineClasses` 热替换已修改类字节码，返回 HotswapReport（`{config_id, run_id, pid, mode, updated_classes, pending_load_classes, removed_classes, message}`）；结构性类变更返回 `HOTSWAP_STRUCTURAL_CHANGE` |
| runs | config_id: string | Run 数组，新到旧 |
| delete_run | config_id: string，run_id: string | {run_id, cleanup_pending}。删除该入口下已结束或失败的记录与日志。cleanup_pending 表示日志暂存目录待后台下次启动时清理 |
| delete_runs | config_id: string，run_ids: string[] | {deleted_count: 整数, cleanup_pending: bool}。deleted_count 是本次实际删除的记录数，cleanup_pending 与单删含义相同 |
| log_retention_status | 无 | {total_bytes, cleanable_bytes, finished_runs, active_runs, expired_runs, expired_bytes, policy}，查询历史运行日志占用与当前保留策略 |
| set_log_retention | auto_cleanup: bool，max_age_days: u32，max_total_mb: u64 | 更新自动清理策略并返回最新日志磁盘占用统计 |
| cleanup_logs | force_all: bool（可省略，默认 false） | {deleted_runs, freed_bytes, cleanup_pending, stats}；force_all=true 清理全部已结束历史日志 |
| logs | run_id: string，stream: stdout 或 stderr 或 build | {"text":string,"truncated":bool}，最近 64 KiB |

批量删除使用同一个入口下由 `runs` 返回的 `Run.id`。数组至少包含一个 ID，空白 ID 和无效路径分量返回 `INVALID`。重复 ID 只计一次，已不存在的 ID 计零。只有 `exited`、`failed` 可删。入口正在执行互斥操作或选中了活动记录时返回 `BUSY`，入口不存在或选中其他入口的记录时返回 `NOT_FOUND`。整批在一个事务中提交，成功后客户端用原 `config_id` 再次调用 `runs` 刷新列表。

`env_cancel_install` 接收 `job_id`。取消成功受理后，通过 `env_install_status` 查询最终状态。安装器切换已验证的工具链目录或开始执行 rustup-init 后，取消请求返回 `BUSY`，客户端可继续查询该任务。

## 后台重启

`prepare_daemon_restart` 接收空参数。后台在关闭监听并释放状态库锁后返回 `{"pid": 原进程号}`。客户端通过原有的按需启动流程重新连接，再调用 `daemon_info`（空参数）获取新后台的 `pid`。有请求正在执行、工具链正在安装，或 Windows 后台仍管理着活动作业时，重启请求返回 `BUSY`，可在操作结束后重试。

## 项目组和源码目录

| method | params 字段 | 成功时的 data |
| --- | --- | --- |
| projects | 无 | 全部 Project 数组，包括尚未分组的项目 |
| delete_project | project_id: string | {project_id, deleted_configs, deleted_runs, cleanup_pending}。删除已登记项目、所属分组关联、启动配置与运行历史日志（保留磁盘源码文件）；项目下仍有活动实例或正在执行操作时返回 BUSY |
| groups | 无 | Group 数组，各组含成员 |
| group | group_id: string | Group |
| scan_group | path: string，受信任目录 | Group；部分目录或清单读取失败时另含 warnings 数组，每项含 path、message |
| create_group | name: string，project_ids: string[]（可省略） | 创建的 Group，可为空组 |
| add_to_group / remove_from_group | group_id: string，project_ids: string[] | 更新后的 Group。批量操作在单一事务中完成，重复成员 ID 会去重 |
| resolve_path | path: string，已存在的绝对路径 | 含 projects 与 groups 两个数组，各组包含完整成员 |
| type_settings / type_configure | kind: maven、gradle、cargo 或 node；写入时另传 args: string[] 或 null | {kind, args, configured}，args 始终为数组，configured 表示是否有保存的类型覆盖 |
| project_settings / project_configure | project_id: string；写入时另传 args: string[] 或 null | {project_id, args} |
| stacks / stack | stack 传 stack_id: string | Stack 数组或单个 Stack（含关联入口 items、依赖连线 edges、失败策略 failure_policy、组级 env 与 env_fingerprint） |
| create_stack | name: string；description: string、items（StackItemInput[]）、env（{key, value, enabled}[]）、failure_policy: string、edges（{from_config_id, to_config_id}[]）均可省略 | 创建后的 Stack。failure_policy 取 abort、continue 或 rollback，缺省 abort |
| update_stack | stack_id: string；name、description、items、env、failure_policy、edges 均可省略，省略的字段保持不变；只传 items 时会清理引用已移除成员的连线 | 更新后的 Stack |
| clone_stack | stack_id: string，name: string（可省略，省略时使用「原名 (副本)」） | 复制出的新 Stack，含探针、节点环境变量、坐标、连线与失败策略 |
| export_stack | stack_id: string | 蓝图 JSON：`{schema: "quaker.orchestration/v2-blueprint", id, name, description, failure_policy, env, nodes: [{config_id, project_name, target_name, kind, enabled, position: {x, y}, probe, env}], edges}` |
| import_stack | blueprint: JSON 对象，name: string（可省略） | `{stack, matched_nodes, unmatched_nodes, imported_edges, skipped_edges}`；按 `(project_name, target_name, kind)` 自动映射本地已登记入口并重建 DAG 连线 |
| stack_orchestration_status | stack_id: string | OrchestrationSnapshot：`{stack_id, phase, message, total, completed, failed, nodes: [{config_id, status, detail, run_id?}]}`；该编排组没有执行记录时返回 phase 为 idle 的空快照 |
| cancel_stack_orchestration | stack_id: string | 请求取消正在执行的编排并返回最新 OrchestrationSnapshot，phase 置为 cancelled |
| delete_stack | stack_id: string | {stack_id}；仅删除逻辑编排组，不删除关联项目与源码；已有运行记录保留但不再关联编排组 |
| start_stack / restart_stack / stop_stack | stack_id: string | {stack_id, results: [{config_id, action, run?, error?}]}；启动按 DAG 分层并发并等待就绪探针，停止按依赖逆序 |

**StackItemInput** 包含 config_id、enabled（缺省 true）、probe、env、pos_x、pos_y。**probe** 为 `{kind, target, timeout_secs, delay_secs}`，kind 取 `started`（缺省）、`tcp`、`http`、`log`、`auto_port`，timeout_secs 缺省 30 并限制在 3–600，delay_secs 不超过 120。`tcp` 与 `http` 的 target 可写成 `:端口` 或纯端口，等价于 `127.0.0.1:端口`；`log` 的 target 作为正则匹配该运行最近 128 KiB 的标准输出与标准错误，正则无效时按子串匹配；`auto_port` 在运行看板中观察到该 run 持有监听端口即视为就绪。节点 env 与组级 env 结构相同。

**依赖连线。** edges 中引用了非本编排组成员的连线会被忽略，自身依赖返回 INVALID「节点不能依赖自身」，重复连线去重，使用 Kahn 算法检测到环路时返回 INVALID「编排依赖存在循环，请断开环路后再保存」。环境变量的值支持 `${VAR}` 引用同组其他变量，最多解析 4 轮。

**编排执行。** start_stack 与 restart_stack 按拓扑分层调度：前置节点就绪后才启动下游，同层并发。节点启动成功后进入探活，探针超时、进程提前退出或用户取消都会把该节点标记为 failed，并将其尚未启动的下游标记为 blocked。失败策略为 abort 时不再调度新节点，continue 时继续其余节点，rollback 时取消调度并按启动逆序停止本次新启动的节点。results 中的 action 取 started、already_running、failed、skipped、stopped、not_running；stop_stack 按依赖逆序停止，叶子节点先停。快照的 phase 取 idle、running、stopping、cancelled、rolled_back、failed、done，节点 status 取 waiting、skipped、starting、probing、ready、failed、blocked、rollback、stopped。

**兼容性。** create_stack、update_stack 与 StackItemInput 均带 `deny_unknown_fields`，0.1.5 桌面端保存编排组时会发送 probe、env、pos_x、pos_y、failure_policy 与 edges，0.1.4 后台会直接拒绝，因此桌面端与后台必须同版本升级。0.1.5 后台对旧桌面端兼容：Stack 与 StackItem 的新字段均有默认值。

早期 v1 后台的类型参数响应只有 kind 和 args。桌面端兼容这个格式。旧后台的空数组无法区分默认空值与显式空列表，恢复类型默认值需要支持 configured 字段的后台。

**Project** 包含字符串 id、path（源码包的规范化绝对目录）、name、kind，以及 targets 数组。每个入口返回 config_id 和 name。Maven 项目的 path 为模块目录，Config.root 为聚合根，bin 为 JVM 主类。Cargo workspace 成员的 path 指向包目录，Config.root 则指向构建使用的 workspace。Node 项目以含启动脚本的包目录为单位，Vue 和 React 均使用 node 类型。相同目录可包含不同类型的项目。

**Group** 包含 id、name、root 和 projects。手动组的 root 为 null，扫描组的 root 为所选目录的规范化绝对路径。重复扫描按 root 复用同一组，合入新发现的成员，保留原有成员和手动添加的跨目录成员。移除成员只解除该组的关系。批量请求中遇到未知项目 ID 时，整批回滚。

**目录导入。** 单目录 import 检查该目录的清单，Cargo workspace 可返回多个可运行包。scan_group 还遍历子目录，跳过隐藏目录、目录符号链接、target、node_modules、dist、build、out、vendor 和 coverage。Cargo 入口取自 metadata 的 bin；Maven 读取聚合 POM 的 modules、模块 POM 的 mainClass / start-class，以及 Java 或 Kotlin 源码中的 Spring Boot 入口。Node 入口取自 package.json 中 dev、start、serve、preview 及这些前缀的冒号变体，也识别以 :dev 或 :preview 结尾的脚本。直接导入前端工作区根目录时按 package.json 的 workspaces 或 pnpm-workspace.yaml 的 packages 模式选取成员。库和仅含构建脚本的包不会单独登记。扫描没有发现可运行入口时返回 INVALID，保留原有数据。

**按路径查找。** 从规范化的文件或目录向上取最近登记的项目，返回该项目及它所属每个组的成员。路径最近匹配到扫描组目录时，可直接返回该组，此时 projects 为空。独立项目的 groups 为空。存在但无匹配的路径返回 NOT_FOUND。

**参数优先级。** 从高到低为启动入口、项目、类型和内置默认。同一分类的 args 按整组替换。显式传 [] 表示空列表。入口和项目传 null 恢复继承，类型传 null 移除类型覆盖。参数相关的读写方法支持可选字段 argument_kind，默认 app；对 Maven 与 Gradle 传 jvm 可读写额外 JVM 参数；对所有类型传 env 可读写环境变量（KEY=VALUE 列表），按 Key 逐层合并覆盖，通过编排组启动时节点与编排组环境变量优先级最高。list 和 configure 返回的 args、jvm_args、env 分别是应用参数、额外 JVM 参数和生效环境变量。args_source、jvm_args_source、env_source 分别标识 target、project、type 或 default。数据库升级保留已有入口、运行历史和应用参数。

## 运行与日志

Linux 使用 systemd 用户服务。macOS 使用当前用户的 launchd 作业，后台重启后仍可查询和停止；Windows 使用随后台持有的 Job Object，后台异常退出时系统一并终止其中的进程。Windows 与 macOS 看板按主进程及子进程采样 CPU、内存、I/O 和监听端口；整机物理磁盘和单实例网络字节数返回空值。

Config 包含 id、project_id、kind、args_source、jvm_args_source、name、root、package、bin（均为字符串），args 和 jvm_args（字符串数组）及 current_run（Run 或 null）。Run 包含 id、config_id、status（building / starting / running / stopping / exited / failed / unknown）、detail（字符串），以及在通过编排组启动时出现的 stack_id、stack_name 和 env_fingerprint。current_run 仅在配置被占用时存在，历史可通过 runs 查询。构建失败时在历史中保留 run 及 build 输出。空列表显示真实空态。错误码包括 INVALID、NOT_FOUND、BUSY、STALE_RUN、BUILD_FAILED、HOTSWAP_STRUCTURAL_CHANGE、HOTSWAP_FAILED、TOOLCHAIN_MISSING、SYSTEM、INTERNAL。

运行看板的每条 instance 含 config_id、run_id、name、kind、status、pid 和 processes。后两项分别表示主进程 PID 和采样到的进程数。listeners 返回实例进程持有的 TCP 监听、UDP 绑定端点，字段为 protocol、address、port。listeners_complete 表示本轮扫描是否完整。

sampled_at 是本次快照的 Unix 毫秒时间戳。每条 instance 的 config_id 是服务配置 ID，run_id 区分该服务的每次启动。cpu_percent 是同一后台对同一 run_id 相邻两次采样的累计 CPU 时间差除以单调时钟间隔，单核满载为 100%，多核可超过 100%。首次采样、计数缺失或倒退时返回 null，实测无消耗返回 0。已退出的实例从快照移除，重启的实例从新 run_id 的首样开始。旧后台可能省略 sampled_at 与 cpu_percent。

cpu_usec、io.read、io.write、network.rx、network.tx 为累计计数，CPU 使用微秒，其余使用字节。Linux 的 memory_bytes 取 cgroup v2 的 memory.current，包含该服务的子控制组与缓存；macOS 和 Windows 使用 sysinfo 汇总进程树驻留内存字节数。无法获取的指标为 null。控制组未提供磁盘 I/O 时，process_io 可返回进程级计数，每项含 pid、start_ticks 和 counters（{read, write}）。disks 按本机整盘设备名返回 {read, write}。实例网络数据依赖 systemd 的 IP 记账，interfaces 则按本机接口名返回 {rx, tx}，含回环接口。桌面用相邻样本的计数差计算速率，进程级 I/O 速率要求两次采样的进程身份一致。

删除运行记录前先暂存其日志，再提交记录删除。后台启动时恢复尚未提交删除的运行日志，并清理已删除记录的暂存日志。活动或状态未知的记录返回 BUSY。记录不存在或属于其他启动入口时返回 NOT_FOUND。

单个请求含换行最多 256 KiB。重复导入同一 workspace 的 package/bin 保留其配置 ID 和参数。重复启动已运行的配置返回现有实例，同一工作区在构建或启动过程中再次提交构建返回 BUSY。后台先构建所选 Cargo bin，再由用户服务管理器托管该可执行文件，工作目录为该包的清单目录。Maven 执行 compile 和 dependency:build-classpath，Gradle 通过临时初始化脚本解析运行时 classpath，构建日志包含完整构建输出。JVM 在聚合根运行；额外 JVM 参数在主类前传入，应用参数在主类后传入。Node / Bun 通过对应包管理器执行所选脚本，优先读取包或祖先目录的 packageManager 或锁文件，缺省使用 npm。运行前需已安装对应工具及项目依赖。自然退出且 unit 已回收时显示“退出码未知”。单次日志读取返回最近 64 KiB；后台启动时及每 6 小时自动按 `log-retention.json`（默认开启自动清理、保留 7 天、上限 1024 MiB）回收最旧的已结束运行记录与日志文件，活动实例不受影响。

集成验证先运行 `cargo build --locked`，再运行 `QUAKER_TEST_SYSTEMD=1 python3 tests/backend.py -v`。测试使用临时状态库、Unix socket 和独立命名的用户服务，并通过 IPC 实际启动本仓库编译的程序。
