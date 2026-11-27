# Quaker 详细设计

本文是首版实现提案。贯穿设计的场景是：开发者在同一台机器上启动一个 Kotlin Spring Boot 后端、一个 Rust 工具和一个 Vue 或 React 前端，在桌面端修改配置后，让 AI 查询某次运行的日志或重启指定实例。两个入口共享配置、运行记录和操作结果。

## 范围与参考实现

集中管理的单位是**当前用户登记的本地项目**。首版支持多个仓库、一个仓库中的多个目标，以及一个目标的多份启动配置。每份配置同时至多有一个活跃实例；需要并行运行两套环境时，复制配置并分别设置端口等参数。多机调度、容器部署、项目间依赖编排和外部 IDE 进程接管留待后续需求。

参考来源为同级目录 `../jdock` 的本地工作副本，检查时 HEAD 为 `6df0bb7db2935c7f6a601ba196798f088361c9a8`，其中包含未提交修改。以下是从该工作副本核对的行为；Quaker 的路径、数据结构、程序入口和协议均为本设计提出的契约。

| JDock 源码位置 | 已有行为 | Quaker 的设计取舍 |
| --- | --- | --- |
| `src/maven.rs` 的 `discover`、`compile`、`java_command` | 发现 Maven 服务，优先 mvnw，组合模块输出与依赖 classpath，组织独立 JVM 参数 | 保留构建和 Java 进程分离的方式；按所选模块的依赖闭包构造 classpath，将 Maven profile 与应用 profile 单独配置 |
| `src/config.rs`、`src/process.rs` | 按模块合并配置，记录 PID、进程身份、模块、工作目录和日志 | 引入稳定配置 ID 和每次启动唯一的运行 ID，同一 PID 可对应多次历史运行 |
| `src/lifecycle.rs`、`src/JdockReload.java` | 先编译再停旧进程；按 class 摘要找变化，核对类来源并区分已替换和待加载 | 保留身份、基线与重启顺序；在桌面和 AI 返回同一份结构化结果 |
| `src/main.rs`、`src/logview.rs` | CLI 支持非交互查询及有限日志读取，停止需要终端确认 | 提供独立 stdio 协议，查询按运行 ID 定位，控制权限按配置授予 |

## 进程与模块边界

