//! Headless commands and skill installation management for Quaker.

use crate::ArgumentKind;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs,
    io::{self, BufRead, BufReader, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

pub mod update_cmd;

#[cfg(any(not(feature = "gui"), target_os = "linux"))]
use clap::CommandFactory;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "quaker",
    disable_version_flag = true,
    about = "Quaker local polyglot service launcher and orchestration workbench",
    after_help = HELP
)]
struct TopCli {
    /// Print version (`Quaker <version>`)
    #[arg(short = 'V', long = "version")]
    version: bool,

    /// Internal capability probe returning exit code 0 when compiled with the native GPUI desktop feature
    #[arg(long, hide = true)]
    has_gui: bool,

    /// Internal restart handoff flag waiting for the previous desktop process to exit
    #[cfg(unix)]
    #[arg(long, hide = true)]
    after_update: bool,

    /// Internal restart handoff flag waiting for the previous Windows process PID to exit
    #[cfg(windows)]
    #[arg(long, hide = true)]
    after_update_pid: Option<u32>,

    /// Install the Linux XDG application menu entry, icon theme files, and desktop shortcut
    #[cfg(target_os = "linux")]
    #[arg(long)]
    install_desktop: bool,

    /// Run the Quaker per-user IPC daemon in the foreground
    #[arg(long)]
    daemon: bool,

    #[command(subcommand)]
    command: Option<TopCommands>,
}

#[derive(Subcommand)]
enum TopCommands {
    /// Launch the native GPUI desktop workbench
    Gui,
    /// Run the Quaker per-user IPC daemon in the foreground (alias for `--daemon`)
    Serve,
    /// Start Quaker in local Stdio MCP mode (shortcut for `quaker mcp --stdio`)
    Stdio,
    /// Start Quaker MCP server (`quaker mcp --stdio`)
    Mcp {
        /// Serve MCP protocol over standard input/output
        #[arg(long)]
        stdio: bool,
    },
    /// Check GitHub Releases and upgrade Quaker online (SHA-256 verified)
    Update {
        /// Only check whether a newer stable release is available without installing
        #[arg(long)]
        check: bool,
        /// Skip interactive confirmation prompt when installing an available update
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },
}

#[cfg(all(target_os = "linux", feature = "gui"))]
fn has_linux_graphical_display() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
}