首版建议采用 Linux 用户级 systemd 托管进程。包管理器往往还会启动 shell、Node 等子进程；同一个服务控制组可以覆盖整棵进程树，也让后台重连后可以核验归属。该选择增加了对用户总线和用户服务管理器的依赖，首次启动应探测并显示具体缺项。普通用户会话结束时的存活时间遵循宿主设置。[systemd 进程停止语义](https://www.freedesktop.org/software/systemd/man/latest/systemd.kill.html)

```mermaid
flowchart LR
    UI["Rust / GPUI 桌面端"] -->|本机 socket| D["quakerd"]
    AI["AI 客户端"] <-->|MCP stdio| M["quaker mcp"]
    M -->|本机 socket| D
    D --> DB["SQLite 配置、运行和操作记录"]
    D --> A["JVM（Maven、Gradle） / Cargo / Node 包脚本"]
    A -->|构建或启动计划| D
    D -->|用户总线| S["systemd 用户服务"]
    S --> B["构建任务"]
    S --> P["应用进程及其子进程"]
    B --> L["操作或实例专属日志文件"]
    P --> L
    D -->|按游标读取| L
```

| 拟建 Rust 模块 | 责任与接口 |
| --- | --- |
| `core` | ID、配置版本、状态、能力判断、请求与错误类型。生命周期用例在这里编排，桌面和 MCP 都通过同一用例提交操作 |
| `adapters` | 按类型实现 `discover(root)`、`validate(config)`、`prepare(config)` 和 `reload_capability(run)`。prepare 可以请求构建，最终产出包含绝对程序路径、argv、cwd、env 的启动计划 |
| `quakerd` | 唯一写入者。解析配置、维护锁、执行计划、订阅用户总线、记录日志位置和审计；对外提供查询、操作提交和事件订阅 |
| `desktop` | GPUI 窗口、配置草稿、状态投影和日志虚拟列表。按钮可用性取自后台能力结果 |
| `mcp` | 协议协商、工具注册、参数校验、输出限流，将工具调用映射为后台请求 |

桌面和后台在独立 crate 中开发，对外打包为一个 `quaker` 可执行文件。桌面连接本地 socket 时按需启动同一程序的无窗口后台模式；后续 MCP 桥接可复用这套激活流程。后台端点位于 `$XDG_RUNTIME_DIR/quaker/`，目录权限 0700，校验 socket 对端 UID。IPC 带协议版本、请求 ID 和客户端来源；版本不兼容时在入口提示升级。每次连接先取状态快照及其事件序号，再订阅增量；积压超过有界缓存或后台重启时重新取快照。关闭窗口或 stdio EOF 仅释放对应订阅。GPUI 的后台任务负责 IPC 和日志分页，UI 线程仅合并可见状态并重绘；实现阶段固定经过验证的 GPUI 版本或提交。[GPUI 项目说明](https://github.com/zed-industries/zed/blob/main/crates/gpui/README.md)

## 项目、配置与运行记录

目录管理以「项目组 → 源码项目 → 启动入口」为主线。项目组可由扫描父目录生成，也可多选已登记项目建立。组成员引用项目 ID；同一项目在不同组内共享参数、运行状态和历史。源码项目按规范化包目录与适配器类型识别，一个包可有多个可启动入口。AI 的目录查询沿源码路径找到项目，随后通过成员关系查找同组其他项目。

当前后端已落实 Maven、Cargo、Node 三类项目、成员关系、多选入组和应用参数继承。有效参数按启动入口、源码项目、项目类型、内置默认值的顺序取首个显式值。下表列出完整设计目标，当前字段及读写接口见[本地后台接口](ipc.md)。

| 对象 | 主键与核心字段 | 约束 |
| --- | --- | --- |
| ProjectGroup / Membership | 组 ID、名称、可选扫描根目录；组 ID 与项目 ID 的组合键 | 组与项目为多对多，按扫描根目录重用自动组 |
| Project | `project_id`，`name`，`root`，`enabled` | 按规范化绝对目录和项目类型去重。目录移动后手动重新关联，保留历史 |
| Target | `target_id`，`project_id`，`kind`，`manifest_path`，`selector` | selector 标识模块及主类、package/bin 或包目录及脚本；显示名可重复。重扫按规范化键合并，消失目标标记缺失 |
| LaunchConfig | `config_id`，`target_id`，`name`，`revision`，`settings`，`enabled` | 参数按适配器校验；更新携带预期 revision，冲突返回最新版本 |
| Run | `run_id`，`config_id`，`config_revision`，脱敏配置快照，unit、invocation ID、PID、boot ID、进程开始时钟、状态、就绪度、时间、退出原因 | 每次创建进程使用新 ID；PID、退出码在系统尚未提供时为空 |
| Operation | `operation_id`，`request_key`，请求摘要，来源，动作，配置及关联的新旧 run，阶段、结果、诊断与时间 | 唯一请求键保证重试幂等；构建尚未生成应用实例时仍可查看操作日志 |

ID 采用 UUID 字符串，时间使用 UTC，展示时转本地时区。SQLite 存放在 `${XDG_STATE_HOME:-~/.local/state}/quaker/state.db`，大段日志、HotSwap 基线分别归入操作或运行专属目录。数据库启用外键、事务与 schema 版本迁移，升级前备份；失败时保留原库并报告错误。停用项目时需要先结束活跃操作和实例；移除登记保留历史快照，源码目录由用户管理。

**导入与发现。** 选定根目录后先静态读取清单，跳过 `.git`、`target`、`node_modules` 和构建输出目录。跨符号链接的目录须核对真实路径，仓库外的模块须单独登记。工具链探测、执行 Maven 插件、Gradle 构建逻辑、Cargo 构建脚本或包脚本仅对用户在桌面端信任的项目开放。无入口时展示原因，允许从该项目的真实模块、bin 或脚本中补选；普通依赖库保留为构建依赖。

**参数解析。** 优先级由低到高为适配器默认值、用户默认值、命名配置、桌面本次启动覆盖。标量覆盖、列表整体替换（空列表可清除）、环境按键覆盖（显式移除用 unset 列表）。公共配置包括 cwd、应用 argv、环境、就绪检查和停止超时。构建参数与运行参数分别建模，启动计划把每个参数作为独立元素传递。环境引用在操作开始时从已配置的用户服务环境解析；界面预览标出来源，缺失必需变量时在构建前报错。密钥保存引用，审计、快照和 AI 参数预览只保留脱敏值。

下例仅说明 **Rust 配置编辑器的输入结构**，其中路径和目标选择由导入步骤提供。这是设计示例，运行记录只能由执行结果生成。

```json
{
  "name": "本地调试",
  "cwd": ".",
  "args": ["--log-format", "pretty"],
  "env": { "RUST_BACKTRACE": "1" },
  "env_refs": {},
  "unset_env": [],
  "cargo": { "profile": "dev", "features": [], "watch_restart": false },
  "readiness": { "kind": "none" },
  "stop_timeout_ms": 10000
}
```

cwd 相对于项目根目录解析，默认取目标目录。配置保存后下次启动生效；普通重启沿用本次实例的配置快照和覆盖项，重新解析环境引用。桌面另设“按新配置重启”，预览版本差异并提交预期 revision。配置页支持新增、复制、更名、重置单项、停用和重新关联目标；删除仍有关联历史的配置时归档，历史运行可独立查看。

## 启动适配器

一个启动目标由构建系统及其入口定位。JVM 目标的 kind 为 maven 或 gradle，Rust 为 cargo，前端包脚本为 node-script。Spring Boot、Vue 和 React 作为框架信息用于展示配置项和判断更新能力。一个 Gradle 子项目被识别为 Kotlin 和 Spring Boot 时，列表只出现一次；同一仓库中的 JVM 服务与前端包则可分别启动。

### JVM 应用（Java / Kotlin）

#### Maven 构建

1. 从聚合 POM 的 modules 确定 reactor 与成员。优先读取插件声明的 mainClass，再提示候选入口。Kotlin 顶层 main、带 `@file:JvmName` 的文件及多入口项目均允许选择编译后的 JVM 类名；最终以构建产物校验。有效模型无法解析时提示修复模型或补充配置。
2. 选择 reactor 的 mvnw 或配置的 Maven，按需用 `-pl <module> -am` 构建依赖模块，执行 `compile` 并解析运行时 classpath。优先使用本 reactor 中实际依赖模块的输出目录，外部依赖取 Maven 解析结果；保留解析顺序并核对输出存在。Kotlin 编译遵循项目的 Maven 生命周期绑定。构建 profiles 通过 Maven 的 `-P` 传入；Spring 运行 profile 为可选应用设置。
#### Gradle 构建

识别 `settings.gradle[.kts]` 与 `build.gradle[.kts]`，同时覆盖 Groovy DSL 和 Kotlin DSL。对可信项目优先通过 Gradle Wrapper 求取实际子项目路径、插件与任务模型，允许选择单项目根或多项目中的具体入口。DSL 类型只表示构建脚本语言；Java 与 Kotlin 产物均可作为入口。若同目录同时存在 Maven 和 Gradle 清单，由用户选定构建方式并保存在目标上。

对于标准 JVM application，读取 `application.mainClass` 或用户指定的主类，通过完整任务路径构建所选项目的 `classes`（例如 `:api:classes`）。由构建模型导出该项目实际的 main runtime classpath、Java/Kotlin 输出目录、资源与 Java toolchain，并保留有效 JVM 参数。按公共 JVM 流程启动应用，Gradle daemon 只负责构建。无法解析的自定义启动任务应标出缺少的启动信息。[Gradle Application 插件](https://docs.gradle.org/current/userguide/application_plugin.html)

#### Spring Boot 启动配置

在 Maven 模块或 Gradle 子项目上识别 Boot 插件及可运行主类，读取有效插件配置或让用户从已编译入口中选择。Gradle 可从 `bootRun` 的有效配置取得主类和开发期 classpath，Maven 读取 Spring Boot 插件的 mainClass 及开发运行配置。两条路径均生成直接启动应用 JVM 的计划，预览工作目录、JVM 参数、应用参数及环境；遇到依赖自定义任务副作用且无法还原的启动方式时，提示具体差异。Spring 运行 profile 通过应用参数传递，与 Maven 构建 profile 和 Gradle 项目属性分别保存。[Spring Boot Gradle 插件](https://docs.spring.io/spring-boot/gradle-plugin/running.html)

Spring Boot 与普通 JVM 应用共用下述 HotSwap 流程。若项目启用 DevTools 自动重启，重新编译引起的 classpath 变化可触发应用上下文重启；此模式显示“DevTools 自动重启”，关闭手动 HotSwap 入口，避免两种机制同时处理同一批产物。只有观察到框架事件才报告上下文重启，显式的进程重启仍会创建新的 run ID。[Spring Boot DevTools](https://docs.spring.io/spring-boot/reference/using/devtools.html)

#### JVM 进程与显式热更新

1. 用所选 JDK 执行 `java <jvm_args> -cp <classpath> <main_class> <app_args>`。启动快照记录实际类输出目录、主类、JDK 和参数来源。为本次运行生成 class 路径及 SHA-256 基线，先完成基线采集再允许并发构建。
2. 显式热更新沿用运行快照编译，与基线比对。使用 JDK Attach 和 Instrumentation，对目标 JVM 再次校验身份，按类名及代码来源匹配类；已加载且可重定义的类一次性提交，尚未加载的类列为待加载。分别返回 `updated`、`pending_load`、`removed` 数量及受限大小的诊断。无变化直接结束。成功结果与新基线落盘后才标记操作成功。
3. 结构变化、类删除、依赖或启动配置变化提示重启。Kotlin 的 lambda、协程状态机可能使一行源码改动产生多个结构变化。Attach 被禁用、来源不明、基线损坏时返回具体失败；替换已执行而基线提交失败时记录“应用结果需核对”，禁用后续热替换直到重启重建基线。HotSwap 不会重建 Spring Bean 或重新执行静态初始化。Maven 和 Gradle 构建均可能写入共享的类输出目录，失败时旧 JVM 虽仍运行，后续加载的类或资源可能已变化。[JDK Instrumentation](https://docs.oracle.com/en/java/javase/21/docs/api/java.instrument/java/lang/instrument/Instrumentation.html)

### Rust（Cargo）

以 `cargo metadata --format-version 1 --no-deps` 解析 workspace、package 和可执行 bin。多 bin 时保存明确的 package/bin 选择；仅有 lib 时显示“无可运行目标”。配置包括工具链、features、是否使用默认 features、profile、程序 argv 和环境。执行 `cargo build -p <package> --bin <bin> --message-format=json` 并附加配置选项；根据目标和 package ID 匹配 `compiler-artifact.executable`，构建成功后直接启动该文件。诊断和普通文本都进入构建日志。[Cargo 外部工具接口](https://doc.rust-lang.org/cargo/reference/external-tools.html)

Rust 的更新操作为“构建并重启”。可选文件监听覆盖目标及本地依赖源码、清单和锁文件，忽略实际 target 目录；300 ms 去抖，运行中再次变更只登记一轮待处理构建。构建失败保留原运行；用户停止配置时取消待执行的自动重启。成功切换后记录新 run ID。界面可据此说明保存代码会中断内存状态。

### Vue、React 与其他前端开发脚本

从根 package.json、包管理器的 workspace 成员声明和成员清单获取包目录及 scripts。逐包核对 Vue 或 React 依赖、工具链配置和实际开发脚本。允许从已声明的 scripts 中选择其他前端入口，按“包目录 + 脚本名”区分同一工作区里的应用。包管理器以显式配置优先，其次为 packageManager 声明和唯一锁文件；冲突时展示证据供选择。首版适配 npm、pnpm、Yarn，分别实现脚本参数转发，例如 npm 使用 `npm run <script> -- <args>`。依赖缺失时保留实际错误并提示在对应包安装。

模块更新由项目已有的开发服务器及浏览器连接完成。根据项目实际启用的插件，Vue/Vite 可显示“Vue HMR”，React/Vite 可显示“React Fast Refresh”，手动 reload 返回 `UNSUPPORTED_ACTION` 和可选的 restart；没有浏览器回执时只展示可观察到的服务器事件。自定义脚本能力未知时显示“热更新能力未知”。Node 环境、脚本、端口等启动参数变更通过显式重启应用。用同一个服务控制组管理包管理器及其后代，确保停止后释放开发端口。[Vite HMR](https://vite.dev/guide/features.html#hot-module-replacement)

## 生命周期与故障恢复

**运行状态**取 `starting / running / stopping / exited / failed / unknown`。配置从未启动时显示“未启动”。**操作阶段**取 `queued / preparing / building / stopping / spawning / reloading / done / failed / interrupted`，仅经过本动作需要的阶段。**就绪度**取 `unchecked / probing / ready / timed_out`。只有配置了明确的 TCP 地址或 HTTP GET 地址及预期状态码时才探测，设置超时与截止时间；进程存活且未配置探针时显示“运行中 · 未检查就绪”。探测超时保留进程和诊断。

| 动作 | 顺序 | 失败、重试与并发 |
| --- | --- | --- |
| 启动 | 锁定配置 → 校验目标及配置版本 → 构建 → 持久化启动意图和 run ID → 创建唯一命名的 transient service → 核对运行身份 | 活跃配置返回已有 run 或进行中的操作。构建失败只生成操作记录；spawn 失败保留失败运行及诊断 |
| 停止 | 调用者提交预期 run ID → 核验当前运行身份 → 对该 unit 发起正常停止 → 等待控制组清空 | 默认等待 10 秒，设置 `KillMode=control-group`、`SendSIGKILL=no`。超时报告仍存活的成员并保持占位，阻止重复启动 |
| 重启 | 校验旧 run → 准备完整新启动计划，适配器需要时先构建 → 再核验旧 run → 正常停止 → 创建新 run | 编译失败保留旧进程；旧控制组未清空时终止切换；新进程启动失败时分别展示旧运行退出和新运行失败 |
| JVM 热更新 | 校验运行身份与基线 → 构建 → 校验身份 → 执行类替换、提交基线 | PID 和 run ID 保持，操作单独记账；失败结果不触发自动重启 |

每个配置的变更串行执行。按 Maven reactor、Gradle 构建根及共享输出目录、Cargo 实际构建输出目录设置跨配置构建锁，覆盖读取构建结果、采集基线及发起启动的窗口；不同输出目录可并行。共享 JVM 类输出目录的多个活跃配置需要提示磁盘影响。手工请求冲突返回 `BUSY` 与在途操作 ID。相同 `request_key` 且请求摘要一致返回原操作；同键异参报冲突。请求键的唯一记录、操作意图和配置占位在一个事务内写入，之后才发起系统调用。

**恢复依据。** 构建 unit 以 operation ID、应用 unit 以 run ID 命名，使用 user bus 启动 transient service，以独立 argv 执行命令。禁止自动重启 unit；由后台记录每次重启。守护进程恢复时读取未终结意图，再向用户服务管理器核对 unit、invocation ID、控制组成员和 boot ID；JVM Attach 还需核对当前用户、主进程 PID 和 `/proc` 开始时钟。核验通过后继续观察活跃实例。已消失的 unit 无可靠退出信息时保留“已结束，退出码未知”。跨重启或身份不符时拒绝向 PID 发信号。

崩溃在“意图已提交、系统结果未记录”之间时，优先查询唯一命名 unit：存在且身份一致则补记，证据不足则标记操作 interrupted，不重放可能已执行的启动、停止或类替换。旧实例已停、新实例未建的中断重启保留两个阶段的证据，允许用户重新提交启动。用户总线暂时不可达时状态置 unknown，并继续占用该配置，恢复连接核实后解除。这样，关闭 GUI、后台进程崩溃和整机重启有不同且可观察的结果。

## 日志与桌面交互

构建 stdout/stderr 写入 `operations/<operation_id>/`，运行 stdout/stderr 写入 `runs/<run_id>/`。systemd 以追加方式打开各自文件，后台重连后可从字节偏移继续读取。两个流各自保持写入顺序；组合视图标明来源，只承诺各流内部顺序。默认按流取尾部 200 行，限制单次返回 1000 行、256 KiB，并标出截断。游标绑定记录 ID、流、文件标识及偏移，分页携带同一过滤条件；文件清理后返回 `LOG_EXPIRED`。当前正在写入的文件持续监测磁盘用量并提示，首版仅对已关闭的日志按保留天数和总容量清理；默认 7 天、1 GiB，保留退出元数据。写入失败或磁盘耗尽显示日志缺口。[systemd 输出重定向](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html)

桌面左侧按项目组列出项目及启动配置，支持名称和状态筛选；启动时右侧仅在中央显示“打开项目”，通过系统目录选择器导入目录；打开项目后展示所选配置的模块、工作目录、动作、运行身份与就绪状态。下方面板分为“构建输出”“运行日志”“历史运行”，支持按流、文本和可解析级别过滤，暂停滚动后可返回末尾。未知级别保留原文。首次打开显示“添加项目”；无运行记录、构建失败、工具链缺失、日志已过期分别显示对应原因。

配置编辑器按适配器展示字段，保存前验证；提供脱敏后的 argv 分项预览。停止、重启操作显示将影响的项目、配置和当前运行。构建耗时时按钮显示阶段，允许用户切换到其他项目。日志按可视区渲染，慢订阅者丢弃积压通知后从文件游标补读；丢失通知不会阻塞子进程输出。

## AI 控制协议

已提供 `quaker mcp --stdio` 的只读项目目录查询入口。目录查询可见本机用户已登记的项目和组，只返回名称、类型、目录及入口标识。下表的运行控制、配置权限及日志工具属于后续阶段。首版选定 MCP **2025-11-25** 为兼容基线，实现该版本的初始化协商、`notifications/initialized`、`tools/list` 和 `tools/call`，声明 tools capability；其他版本按协商结果处理。每行一个 UTF-8 JSON-RPC 消息，stdout 专供协议，桥接诊断写 stderr。构建输出和应用日志只能作为有界工具结果返回。[MCP stdio](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports) · [MCP 工具](https://modelcontextprotocol.io/specification/2025-11-25/server/tools)

| 拟定工具 | 输入 | 结果 |
| --- | --- | --- |
| `quaker_list_configs` | 可选 project_id、cursor | 获授权的项目、目标、config_id、revision、显示名、在途操作及实际可用动作 |
| `quaker_get_status` | config_id | 当前 run_id、状态、就绪度、能力和不可用原因、最近操作 ID |
| `quaker_list_runs` | config_id，可选 cursor | 分页历史 run_id、时间、退出原因和日志可用性 |
| `quaker_start` | config_id、revision、request_key | operation_id；已运行时返回对应 run_id |
| `quaker_stop`、`quaker_restart`、`quaker_reload` | config_id、expected_run_id、request_key | operation_id。restart 使用运行快照；reload 只映射到可执行的显式热更新 |
| `quaker_get_operation` | operation_id | 阶段、终态、诊断码、旧/新 run_id 或热替换统计；可轮询至结束 |
| `quaker_read_logs` | run_id 或 operation_id（二选一）、stream，可选 cursor、limit、文本或最低级别 | 脱敏行、next_cursor、has_more、truncated；未产生日志时返回空列表 |

所有 ID 和 request_key 为非空字符串，revision、limit 为正整数；stream 取 stdout 或 stderr。工具声明 JSON Schema 必填项、枚举和互斥项，默认拒绝未知字段。分页 cursor 不可透传为文件路径。工具结果使用 structuredContent，另附简短 text 供客户端显示。

**一次重启的调用顺序。** AI 用 list_configs 找到用户指定配置，名称重复时按项目路径消歧；用 get_status 取得当下 run_id，带此 ID 和本次请求键调用 restart。收到 operation_id 仅代表受理。随后轮询 get_operation：构建失败时按 operation_id 读构建日志；成功时按 new_run_id 查询运行日志，再读取就绪结果。断线重连后沿用同一请求键取回原操作。若另一入口已切换实例，返回 `STALE_RUN`，避免迟到请求作用于后来启动的进程。

协议错误按 JSON-RPC/MCP 处理；已识别工具的执行失败用 `isError: true` 返回 `code / message / retryable` 与可用的关联 ID。异步操作受理后的失败记在 operation 结果。领域错误涵盖 `PERMISSION_DENIED`、`STALE_CONFIG`、`STALE_RUN`、`BUSY`、`TOOLCHAIN_MISSING`、`BUILD_FAILED`、`STOP_TIMEOUT`、`UNSUPPORTED_ACTION`、`LOG_EXPIRED`。AI 重试只使用相同意图与请求键，按错误提示重新查询状态。

**授权与审计。** 用户在桌面选择 AI 可见配置和每份配置的读日志、启动、停止、重启、热更新权限；未授予的配置不出现在列表。后台对每次调用及关联日志重新核验作用域，包括历史运行。桥接只接受既有配置 ID，不接受任意程序、argv、环境覆盖、文件读取路径或新项目注册。后台记录调用渠道、时间、目标 ID、请求键和结果。此权限用于限制暴露给模型的工具，同一 OS 账户本身仍是本机信任边界。原始日志可能含应用自行打印的敏感数据，文件限当前用户访问；返回 AI 前屏蔽已知敏感值并限制长度，正则与已知值脱敏无法识别所有秘密。

## 交付顺序与验收

下表是实现阶段的验收条件。集成验收使用经授权的实际项目与工具链，边界故障使用独立测试目录；每次记录配置、操作、运行 ID、退出信息和可复查的日志。当前文档没有运行结果。

| 阶段 | 可交付路径 | 通过条件 |
| --- | --- | --- |
| 1 · 单目标闭环 | 桌面导入一个 Cargo bin，编辑、启动、看日志、停止；打通 SQLite、IPC 和用户服务 | 有空态；含空格的路径与参数逐项传递；关闭并重开窗口仍看到同一 run；停止后该服务控制组为空 |
| 2 · 多项目与适配器 | Maven 与 Gradle 的 Java/Kotlin 应用（含 Spring Boot）及 Vue/React workspace | 分别以 Maven、Gradle 启动 Java 和 Kotlin 入口，并在两种构建工具下验证 Boot profile 生效；同一 Boot 入口只登记一次；JVM/Cargo 构建失败保留旧进程，Vue 和 React 包可分别启动、停止并释放端口 |
| 3 · 更新语义 | JVM HotSwap、Boot DevTools、Rust 文件监听、Vue HMR 和 React Fast Refresh | Java 和 Kotlin 分别验证方法体变更后 PID 不变且实际行为改变；结构变化显式失败，待加载类单列；Rust 连续保存不重复启动，成功后 run ID 更新；DevTools 上下文重启与进程重启分别记账；用真实浏览器分别观察 Vue 单文件组件和 React 组件修改生效 |
| 4 · AI 与恢复 | stdio、授权、幂等、脱敏、后台故障恢复 | 标准 MCP 客户端在无窗口时完成查询和重启；并发桌面/AI 操作最多生成一个新实例；过期 run、无权限与同键异参均拒绝；stdout 逐行可解析 |
| 5 · 故障与容量 | 停止超时、断线、日志截断及归档清理 | 模拟拒绝退出的子进程时不创建第二实例；在构建、停止、spawn 前后终止后台可恢复或报告中断；大量 stdout/stderr 不阻塞 UI，超限返回截断标记，过期返回明确错误 |

第一阶段原型优先验证三个会影响后续设计的条件：目标 Linux 桌面能运行所选 GPUI 版本；systemd 用户服务可在后台离线期间保留运行与日志；真实 Maven 和 Gradle 多模块项目均能定位 Kotlin/Java 输出目录和运行时依赖。将这些结果和实际支持版本写入后续 README 的安装与故障排查章节。