pub fn run() -> Result<()> {
    let raw_args: Vec<OsString> = std::env::args_os().skip(1).collect();

    // Preserve 100% backward-compatible JSON IPC subcommands & exact error codes (`INVALID: ...`).
    if let Some(res) = dispatch(&raw_args) {
        return res;
    }

    let cli = TopCli::parse();

    if cli.has_gui {
        std::process::exit(if cfg!(feature = "gui") { 0 } else { 1 });
    }

    if cli.version {
        println!("Quaker {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    if cli.install_desktop {
        return crate::platform::desktop_entry::install();
    }

    #[cfg(unix)]
    if cli.after_update {
        crate::update::wait_for_old_desktop()?;
    }

    #[cfg(windows)]
    if let Some(pid) = cli.after_update_pid {
        crate::update::wait_for_old_process_pid(pid);
    }

    if cli.daemon {
        return crate::run();
    }

    match cli.command {
        Some(TopCommands::Serve) => crate::run(),
        Some(TopCommands::Stdio) => crate::mcp::run(),
        Some(TopCommands::Mcp { stdio: true }) => crate::mcp::run(),
        Some(TopCommands::Mcp { stdio: false }) => {
            anyhow::bail!("请使用 `quaker mcp --stdio` 或 `quaker stdio` 启动 MCP 服务")
        }
        Some(TopCommands::Update { check, yes }) => update_cmd::run_cli_update(check, yes),
        Some(TopCommands::Gui) => launch_gui(true),
        None => launch_gui(false),
    }
}

fn launch_gui(explicit_gui: bool) -> Result<()> {
    #[cfg(feature = "gui")]
    {
        #[cfg(target_os = "linux")]
        if !has_linux_graphical_display() {
            if !explicit_gui {
                let _ = TopCli::command().print_help();
                println!("\n提示：未检测到图形显示环境 ($WAYLAND_DISPLAY / $DISPLAY)，已跳过打开桌面窗口；在 SSH 或无头环境下请运行 `quaker serve` 或子命令。");
                return Ok(());
            }
            anyhow::bail!("未检测到图形显示环境 ($WAYLAND_DISPLAY / $DISPLAY)；请使用 `quaker serve` 运行无头后台服务。");
        }
        #[cfg(not(target_os = "linux"))]
        let _ = explicit_gui;
        crate::gui::run_gui()
    }
    #[cfg(not(feature = "gui"))]
    {
        if !explicit_gui {
            let _ = TopCli::command().print_help();
            println!("\n提示：当前为无 GUI 版本（Headless）。运行 `quaker serve` 启动后台服务，或安装桌面完整版以使用图形界面。");
            std::process::exit(2);
        }
        anyhow::bail!(
            "当前运行的是无 GUI 纯服务端版本（Headless），未包含桌面图形界面模块。请从 GitHub Releases 下载桌面安装包：{}",
            crate::update::RELEASES_PAGE
        )
    }
}


pub const SKILL_NAME: &str = "quaker";
pub const SKILL: &str = include_str!("../../skills/quaker/SKILL.md");
pub const HELP: &str = concat!(
    "  resolve-path <absolute-path>  Find the registered project and its groups\n",
    "  group-projects <group-id>     List a group's projects and launch entries\n",
    "  groups                        List all project groups\n",
    "  projects                      List all registered projects\n",
    "  list                          List all launch configs and active runs\n",
    "  dashboard                     Show live runtime instances, ports, and system metrics\n",
    "  status <config-id>            Show one launch config and its live runtime status\n",
    "  start <config-id>             Build (if needed) and start a launch config\n",
    "  stop <config-id> [run-id]     Stop a running instance\n",
    "  restart <config-id> [run-id]  Stop any active instance, rebuild, and start again\n",
    "  watch [config-id] [on|off]    Query or toggle zero-downtime source watch auto-reload\n",
    "  hotswap <config-id>           Compile and hot-swap modified JVM bytecode in-place\n",
    "  runs <config-id>              List run history for a launch config\n",
    "  logs <run-id> [--stream S]    Read logs (stream: stdout | stderr | build)\n",
    "  delete-run <config-id> <run-id>\n",
    "                                Delete an exited or failed run and its logs\n",
    "  log-retention                 Show log retention policy and disk usage stats\n",
    "  set-log-retention [--auto true|false] [--max-age-days N] [--max-total-mb N]\n",
    "                                Update log retention policy (0 disables a limit)\n",
    "  cleanup-logs [--all]          Clean expired logs (or all finished runs with --all)\n",
    "  import <absolute-path>        Import a Maven, Gradle, Cargo, or Node/Bun project directory\n",
    "  delete-project <project-id>   Delete a registered project, its launch configs, and run history\n",
    "  scan-group <absolute-path>    Scan a parent directory and create/update a group\n",
    "  create-group <name> [id...]   Create a project group\n",
    "  add-to-group <group-id> <project-id>...\n",
    "                                Add projects to a group\n",
    "  remove-from-group <group-id> <project-id>...\n",
    "                                Remove projects from a group\n",
    "  stacks                        List all orchestration stacks\n",
    "  stack <stack-id>              Show one orchestration stack\n",
    "  create-stack <name> [--desc D] [--config C]... [--env K=V]...\n",
    "                                Create an orchestration stack\n",
    "  delete-stack <stack-id>       Delete an orchestration stack\n",
    "  export-stack <stack-id>       Export a stack as v2 blueprint JSON\n",
    "  import-stack <file-or-json> [--name N]\n",
    "                                Import a v2 blueprint JSON into a new stack\n",
    "  start-stack <stack-id>        Start all enabled targets in a stack\n",
    "  stop-stack <stack-id>         Stop all running targets in a stack\n",
    "  restart-stack <stack-id>      Restart all enabled targets in a stack\n",
    "  configure <config-id> [--jvm|--env] (--inherit | --empty | -- [arg...])\n",
    "                                Configure or reset target-level arguments or env\n",
    "  project-settings <project-id> [--jvm|--env]\n",
    "                                Read project-level argument or env overrides\n",
    "  project-configure <project-id> [--jvm|--env] (--inherit | --empty | -- [arg...])\n",
    "                                Configure or reset project-level arguments or env\n",
    "  type-settings <kind> [--jvm|--env]\n",
    "                                Read type-level argument or env overrides (maven|gradle|cargo|node)\n",
    "  type-configure <kind> [--jvm|--env] (--inherit | --empty | -- [arg...])\n",
    "                                Configure or reset type-level arguments or env\n",
    "  check                         Check the local backend connection\n",
    "  env <subcommand>              Check, toggle, and install runtime environments\n",
    "  skill [status|install|update] Print SKILL.md, or check/install/update ~/.agents/skills/quaker",
);

#[derive(Debug, Deserialize, Serialize)]
pub struct Check {
    pub registered_projects: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillInstallState {
    NotInstalled,
    Installed,
    UpdateAvailable,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillInstallAction {
    Installed,
    Updated,
    Unchanged,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SkillStatusReport {
    pub name: String,
    pub path: PathBuf,
    pub status: SkillInstallState,
    pub legacy_path: Option<PathBuf>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SkillInstallReport {
    pub name: String,
    pub path: PathBuf,
    pub status: SkillInstallState,
    pub action: SkillInstallAction,
    pub removed_legacy: bool,
}

fn home_dir() -> Result<PathBuf> {
    crate::platform::home_dir()
}

pub fn skill_install_path() -> Result<PathBuf> {
    Ok(skill_install_path_in(&home_dir()?))
}

fn skill_install_path_in(home: &Path) -> PathBuf {
    home.join(".agents/skills")
        .join(SKILL_NAME)
        .join("SKILL.md")
}

fn legacy_skill_path_in(home: &Path) -> PathBuf {
    home.join(".agents/skills/quaker-projects/SKILL.md")
}

pub fn skill_status() -> Result<SkillStatusReport> {
    skill_status_in(&home_dir()?)
}

fn skill_status_in(home: &Path) -> Result<SkillStatusReport> {
    let path = skill_install_path_in(home);
    let legacy = legacy_skill_path_in(home);
    let legacy_path = match fs::symlink_metadata(&legacy) {
        Ok(_) => Some(legacy),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| format!("无法检查 {}", legacy.display())),
    };

    let status = match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => SkillInstallState::NotInstalled,
        Err(error) => return Err(error).with_context(|| format!("无法检查 {}", path.display())),
        Ok(meta) => {
            ensure!(
                !meta.is_dir(),
                "{} 是目录，无法作为 Skill 文件",
                path.display()
            );
            let existing =
                fs::read(&path).with_context(|| format!("无法读取 {}", path.display()))?;
            if existing == SKILL.as_bytes() {
                SkillInstallState::Installed
            } else {
                SkillInstallState::UpdateAvailable
            }
        }
    };

    Ok(SkillStatusReport {
        name: SKILL_NAME.to_owned(),
        path,
        status,
        legacy_path,
    })
}

pub fn install_skill() -> Result<SkillInstallReport> {
    install_skill_in(&home_dir()?)
}

fn install_skill_in(home: &Path) -> Result<SkillInstallReport> {
    let current = skill_status_in(home)?;
    let path = current.path;
    let directory = path.parent().context("无效的 Skill 目录")?;

    let action = match current.status {
        SkillInstallState::Installed => SkillInstallAction::Unchanged,
        SkillInstallState::NotInstalled | SkillInstallState::UpdateAvailable => {
            fs::create_dir_all(directory)
                .with_context(|| format!("无法创建 {}", directory.display()))?;
            let temp_path = directory.join(format!(".SKILL.md.tmp.{}", Uuid::new_v4()));
            let write_result = (|| -> Result<()> {
                fs::write(&temp_path, SKILL.as_bytes())
                    .with_context(|| format!("无法写入 {}", temp_path.display()))?;
                #[cfg(unix)]
                use std::os::unix::fs::PermissionsExt;
                #[cfg(unix)]
                fs::set_permissions(&temp_path, fs::Permissions::from_mode(0o644))?;
                fs::rename(&temp_path, &path)
                    .with_context(|| format!("无法更新 {}", path.display()))?;
                Ok(())
            })();
            if let Err(error) = write_result {
                let _ = fs::remove_file(&temp_path);
                return Err(error);
            }
            if current.status == SkillInstallState::NotInstalled {
                SkillInstallAction::Installed
            } else {
                SkillInstallAction::Updated
            }
        }
    };

    let removed_legacy = match current.legacy_path {
        Some(legacy) => cleanup_legacy_skill(&legacy)?,
        None => false,
    };

    Ok(SkillInstallReport {
        name: SKILL_NAME.to_owned(),
        path,
        status: SkillInstallState::Installed,
        action,
        removed_legacy,
    })
}

fn cleanup_legacy_skill(legacy_file: &Path) -> Result<bool> {
    let Ok(meta) = fs::symlink_metadata(legacy_file) else {
        return Ok(false);
    };
    if !meta.is_file() {
        return Ok(false);
    }
    let Ok(content) = fs::read_to_string(legacy_file) else {
        return Ok(false);
    };
    if !(content.contains("name: quaker-projects") && content.contains("quaker resolve-path")) {
        return Ok(false);
    }
    fs::remove_file(legacy_file)
        .with_context(|| format!("无法移除旧版 Skill {}", legacy_file.display()))?;
    if let Some(dir) = legacy_file.parent() {
        let _ = fs::remove_dir(dir);
    }
    Ok(true)
}

/// Return None for arguments owned by the desktop or daemon entry point.
pub fn dispatch(args: &[OsString]) -> Option<Result<()>> {
    let command = args.first()?.to_str()?;
    match command {
        "resolve-path" | "group-projects" | "groups" | "projects" | "list" | "dashboard"
        | "status" | "start" | "stop" | "restart" | "watch" | "hotswap" | "runs" | "logs"
        | "delete-run" | "log-retention" | "set-log-retention" | "cleanup-logs" | "import"
        | "delete-project" | "scan-group" | "create-group" | "add-to-group"
        | "remove-from-group" | "stacks" | "stack" | "create-stack" | "delete-stack"
        | "export-stack" | "import-stack"
        | "start-stack" | "stop-stack" | "restart-stack" | "configure" | "project-settings"
        | "project-configure" | "type-settings" | "type-configure" | "check" | "env" | "skill" => {
            Some(run_ipc_command(command, &args[1..]))
        }
        _ => None,
    }
}

fn utf8_arg<'a>(arg: &'a OsString, name: &str) -> Result<&'a str> {
    arg.to_str()
        .filter(|value| !value.trim().is_empty())
        .with_context(|| format!("INVALID: 需要有效的 {name}"))
}

fn absolute_utf8_path(arg: &OsString) -> Result<&str> {
    let path = Path::new(arg);
    ensure!(path.is_absolute(), "INVALID: 需要绝对路径");
    path.to_str().context("INVALID: 路径必须是有效的 UTF-8")
}

fn parse_logs_args(args: &[OsString]) -> Result<(&str, &str)> {
    let mut run_id: Option<&str> = None;
    let mut stream: Option<&str> = None;
    let mut idx = 0;
    while idx < args.len() {
        let arg = args[idx]
            .to_str()
            .context("INVALID: 参数必须是有效的 UTF-8")?;
        if arg == "--stream" {
            idx += 1;
            let value = args
                .get(idx)
                .context("INVALID: --stream 缺少参数值")?
                .to_str()
                .context("INVALID: 日志流名称无效")?;
            ensure!(stream.is_none(), "INVALID: 重复指定了 --stream");
            stream = Some(value);
        } else if let Some(value) = arg.strip_prefix("--stream=") {
            ensure!(stream.is_none(), "INVALID: 重复指定了 --stream");
            stream = Some(value);
        } else if run_id.is_none() {
            ensure!(!arg.trim().is_empty(), "INVALID: 需要有效的 run_id");
            run_id = Some(arg);
        } else if stream.is_none() {
            stream = Some(arg);
        } else {
            bail!("参数无效，请使用 --help");
        }
        idx += 1;
    }
    let run_id = run_id.context("INVALID: 缺少 run_id")?;
    let stream = stream.unwrap_or("stdout");
    ensure!(
        matches!(stream, "stdout" | "stderr" | "build"),
        "INVALID: 日志流仅支持 stdout、stderr 或 build"
    );
    Ok((run_id, stream))
}

fn parse_settings_target(args: &[OsString], target_name: &str) -> Result<(String, ArgumentKind)> {
    let mut target: Option<String> = None;
    let mut argument_kind = ArgumentKind::App;
    for arg in args {
        let s = arg.to_str().context("INVALID: 参数必须是有效的 UTF-8")?;
        if s == "--jvm" {
            ensure!(
                argument_kind == ArgumentKind::App,
                "INVALID: --jvm 与 --env 不能同时指定"
            );
            argument_kind = ArgumentKind::Jvm;
        } else if s == "--env" {
            ensure!(
                argument_kind == ArgumentKind::App,
                "INVALID: --jvm 与 --env 不能同时指定"
            );
            argument_kind = ArgumentKind::Env;
        } else if s.starts_with('-') {
            bail!("INVALID: 未知选项 {s}");
        } else if target.is_none() {
            ensure!(!s.trim().is_empty(), "INVALID: 需要有效的 {target_name}");
            target = Some(s.to_owned());
        } else {
            bail!("参数无效，请使用 --help");
        }
    }
    let target = target.with_context(|| format!("INVALID: 缺少 {target_name}"))?;
    Ok((target, argument_kind))
}

fn parse_configure_args(
    args: &[OsString],
    target_name: &str,
) -> Result<(String, ArgumentKind, Option<Vec<String>>)> {
    let mut target: Option<String> = None;
    let mut argument_kind = ArgumentKind::App;
    let mut mode: Option<Option<Vec<String>>> = None;

    let mut idx = 0;
    while idx < args.len() {
        let s = args[idx]
            .to_str()
            .context("INVALID: 参数必须是有效的 UTF-8")?;
        if s == "--" {
            ensure!(mode.is_none(), "INVALID: 参数模式不能重复指定");
            let collected = args[idx + 1..]
                .iter()
                .map(|item| {
                    item.to_str()
                        .map(str::to_owned)
                        .context("INVALID: 启动参数必须是有效的 UTF-8")
                })
                .collect::<Result<Vec<_>>>()?;
            mode = Some(Some(collected));
            break;
        } else if s == "--jvm" {
            ensure!(
                argument_kind == ArgumentKind::App,
                "INVALID: --jvm 与 --env 不能同时指定"
            );
            argument_kind = ArgumentKind::Jvm;
        } else if s == "--env" {
            ensure!(
                argument_kind == ArgumentKind::App,
                "INVALID: --jvm 与 --env 不能同时指定"
            );
            argument_kind = ArgumentKind::Env;
        } else if s == "--inherit" {
            ensure!(mode.is_none(), "INVALID: 参数模式不能重复指定");
            mode = Some(None);
        } else if s == "--empty" {
            ensure!(mode.is_none(), "INVALID: 参数模式不能重复指定");
            mode = Some(Some(Vec::new()));
        } else if s.starts_with('-') {
            bail!("INVALID: 未知选项 {s}");
        } else if target.is_none() {
            ensure!(!s.trim().is_empty(), "INVALID: 需要有效的 {target_name}");
            target = Some(s.to_owned());
        } else {
            bail!("参数无效，请使用 --help");
        }
        idx += 1;
    }

    let target = target.with_context(|| format!("INVALID: 缺少 {target_name}"))?;
    let values = mode.context("INVALID: 请指定 --inherit、--empty 或 -- [arg...]")?;
    Ok((target, argument_kind, values))
}

fn active_run_id_for(config_id: &str) -> Result<Option<String>> {
    let configs = lookup("list", &json!({}))?;
    let list = configs.as_array().context("配置列表响应格式无效")?;
    let config = list
        .iter()
        .find(|item| item["id"].as_str() == Some(config_id))
        .context("NOT_FOUND: 配置不存在")?;
    Ok(config["current_run"]["id"].as_str().map(str::to_owned))
}

fn run_ipc_command(command: &str, args: &[OsString]) -> Result<()> {
    let result = match (command, args) {
        ("resolve-path", [path]) => lookup("resolve_path", &json!({"path": absolute_utf8_path(path)?}))?,
        ("group-projects", [group_id]) => {
            lookup("group", &json!({"group_id": utf8_arg(group_id, "项目组 ID")?}))?
        }
        ("groups", []) => lookup("groups", &json!({}))?,
        ("projects", []) => lookup("projects", &json!({}))?,
        ("list", []) => lookup("list", &json!({}))?,
        ("dashboard", []) => lookup("runtime_dashboard", &json!({}))?,
        ("status", [config_id]) => {
            let config_id = utf8_arg(config_id, "config_id")?;
            let configs = lookup("list", &json!({}))?;
            let config = configs
                .as_array()
                .context("配置列表响应格式无效")?
                .iter()
                .find(|item| item["id"].as_str() == Some(config_id))
                .cloned()
                .context("NOT_FOUND: 配置不存在")?;
            let instance = if config["current_run"].is_null() {
                Value::Null
            } else {
                let dashboard = lookup("runtime_dashboard", &json!({}))?;
                dashboard["instances"]
                    .as_array()
                    .and_then(|items| {
                        items
                            .iter()
                            .find(|item| item["config_id"].as_str() == Some(config_id))
                            .cloned()
                    })
                    .unwrap_or(Value::Null)
            };
            json!({ "config": config, "instance": instance })
        }
        ("start", [config_id]) => {
            lookup("start", &json!({"config_id": utf8_arg(config_id, "config_id")?}))?
        }
        ("stop", [config_id]) => {
            let config_id = utf8_arg(config_id, "config_id")?;
            let run_id = active_run_id_for(config_id)?
                .context("INVALID: 该配置当前没有运行中的实例")?;
            lookup("stop", &json!({"config_id": config_id, "run_id": run_id}))?
        }
        ("stop", [config_id, run_id]) => lookup(
            "stop",
            &json!({
                "config_id": utf8_arg(config_id, "config_id")?,
                "run_id": utf8_arg(run_id, "run_id")?,
            }),
        )?,
        ("restart", [config_id]) => {
            let config_id = utf8_arg(config_id, "config_id")?;
            if let Some(run_id) = active_run_id_for(config_id)? {
                lookup("stop", &json!({"config_id": config_id, "run_id": run_id}))?;
            }
            lookup("start", &json!({"config_id": config_id}))?
        }
        ("restart", [config_id, run_id]) => {
            let config_id = utf8_arg(config_id, "config_id")?;
            let run_id = utf8_arg(run_id, "run_id")?;
            lookup("stop", &json!({"config_id": config_id, "run_id": run_id}))?;
            lookup("start", &json!({"config_id": config_id}))?
        }
        ("watch", []) => lookup("reload_status", &json!({}))?,
        ("watch", [config_id]) => lookup(
            "reload_status",
            &json!({"config_id": utf8_arg(config_id, "config_id")?}),
        )?,
        ("watch", [config_id, state]) => {
            let config_id = utf8_arg(config_id, "config_id")?;
            let enabled = match state.to_str() {
                Some("on" | "true" | "1") => true,
                Some("off" | "false" | "0") => false,
                _ => bail!("INVALID: watch 开关状态仅支持 on 或 off"),
            };
            lookup("set_watch", &json!({"config_id": config_id, "enabled": enabled}))?
        }
        ("hotswap", [config_id]) => lookup(
            "hotswap",
            &json!({"config_id": utf8_arg(config_id, "config_id")?}),
        )?,
        ("runs", [config_id]) => {
            lookup("runs", &json!({"config_id": utf8_arg(config_id, "config_id")?}))?
        }
        ("logs", rest) => {
            let (run_id, stream) = parse_logs_args(rest)?;
            lookup("logs", &json!({"run_id": run_id, "stream": stream}))?
        }
        ("delete-run", [config_id, run_id]) => lookup(
            "delete_run",
            &json!({
                "config_id": utf8_arg(config_id, "config_id")?,
                "run_id": utf8_arg(run_id, "run_id")?,
            }),
        )?,
        ("log-retention", []) => lookup("log_retention_status", &json!({}))?,
        ("set-log-retention", rest) => {
            let current: crate::LogStorageStats =
                serde_json::from_value(lookup("log_retention_status", &json!({}))?)?;
            let mut policy = current.policy;
            let mut idx = 0;
            while idx < rest.len() {
                let flag = rest[idx]
                    .to_str()
                    .context("INVALID: 参数必须是有效的 UTF-8")?;
                let next_val = |idx: usize, name: &str| -> Result<&str> {
                    rest.get(idx + 1)
                        .and_then(|v| v.to_str())
                        .with_context(|| format!("INVALID: {name} 需要参数值"))
                };
                match flag {
                    "--auto" => {
                        policy.auto_cleanup = match next_val(idx, "--auto")? {
                            "true" | "1" | "yes" | "on" => true,
                            "false" | "0" | "no" | "off" => false,
                            other => bail!("INVALID: 无效的 --auto 值 {other}"),
                        };
                        idx += 2;
                    }
                    "--max-age-days" => {
                        policy.max_age_days = next_val(idx, "--max-age-days")?
                            .parse()
                            .context("INVALID: --max-age-days 需要非负整数")?;
                        idx += 2;
                    }
                    "--max-total-mb" => {
                        policy.max_total_mb = next_val(idx, "--max-total-mb")?
                            .parse()
                            .context("INVALID: --max-total-mb 需要非负整数")?;
                        idx += 2;
                    }
                    other => bail!("INVALID: 未知参数 {other}"),
                }
            }
            lookup("set_log_retention", &serde_json::to_value(&policy)?)?
        }
        ("cleanup-logs", rest) => {
            let force_all = match rest {
                [] => false,
                [flag] if flag == "--all" => true,
                _ => bail!("INVALID: 用法: cleanup-logs [--all]"),
            };
            lookup("cleanup_logs", &json!({ "force_all": force_all }))?
        }
        ("import", [path]) => lookup("import", &json!({"path": absolute_utf8_path(path)?}))?,
        ("delete-project", [project_id]) => lookup(
            "delete_project",
            &json!({"project_id": utf8_arg(project_id, "project_id")?}),
        )?,
        ("scan-group", [path]) => {
            lookup("scan_group", &json!({"path": absolute_utf8_path(path)?}))?
        }
        ("create-group", [name, rest @ ..]) => {
            let name = utf8_arg(name, "项目组名称")?;
            let project_ids = rest
                .iter()
                .map(|id| utf8_arg(id, "project_id").map(str::to_owned))
                .collect::<Result<Vec<_>>>()?;
            lookup(
                "create_group",
                &json!({"name": name, "project_ids": project_ids}),
            )?
        }
        ("add-to-group", [group_id, first_project, rest @ ..]) => {
            let group_id = utf8_arg(group_id, "group_id")?;
            let mut project_ids = vec![utf8_arg(first_project, "project_id")?.to_owned()];
            for id in rest {
                project_ids.push(utf8_arg(id, "project_id")?.to_owned());
            }
            lookup(
                "add_to_group",
                &json!({"group_id": group_id, "project_ids": project_ids}),
            )?
        }
        ("remove-from-group", [group_id, first_project, rest @ ..]) => {
            let group_id = utf8_arg(group_id, "group_id")?;
            let mut project_ids = vec![utf8_arg(first_project, "project_id")?.to_owned()];
            for id in rest {
                project_ids.push(utf8_arg(id, "project_id")?.to_owned());
            }
            lookup(
                "remove_from_group",
                &json!({"group_id": group_id, "project_ids": project_ids}),
            )?
        }
        ("stacks", []) => lookup("stacks", &json!({}))?,
        ("stack", [stack_id]) => {
            lookup("stack", &json!({"stack_id": utf8_arg(stack_id, "stack_id")?}))?
        }
        ("create-stack", [name, rest @ ..]) => {
            let name = utf8_arg(name, "编排组名称")?;
            let mut description = String::new();
            let mut items = Vec::new();
            let mut env = Vec::new();
            let mut idx = 0;
            while idx < rest.len() {
                let flag = rest[idx].to_str().context("INVALID: 参数必须是有效的 UTF-8")?;
                match flag {
                    "--desc" => {
                        idx += 1;
                        let val = rest.get(idx).context("INVALID: --desc 缺少参数值")?;
                        description = val
                            .to_str()
                            .context("INVALID: 描述必须是有效的 UTF-8")?
                            .to_owned();
                    }
                    "--config" => {
                        idx += 1;
                        let val = rest.get(idx).context("INVALID: --config 缺少 config_id")?;
                        items.push(json!({"config_id": utf8_arg(val, "config_id")?, "enabled": true}));
                    }
                    "--env" => {
                        idx += 1;
                        let val = rest.get(idx).context("INVALID: --env 缺少 KEY=VALUE")?;
                        let text = val.to_str().context("INVALID: 环境变量必须是有效的 UTF-8")?;
                        let (k, v) = text
                            .split_once('=')
                            .context("INVALID: 环境变量格式应为 KEY=VALUE")?;
                        env.push(json!({"key": k, "value": v, "enabled": true}));
                    }
                    _ => bail!("INVALID: 未知选项 {flag}"),
                }
                idx += 1;
            }
            lookup(
                "create_stack",
                &json!({"name": name, "description": description, "items": items, "env": env}),
            )?
        }
        ("delete-stack", [stack_id]) => lookup(
            "delete_stack",
            &json!({"stack_id": utf8_arg(stack_id, "stack_id")?}),
        )?,
        ("export-stack", [stack_id]) => lookup(
            "export_stack",
            &json!({"stack_id": utf8_arg(stack_id, "stack_id")?}),
        )?,
        ("import-stack", [source, rest @ ..]) => {
            let source_str = utf8_arg(source, "蓝图文件或 JSON")?;
            let mut name_override: Option<String> = None;
            match rest {
                [] => {}
                [flag, name] if flag == "--name" => {
                    name_override = Some(utf8_arg(name, "编排组名称")?.to_owned());
                }
                _ => bail!("INVALID: 用法: import-stack <file-or-json> [--name N]"),
            }
            let raw_text = if Path::new(source_str).is_file() {
                const MAX_BLUEPRINT_BYTES: u64 = 2 * 1024 * 1024;
                let file = std::fs::File::open(source_str)
                    .with_context(|| format!("无法读取蓝图文件 {source_str}"))?;
                let mut buf = Vec::new();
                std::io::Read::take(file, MAX_BLUEPRINT_BYTES + 1)
                    .read_to_end(&mut buf)
                    .with_context(|| format!("无法读取蓝图文件 {source_str}"))?;
                ensure!(
                    (buf.len() as u64) <= MAX_BLUEPRINT_BYTES,
                    "INVALID: 蓝图文件超出 2 MiB 大小限制: {source_str}"
                );
                String::from_utf8(buf).context("INVALID: 蓝图文件必须为 UTF-8 编码")?
            } else {
                source_str.to_owned()
            };
            let blueprint: Value =
                serde_json::from_str(&raw_text).context("INVALID: 蓝图 JSON 格式无效")?;
            lookup(
                "import_stack",
                &json!({ "blueprint": blueprint, "name": name_override }),
            )?
        }
        ("start-stack", [stack_id]) => lookup(
            "start_stack",
            &json!({"stack_id": utf8_arg(stack_id, "stack_id")?}),
        )?,
        ("stop-stack", [stack_id]) => lookup(
            "stop_stack",
            &json!({"stack_id": utf8_arg(stack_id, "stack_id")?}),
        )?,
        ("restart-stack", [stack_id]) => lookup(
            "restart_stack",
            &json!({"stack_id": utf8_arg(stack_id, "stack_id")?}),
        )?,
        ("configure", rest) => {
            let (config_id, argument_kind, values) = parse_configure_args(rest, "config_id")?;
            lookup(
                "configure",
                &json!({"config_id": config_id, "argument_kind": argument_kind, "args": values}),
            )?
        }
        ("project-settings", rest) => {
            let (project_id, argument_kind) = parse_settings_target(rest, "project_id")?;
            lookup(
                "project_settings",
                &json!({"project_id": project_id, "argument_kind": argument_kind}),
            )?
        }
        ("project-configure", rest) => {
            let (project_id, argument_kind, values) = parse_configure_args(rest, "project_id")?;
            lookup(
                "project_configure",
                &json!({"project_id": project_id, "argument_kind": argument_kind, "args": values}),
            )?
        }
        ("type-settings", rest) => {
            let (kind, argument_kind) = parse_settings_target(rest, "kind")?;
            lookup(
                "type_settings",
                &json!({"kind": kind, "argument_kind": argument_kind}),
            )?
        }
        ("type-configure", rest) => {
            let (kind, argument_kind, values) = parse_configure_args(rest, "kind")?;
            lookup(
                "type_configure",
                &json!({"kind": kind, "argument_kind": argument_kind, "args": values}),
            )?
        }
        ("check", []) => {
            let projects = lookup("projects", &json!({}))?;
            let projects = projects.as_array().context("项目列表响应格式无效")?;
            serde_json::to_value(Check {
                registered_projects: projects.len(),
            })?
        }
        ("env", rest) => run_env_command(rest)?,
        ("skill", []) => {
            io::stdout().lock().write_all(SKILL.as_bytes())?;
            return Ok(());
        }
        ("skill", [sub]) if sub == "status" || sub == "check" => {
            serde_json::to_value(skill_status()?)?
        }
        ("skill", [sub]) if sub == "install" || sub == "update" => {
            serde_json::to_value(install_skill()?)?
        }
        _ => bail!("参数无效，请使用 --help"),
    };
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &result)?;
    out.write_all(b"\n")?;
    Ok(())
}

fn timeout_for(method: &str) -> Duration {
    match method {
        "start" | "start_stack" | "restart_stack" | "hotswap" => Duration::from_secs(300),
        "stop" | "stop_stack" | "import" | "scan_group" | "env_check" | "env_uninstall" => {
            Duration::from_secs(30)
        }
        _ => Duration::from_secs(15),
    }
}

fn run_env_command(args: &[OsString]) -> Result<Value> {
    let sub = args
        .first()
        .and_then(|a| a.to_str())
        .context("INVALID: 用法: quaker env <check|toggle|preflight|policy|mirror|install|status|cancel|uninstall>")?;
    let rest = &args[1..];
    match (sub, rest) {
        ("check", []) => lookup("env_check", &json!({ "refresh": false })),
        ("check", [flag]) if flag == "--refresh" => {
            lookup("env_check", &json!({ "refresh": true }))
        }
        ("toggle", [env_id, state]) => {
            let enabled = match state.to_str() {
                Some("on" | "true") => true,
                Some("off" | "false") => false,
                _ => bail!("INVALID: 开关状态仅支持 on 或 off"),
            };
            lookup(
                "env_configure",
                &json!({ "toggle_env": [utf8_arg(env_id, "env_id")?, enabled] }),
            )
        }
        ("preflight", [state]) => {
            let enabled = match state.to_str() {
                Some("on" | "true") => true,
                Some("off" | "false") => false,
                _ => bail!("INVALID: 开关状态仅支持 on 或 off"),
            };
            lookup("env_configure", &json!({ "auto_preflight_check": enabled }))
        }
        ("policy", [policy]) => {
            let p = utf8_arg(policy, "policy")?;
            ensure!(
                matches!(p, "system_first" | "managed_first"),
                "INVALID: policy 仅支持 system_first 或 managed_first"
            );
            lookup("env_configure", &json!({ "policy": p }))
        }
        ("mirror", [preset]) => {
            let m = utf8_arg(preset, "mirror")?;
            ensure!(
                matches!(m, "official" | "cn"),
                "INVALID: 不带 URL 时 mirror 仅支持 official 或 cn"
            );
            lookup("env_configure", &json!({ "mirror": m }))
        }
        ("mirror", [preset, url]) if preset == "custom" => lookup(
            "env_configure",
            &json!({ "mirror": "custom", "custom_mirror_url": utf8_arg(url, "url")? }),
        ),
        ("install", [env_id, tail @ ..]) => {
            let env_id = utf8_arg(env_id, "env_id")?;
            let mut version: Option<String> = None;
            let mut include_deps = false;
            let mut async_mode = false;
            let mut idx = 0;
            while idx < tail.len() {
                let flag = tail[idx].to_str().context("INVALID: 参数必须是有效的 UTF-8")?;
                if flag == "--with-deps" {
                    include_deps = true;
                } else if flag == "--async" {
                    async_mode = true;
                } else if flag == "--version" {
                    idx += 1;
                    let v = tail.get(idx).context("INVALID: --version 缺少参数值")?;
                    version = Some(utf8_arg(v, "version")?.to_owned());
                } else {
                    bail!("INVALID: 未知选项 {flag}");
                }
                idx += 1;
            }
            let job = lookup(
                "env_install",
                &json!({ "env_id": env_id, "version": version, "include_deps": include_deps }),
            )?;
            if async_mode {
                return Ok(job);
            }
            let job_id = job["job_id"]
                .as_str()
                .context("后台未返回 job_id")?
                .to_owned();
            loop {
                let list = lookup("env_install_status", &json!({ "job_id": job_id }))?;
                let latest = list
                    .as_array()
                    .and_then(|items| items.first())
                    .cloned()
                    .context("无法查询安装任务状态")?;
                match latest["phase"].as_str() {
                    Some("done") => return Ok(latest),
                    Some("failed" | "cancelled") => {
                        bail!(
                            "BUILD_FAILED: {}",
                            latest["message"].as_str().unwrap_or("环境安装失败")
                        );
                    }
                    _ => std::thread::sleep(Duration::from_millis(250)),
                }
            }
        }
        ("status", []) => lookup("env_install_status", &json!({})),
        ("status", [job_id]) => {
            lookup("env_install_status", &json!({ "job_id": utf8_arg(job_id, "job_id")? }))
        }
        ("cancel", [job_id]) => {
            lookup("env_cancel_install", &json!({ "job_id": utf8_arg(job_id, "job_id")? }))
        }
        ("uninstall", [env_id]) => {
            lookup("env_uninstall", &json!({ "env_id": utf8_arg(env_id, "env_id")? }))
        }
        _ => bail!("参数无效，请使用 --help"),
    }
}

pub(crate) fn lookup(method: &str, params: &Value) -> Result<Value> {
    let socket = crate::platform::socket_path()?;
    let mut stream = crate::launcher::connect_or_start(&socket)?;
    stream.set_read_timeout(Some(timeout_for(method)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    serde_json::to_writer(
        &mut stream,
        &json!({"version":1,"method":method,"params":params}),
    )?;
    stream.write_all(b"\n")?;
    let mut line = Vec::new();
    const MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
    BufReader::new(stream)
        .take(MAX_RESPONSE_BYTES + 1)
        .read_until(b'\n', &mut line)?;
    ensure!(
        line.ends_with(b"\n") && line.len() as u64 <= MAX_RESPONSE_BYTES,
        "项目查询响应过大或不完整"
    );
    let reply: Value = serde_json::from_slice(&line)?;
    ensure!(
        reply["ok"] == true,
        "{}: {}",
        reply["error"]["code"]
            .as_str()
            .unwrap_or("INVALID_RESPONSE"),
        reply["error"]["message"]
            .as_str()
            .unwrap_or("后台响应格式无效")
    );
    reply.get("data").cloned().context("后台成功响应缺少 data")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("quaker-cli-test-{label}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn skill_lifecycle_covers_not_installed_installed_and_update() {
        let home = temp_home("lifecycle");
        let report = skill_status_in(&home).unwrap();
        assert_eq!(report.name, "quaker");
        assert_eq!(report.status, SkillInstallState::NotInstalled);
        assert_eq!(report.legacy_path, None);

        let installed = install_skill_in(&home).unwrap();
        assert_eq!(installed.action, SkillInstallAction::Installed);
        assert_eq!(installed.status, SkillInstallState::Installed);
        assert!(!installed.removed_legacy);
        assert_eq!(fs::read_to_string(&installed.path).unwrap(), SKILL);

        let status = skill_status_in(&home).unwrap();
        assert_eq!(status.status, SkillInstallState::Installed);

        let unchanged = install_skill_in(&home).unwrap();
        assert_eq!(unchanged.action, SkillInstallAction::Unchanged);

        fs::write(&installed.path, "outdated skill content").unwrap();
        let outdated = skill_status_in(&home).unwrap();
        assert_eq!(outdated.status, SkillInstallState::UpdateAvailable);

        let updated = install_skill_in(&home).unwrap();
        assert_eq!(updated.action, SkillInstallAction::Updated);
        assert_eq!(updated.status, SkillInstallState::Installed);
        assert_eq!(fs::read_to_string(&updated.path).unwrap(), SKILL);

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn install_skill_cleans_up_legacy_quaker_projects_only_when_matching() {
        let home = temp_home("legacy");
        let legacy_dir = home.join(".agents/skills/quaker-projects");
        fs::create_dir_all(&legacy_dir).unwrap();
        let legacy_file = legacy_dir.join("SKILL.md");
        fs::write(&legacy_file, "---\nname: quaker-projects\n---\nquaker resolve-path\n").unwrap();

        let status = skill_status_in(&home).unwrap();
        assert_eq!(status.status, SkillInstallState::NotInstalled);
        assert_eq!(status.legacy_path.as_deref(), Some(legacy_file.as_path()));

        let installed = install_skill_in(&home).unwrap();
        assert_eq!(installed.action, SkillInstallAction::Installed);
        assert!(installed.removed_legacy);
        assert!(!legacy_file.exists());
        assert!(!legacy_dir.exists());

        // Custom file in legacy dir is left untouched.
        fs::create_dir_all(&legacy_dir).unwrap();
        fs::write(&legacy_file, "custom user skill").unwrap();
        let second = install_skill_in(&home).unwrap();
        assert!(!second.removed_legacy);
        assert!(legacy_file.exists());

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn parses_logs_and_configure_arguments() {
        let os = |items: &[&str]| items.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(parse_logs_args(&os(&["run-1"])).unwrap(), ("run-1", "stdout"));
        assert_eq!(
            parse_logs_args(&os(&["run-1", "--stream", "build"])).unwrap(),
            ("run-1", "build")
        );
        assert_eq!(
            parse_logs_args(&os(&["--stream=stderr", "run-1"])).unwrap(),
            ("run-1", "stderr")
        );
        assert!(parse_logs_args(&os(&["run-1", "unknown"])).is_err());

        assert_eq!(
            parse_configure_args(&os(&["cfg-1", "--inherit"]), "config_id").unwrap(),
            ("cfg-1".into(), ArgumentKind::App, None)
        );
        assert_eq!(
            parse_configure_args(&os(&["cfg-1", "--jvm", "--empty"]), "config_id").unwrap(),
            ("cfg-1".into(), ArgumentKind::Jvm, Some(vec![]))
        );
        assert_eq!(
            parse_configure_args(
                &os(&["cfg-1", "--jvm", "--", "-Xmx512m", "--add-opens"]),
                "config_id"
            )
            .unwrap(),
            (
                "cfg-1".into(),
                ArgumentKind::Jvm,
                Some(vec!["-Xmx512m".into(), "--add-opens".into()])
            )
        );
        assert!(parse_configure_args(&os(&["cfg-1", "--inherit", "--empty"]), "config_id").is_err());
    }
}
