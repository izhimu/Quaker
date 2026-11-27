use std::{collections::HashSet, time::Duration};

use gpui::{
    Animation, AnimationExt, App, ClickEvent, Context, ElementId, Entity, MouseButton,
    SharedString, Window, WindowControlArea, div, ease_in_out, hsla, prelude::*, px, rgb,
};

use crate::{
    input::TextInput,
    ipc::{Config, Group, IpcClient, IpcError, LogOutput, LogStream, Project, Run},
};

const BACKGROUND: u32 = 0x1e1f22;
const PANEL: u32 = 0x2b2d30;
const SURFACE: u32 = 0x242628;
const BORDER: u32 = 0x393b40;
const TEXT: u32 = 0xdfe1e5;
const MUTED: u32 = 0x9da0a8;
const ACCENT: u32 = 0x3574f0;
const SUCCESS: u32 = 0x57965c;
const WARNING: u32 = 0xc77d25;
const DANGER: u32 = 0xdb5c5c;
const WHITE: u32 = 0xffffff;

pub struct QuakerApp {
    client: Option<IpcClient>,
    pub import_input: Entity<TextInput>,
    arg_inputs: Vec<Entity<TextInput>>,
    configs: Vec<Config>,
    projects: Vec<Project>,
    groups: Vec<Group>,
    collapsed_groups: HashSet<String>,
    selected_project_id: Option<String>,
    selected_config_id: Option<String>,
    runs: Vec<Run>,
    selected_run_id: Option<String>,
    log_stream: LogStream,
    logs: Option<LogOutput>,
    connected: bool,
    error: Option<IpcError>,
    notice: Option<String>,
    pending: HashSet<String>,
    list_loading: bool,
    list_generation: u64,
    runs_loading: bool,
    logs_loading: bool,
    runs_generation: u64,
    logs_generation: u64,
}

impl QuakerApp {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (client, initial_error) = match IpcClient::from_runtime_dir() {
            Ok(client) => (Some(client), None),
            Err(error) => (None, Some(error)),
        };
        let import_input = cx.new(|cx| TextInput::new(cx, "", "输入信任的本地目录绝对路径"));
        let mut app = Self {
            client,
            import_input,
            arg_inputs: Vec::new(),
            configs: Vec::new(),
            projects: Vec::new(),
            groups: Vec::new(),
            collapsed_groups: HashSet::new(),
            selected_project_id: None,
            selected_config_id: None,
            runs: Vec::new(),
            selected_run_id: None,
            log_stream: LogStream::Build,
            logs: None,
            connected: false,
            error: initial_error,
            notice: None,
            pending: HashSet::new(),
            list_loading: false,
            list_generation: 0,
            runs_loading: false,
            logs_loading: false,
            runs_generation: 0,
            logs_generation: 0,
        };
        app.refresh(cx);
        app
    }

    fn selected_config(&self) -> Option<&Config> {
        let id = self.selected_config_id.as_ref()?;
        self.configs.iter().find(|config| &config.id == id)
    }

    fn selected_run(&self) -> Option<&Run> {
        let id = self.selected_run_id.as_ref()?;
        self.runs.iter().find(|run| &run.id == id)
    }

    fn operation_key(kind: &str, id: &str) -> String {
        format!("{kind}:{id}")
    }

    fn is_pending(&self, kind: &str, id: &str) -> bool {
        self.pending.contains(&Self::operation_key(kind, id))
    }

    fn set_error(&mut self, error: IpcError) {
        if error.transport {
            self.connected = false;
        }
        self.error = Some(error);
    }

    fn clear_error(&mut self) {
        self.error = None;
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.list_generation += 1;
        let generation = self.list_generation;
        self.list_loading = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let configs = client.list()?;
            let projects = client.projects()?;
            let groups = client.groups()?;
            Ok::<_, IpcError>((configs, projects, groups))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if generation != this.list_generation {
                    return;
                }
                this.list_loading = false;
                match result {
                    Ok((configs, projects, groups)) => {
                        this.connected = true;
                        if this.error.as_ref().is_some_and(|error| error.transport) {
                            this.clear_error();
                        }
                        this.projects = projects;
                        this.groups = groups;
                        this.replace_configs(configs, cx);
                    }
                    Err(error) => this.set_error(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn replace_configs(&mut self, configs: Vec<Config>, _cx: &mut Context<Self>) {
        self.configs = configs;
        let selection_is_valid = self
            .selected_config_id
            .as_ref()
            .is_some_and(|id| self.configs.iter().any(|config| &config.id == id));
        if selection_is_valid {
            self.selected_project_id = self
                .selected_config()
                .map(|config| config.project_id.clone());
        } else {
            self.selected_project_id = None;
            self.selected_config_id = None;
            self.arg_inputs.clear();
            self.runs.clear();
            self.selected_run_id = None;
            self.logs = None;
            self.runs_generation += 1;
            self.logs_generation += 1;
        }
    }

    fn select_project(&mut self, id: String, cx: &mut Context<Self>) {
        let config_id = self
            .configs
            .iter()
            .find(|config| config.project_id == id)
            .map(|config| config.id.clone());
        self.selected_project_id = Some(id);
        match config_id {
            Some(config_id) => self.select_config(config_id, cx),
            None => {
                self.selected_config_id = None;
                self.arg_inputs.clear();
                self.runs.clear();
                self.selected_run_id = None;
                self.logs = None;
                cx.notify();
            }
        }
    }

    fn select_config(&mut self, id: String, cx: &mut Context<Self>) {
        if self.selected_config_id.as_deref() == Some(id.as_str()) {
            return;
        }
        self.selected_config_id = Some(id.clone());
        self.selected_project_id = self
            .selected_config()
            .map(|config| config.project_id.clone());
        self.runs.clear();
        self.selected_run_id = None;
        self.logs = None;
        self.notice = None;
        self.runs_generation += 1;
        self.logs_generation += 1;
        self.arg_inputs = self
            .selected_config()
            .map(|config| {
                config
                    .args
                    .iter()
                    .map(|arg| cx.new(|cx| TextInput::new(cx, arg, "参数（可为空）")))
                    .collect()
            })
            .unwrap_or_default();
        self.load_runs(cx);
        cx.notify();
    }

    fn import_project(&mut self, recursive: bool, cx: &mut Context<Self>) {
        let path = self.import_input.read(cx).text();
        if path.trim().is_empty() {
            self.error = Some(IpcError {
                code: "INVALID".into(),
                message: "请输入你信任的本地项目目录的绝对路径".into(),
                transport: false,
            });
            cx.notify();
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.pending.insert("import".into());
        self.clear_error();
        self.notice = None;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            if recursive {
                client.scan_group(path).map(|group| group.projects.len())
            } else {
                client.import(path).map(|configs| configs.len())
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove("import");
                match result {
                    Ok(count) => {
                        this.connected = true;
                        this.clear_error();
                        this.notice = Some(if recursive {
                            format!("项目组已打开，包含 {count} 个项目")
                        } else {
                            format!("本次导入或复用 {count} 份配置")
                        });
                        this.refresh(cx);
                    }
                    Err(error) => this.set_error(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn add_argument(&mut self, cx: &mut Context<Self>) {
        self.arg_inputs
            .push(cx.new(|cx| TextInput::new(cx, "", "新参数（可为空）")));
        cx.notify();
    }

    fn remove_argument(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.arg_inputs.len() {
            self.arg_inputs.remove(index);
            cx.notify();
        }
    }

    fn save_arguments(&mut self, cx: &mut Context<Self>) {
        let Some(config_id) = self.selected_config_id.clone() else {
            return;
        };
        if self.is_pending("configure", &config_id) {
            return;
        }
        let args = self
            .arg_inputs
            .iter()
            .map(|input| input.read(cx).text())
            .collect::<Vec<_>>();
        let Some(client) = self.client.clone() else {
            return;
        };
        let operation_key = Self::operation_key("configure", &config_id);
        self.pending.insert(operation_key.clone());
        self.clear_error();
        self.notice = None;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.configure(config_id.clone(), args) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove(&operation_key);
                match result {
                    Ok(config) => {
                        this.connected = true;
                        this.clear_error();
                        this.update_config(config);
                        this.notice = Some("启动参数已保存，将在下一次启动时逐项传递".into());
                    }
                    Err(error) => this.set_error(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn update_config(&mut self, updated: Config) {
        if let Some(config) = self
            .configs
            .iter_mut()
            .find(|config| config.id == updated.id)
        {
            *config = updated;
        }
    }

    fn start_selected(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.selected_config().cloned() else {
            return;
        };
        if config.current_run.is_some() || self.is_pending("start", &config.id) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let operation_key = Self::operation_key("start", &config.id);
        self.pending.insert(operation_key.clone());
        self.clear_error();
        self.notice = Some(format!(
            "正在构建并启动 {}，可切换查看其他配置",
            config.name
        ));
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.start(config.id.clone()) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove(&operation_key);
                match result {
                    Ok(run) => {
                        this.connected = true;
                        this.clear_error();
                        if let Some(config) = this
                            .configs
                            .iter_mut()
                            .find(|config| config.id == run.config_id)
                        {
                            config.current_run = Some(run.clone());
                        }
                        if this.selected_config_id.as_deref() == Some(run.config_id.as_str()) {
                            this.selected_run_id = Some(run.id.clone());
                        }
                        this.notice = Some(format!("启动完成：{} · {}", run.id, run.status));
                        this.refresh(cx);
                        this.load_runs(cx);
                    }
                    Err(error) => {
                        let should_reload_runs = error.code == "BUILD_FAILED";
                        this.set_error(error);
                        this.refresh(cx);
                        if should_reload_runs {
                            this.load_runs(cx);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn stop_selected(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.selected_config().cloned() else {
            return;
        };
        let Some(run) = config.current_run.clone() else {
            return;
        };
        if self.is_pending("stop", &config.id) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let operation_key = Self::operation_key("stop", &config.id);
        self.pending.insert(operation_key.clone());
        self.clear_error();
        self.notice = Some(format!("正在停止 {}（{}）", config.name, run.id));
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.stop(config.id.clone(), run.id.clone()) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove(&operation_key);
                match result {
                    Ok(run) => {
                        this.connected = true;
                        this.clear_error();
                        if let Some(config) = this
                            .configs
                            .iter_mut()
                            .find(|config| config.id == run.config_id)
                        {
                            config.current_run = None;
                        }
                        this.notice = Some(format!("停止完成：{} · {}", run.id, run.status));
                        this.refresh(cx);
                        this.load_runs(cx);
                    }
                    Err(error) => {
                        this.set_error(error);
                        this.refresh(cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_runs(&mut self, cx: &mut Context<Self>) {
        let Some(config_id) = self.selected_config_id.clone() else {
            return;
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        self.runs_generation += 1;
        let generation = self.runs_generation;
        self.runs_loading = true;
        let task = cx
            .background_executor()
            .spawn(async move { client.runs(config_id.clone()) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if generation != this.runs_generation {
                    return;
                }
                this.runs_loading = false;
                match result {
                    Ok(runs) => {
                        this.connected = true;
                        this.runs = runs;
                        let selection_is_valid = this
                            .selected_run_id
                            .as_ref()
                            .is_some_and(|id| this.runs.iter().any(|run| &run.id == id));
                        if !selection_is_valid {
                            let current_id = this
                                .selected_config()
                                .and_then(|config| config.current_run.as_ref())
                                .map(|run| run.id.clone());
                            this.selected_run_id = current_id
                                .filter(|id| this.runs.iter().any(|run| &run.id == id))
                                .or_else(|| this.runs.first().map(|run| run.id.clone()));
                            this.logs = None;
                            this.load_logs(cx);
                        }
                    }
                    Err(error) => this.set_error(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn select_run(&mut self, id: String, cx: &mut Context<Self>) {
        if self.selected_run_id.as_deref() == Some(id.as_str()) {
            return;
        }
        self.selected_run_id = Some(id);
        self.logs = None;
        self.load_logs(cx);
        cx.notify();
    }

    fn set_log_stream(&mut self, stream: LogStream, cx: &mut Context<Self>) {
        if self.log_stream == stream {
            return;
        }
        self.log_stream = stream;
        self.logs = None;
        self.load_logs(cx);
        cx.notify();
    }

    fn load_logs(&mut self, cx: &mut Context<Self>) {
        let Some(run_id) = self.selected_run_id.clone() else {
            self.logs = None;
            self.logs_loading = false;
            return;
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        self.logs_generation += 1;
        let generation = self.logs_generation;
        let stream = self.log_stream;
        self.logs_loading = true;
        let task = cx
            .background_executor()
            .spawn(async move { client.logs(run_id.clone(), stream) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if generation != this.logs_generation {
                    return;
                }
                this.logs_loading = false;
                match result {
                    Ok(logs) => {
                        this.connected = true;
                        this.logs = Some(logs);
                    }
                    Err(error) => {
                        this.logs = None;
                        this.set_error(error);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_header(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .pl_5()
            .pr_2()
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .py_3()
                    .items_center()
                    .gap_2p5()
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        window.start_window_move();
                    })
                    .child(
                        div()
                            .w(px(28.))
                            .h(px(28.))
                            .rounded_md()
                            .bg(rgb(ACCENT))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(rgb(WHITE))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_base()
                            .child("Q"),
                    )
                    .child(
                        div()
                            .text_base()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child("Quaker"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.render_connection_status())
                    .child(icon_button(
                        "refresh",
                        "↻",
                        !self.list_loading,
                        cx.listener(|this, _, _, cx| this.refresh(cx)),
                    ))
                    .child(div().w(px(8.)))
                    .child(self.render_window_controls(cx)),
            )
    }

    fn render_connection_status(&self) -> impl IntoElement {
        let (color, text) = if self.connected {
            (SUCCESS, "已连接")
        } else {
            (MUTED, "未连接")
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .w(px(6.))
                    .h(px(6.))
                    .rounded_full()
                    .bg(rgb(color))
                    .with_animation(
                        "status-pulse",
                        Animation::new(Duration::from_secs(2))
                            .repeat()
                            .with_easing(ease_in_out),
                        |this, delta| this.opacity(0.5 + delta * 0.5),
                    ),
            )
            .child(div().text_xs().text_color(rgb(MUTED)).child(text))
    }

    fn render_window_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(window_control_button(
                "window-minimize",
                WindowControlArea::Min,
                WindowControlKind::Minimize,
                cx.listener(|_, _, window, _| window.minimize_window()),
            ))
            .child(window_control_button(
                "window-maximize",
                WindowControlArea::Max,
                WindowControlKind::Maximize,
                cx.listener(|_, _, window, _| window.zoom_window()),
            ))
            .child(window_control_button(
                "window-close",
                WindowControlArea::Close,
                WindowControlKind::Close,
                cx.listener(|_, _, window, _| window.remove_window()),
            ))
    }

    fn render_messages(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .when_some(self.error.clone(), |container, error| {
                container.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .px_6()
                        .py_3()
                        .bg(with_opacity(DANGER, 0.08))
                        .border_b_1()
                        .border_color(with_opacity(DANGER, 0.2))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .w(px(20.))
                                        .h(px(20.))
                                        .rounded_full()
                                        .bg(with_opacity(DANGER, 0.15))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_sm()
                                        .text_color(rgb(DANGER))
                                        .child("!"),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(rgb(DANGER))
                                        .child(format!("{} · {}", error.code, error.message)),
                                ),
                        )
                        .when(error.transport, |container| {
                            container.child(secondary_button(
                                "error-reconnect",
                                "重连".into(),
                                !self.list_loading,
                                cx.listener(|this, _, _, cx| this.refresh(cx)),
                            ))
                        }),
                )
            })
            .when_some(self.notice.clone(), |container, notice| {
                container.child(
                    div()
                        .px_6()
                        .py_2()
                        .bg(with_opacity(ACCENT, 0.08))
                        .border_b_1()
                        .border_color(with_opacity(ACCENT, 0.15))
                        .text_sm()
                        .text_color(rgb(ACCENT))
                        .child(notice),
                )
            })
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let importing = self.pending.contains("import");
        div()
            .w(px(320.))
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(PANEL))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .h(px(48.))
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child("项目和文件"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("{} 个项目", self.projects.len())),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .bg(rgb(SURFACE))
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(self.import_input.clone())
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(primary_button(
                                "import-project",
                                if importing {
                                    "打开中…"
                                } else {
                                    "打开项目"
                                }
                                .into(),
                                !importing,
                                cx.listener(|this, _, _, cx| this.import_project(false, cx)),
                            ))
                            .child(secondary_button(
                                "scan-project-group",
                                if importing {
                                    "扫描中…"
                                } else {
                                    "扫描项目组"
                                }
                                .into(),
                                !importing,
                                cx.listener(|this, _, _, cx| this.import_project(true, cx)),
                            )),
                    ),
            )
            .child(
                div()
                    .id("project-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .when(
                        self.projects.is_empty() && self.groups.is_empty() && !self.list_loading,
                        |container| {
                            container.child(empty_state(
                                "暂无项目",
                                "打开单个项目，或扫描父目录以创建项目组。",
                            ))
                        },
                    )
                    .when(self.list_loading, |container| {
                        container.child(empty_state("正在读取", "正在读取本机项目和项目组。"))
                    })
                    .children(self.groups.iter().map(|group| self.render_group(group, cx)))
                    .children(
                        self.projects
                            .iter()
                            .filter(|project| {
                                !self.groups.iter().any(|group| {
                                    group.projects.iter().any(|member| member.id == project.id)
                                })
                            })
                            .map(|project| self.render_project(project, cx)),
                    ),
            )
    }

    fn render_group(&self, group: &Group, cx: &mut Context<Self>) -> gpui::Div {
        let collapsed = self.collapsed_groups.contains(&group.id);
        let id = group.id.clone();
        div()
            .flex()
            .flex_col()
            .mb_1()
            .child(
                div()
                    .id(SharedString::from(format!("group-{}", group.id)))
                    .h(px(32.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .text_sm()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(TEXT))
                    .hover(|style| style.bg(with_opacity(MUTED, 0.1)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed_groups.remove(&id) {
                            this.collapsed_groups.insert(id.clone());
                        }
                        cx.notify();
                    }))
                    .child(if collapsed { "›" } else { "⌄" })
                    .child(div().text_color(rgb(MUTED)).child("▣"))
                    .child(group.name.clone())
                    .child(
                        div()
                            .ml_auto()
                            .text_xs()
                            .font_weight(gpui::FontWeight::NORMAL)
                            .text_color(rgb(MUTED))
                            .child(format!("{}", group.projects.len())),
                    ),
            )
            .when(!collapsed, |container| {
                container.children(
                    group
                        .projects
                        .iter()
                        .map(|project| self.render_project(project, cx)),
                )
            })
    }

    fn render_project(&self, project: &Project, cx: &mut Context<Self>) -> gpui::Div {
        let selected = self.selected_project_id.as_deref() == Some(project.id.as_str());
        let project_id = project.id.clone();
        let color = project_color(&project.id);
        div()
            .flex()
            .flex_col()
            .ml_3()
            .child(
                div()
                    .id(SharedString::from(format!("project-{}", project.id)))
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .px_2()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(if selected {
                        with_opacity(ACCENT, 0.2)
                    } else {
                        hsla(0., 0., 0., 0.)
                    })
                    .hover(|style| style.bg(with_opacity(MUTED, 0.1)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_project(project_id.clone(), cx);
                    }))
                    .child(
                        div()
                            .w(px(28.))
                            .h(px(28.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .bg(rgb(color))
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(WHITE))
                            .child(project_initials(&project.name)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(rgb(TEXT))
                                    .child(project.name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!("{} · {}", project.kind, project.path)),
                            ),
                    ),
            )
            .children(project.targets.iter().filter_map(|target| {
                let config = self
                    .configs
                    .iter()
                    .find(|config| config.id == target.config_id)?;
                let selected = self.selected_config_id.as_deref() == Some(config.id.as_str());
                let id = config.id.clone();
                let status_color = config
                    .current_run
                    .as_ref()
                    .map(|run| status_indicator_color(&run.status))
                    .unwrap_or(MUTED);
                Some(
                    div()
                        .id(SharedString::from(format!("config-{}", config.id)))
                        .ml(px(38.))
                        .mr_2()
                        .h(px(28.))
                        .pl_3()
                        .pr_2()
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded_sm()
                        .cursor_pointer()
                        .bg(if selected {
                            with_opacity(ACCENT, 0.2)
                        } else {
                            hsla(0., 0., 0., 0.)
                        })
                        .hover(|style| style.bg(with_opacity(MUTED, 0.1)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_config(id.clone(), cx);
                        }))
                        .child(div().text_xs().text_color(rgb(MUTED)).child("◇"))
                        .child(
                            div()
                                .text_xs()
                                .text_color(if selected { rgb(TEXT) } else { rgb(MUTED) })
                                .child(target.name.clone()),
                        )
                        .child(
                            div()
                                .ml_auto()
                                .w(px(6.))
                                .h(px(6.))
                                .rounded_full()
                                .bg(rgb(status_color)),
                        ),
                )
            }))
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(config) = self.selected_config().cloned() else {
            return div().flex_1().min_w_0().bg(rgb(BACKGROUND));
        };
        let starting = self.is_pending("start", &config.id);
        let stopping = self.is_pending("stop", &config.id);
        let saving = self.is_pending("configure", &config.id);
        let active_run = config.current_run.clone();
        let status = active_run
            .as_ref()
            .map(|run| status_label(&run.status))
            .unwrap_or_else(|| "未启动".into());
        let project = self
            .projects
            .iter()
            .find(|project| project.id == config.project_id);
        let project_name = project
            .map(|project| project.name.clone())
            .unwrap_or_else(|| config.name.clone());
        let project_path = project
            .map(|project| project.path.clone())
            .unwrap_or_else(|| config.root.clone());

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_4()
            .p_6()
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(TEXT))
                                    .child(project_name),
                            )
                            .child(div().text_xs().text_color(rgb(MUTED)).child(project_path))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(MUTED))
                                    .child(config.name.clone()),
                            ),
                    )
                    .child(status_badge(
                        active_run.as_ref().map(|run| run.status.as_str()),
                        status,
                    )),
            )
            .when_some(active_run.clone(), |container, run| {
                container.child(
                    div()
                        .p_3()
                        .rounded_lg()
                        .bg(rgb(BACKGROUND))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child(format!("run_id: {}", run.id)),
                        )
                        .when(!run.detail.is_empty(), |container| {
                            container.child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(run.detail.clone()),
                            )
                        }),
                )
            })
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(primary_button(
                        "start-config",
                        if starting {
                            "构建中…"
                        } else {
                            "构建并启动"
                        }
                        .into(),
                        active_run.is_none() && !starting && !stopping,
                        cx.listener(|this, _, _, cx| this.start_selected(cx)),
                    ))
                    .child(danger_button(
                        "stop-config",
                        if stopping { "停止中…" } else { "停止" }.into(),
                        active_run.is_some() && !stopping && !starting,
                        cx.listener(|this, _, _, cx| this.stop_selected(cx)),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt_4()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(TEXT))
                                    .child("启动参数"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child("每项对应一个 argv 元素"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(secondary_button(
                                "add-argument",
                                "添加".into(),
                                true,
                                cx.listener(|this, _, _, cx| this.add_argument(cx)),
                            ))
                            .child(primary_button(
                                "save-arguments",
                                if saving { "保存中…" } else { "保存" }.into(),
                                !saving,
                                cx.listener(|this, _, _, cx| this.save_arguments(cx)),
                            )),
                    ),
            )
            .child(
                div()
                    .id("argument-list")
                    .max_h(px(140.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(self.arg_inputs.is_empty(), |container| {
                        container.child(
                            div()
                                .py_3()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .child("无启动参数"),
                        )
                    })
                    .children(self.arg_inputs.iter().enumerate().map(|(index, input)| {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(24.))
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!("{}", index + 1)),
                            )
                            .child(div().flex_1().child(input.clone()))
                            .child(icon_button(
                                SharedString::from(format!("remove-argument-{index}")),
                                "×",
                                true,
                                cx.listener(move |this, _, _, cx| {
                                    this.remove_argument(index, cx);
                                }),
                            ))
                    })),
            )
            .child(self.render_history_and_logs(cx))
    }

    fn render_history_and_logs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .gap_4()
            .pt_4()
            .child(
                div()
                    .w(px(260.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .border_1()
                    .border_color(rgb(BORDER))
                    .rounded_lg()
                    .bg(rgb(PANEL))
                    .shadow_xs()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(rgb(BORDER))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(TEXT))
                                    .child("运行历史"),
                            )
                            .child(icon_button(
                                "refresh-runs",
                                "↻",
                                !self.runs_loading,
                                cx.listener(|this, _, _, cx| this.load_runs(cx)),
                            )),
                    )
                    .child(
                        div()
                            .id("run-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_2()
                            .when(self.runs.is_empty() && !self.runs_loading, |container| {
                                container.child(
                                    div()
                                        .p_4()
                                        .text_center()
                                        .text_sm()
                                        .text_color(rgb(MUTED))
                                        .child("暂无运行记录"),
                                )
                            })
                            .when(self.runs_loading, |container| {
                                container.child(
                                    div()
                                        .p_4()
                                        .text_center()
                                        .text_sm()
                                        .text_color(rgb(MUTED))
                                        .child("加载中…"),
                                )
                            })
                            .children(self.runs.iter().map(|run| {
                                let selected =
                                    self.selected_run_id.as_deref() == Some(run.id.as_str());
                                let id = run.id.clone();
                                let status_color = status_indicator_color(&run.status);
                                div()
                                    .id(SharedString::from(format!("run-{}", run.id)))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .p_3()
                                    .mb_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(if selected {
                                        with_opacity(ACCENT, 0.08)
                                    } else {
                                        rgb(PANEL).into()
                                    })
                                    .hover(|style| style.bg(rgb(BACKGROUND)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.select_run(id.clone(), cx);
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .w(px(6.))
                                                    .h(px(6.))
                                                    .rounded_full()
                                                    .bg(rgb(status_color)),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(rgb(TEXT))
                                                    .child(status_label(&run.status)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(MUTED))
                                            .child(run.id.clone()),
                                    )
                            })),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .border_1()
                    .border_color(rgb(BORDER))
                    .rounded_lg()
                    .bg(rgb(PANEL))
                    .shadow_xs()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(rgb(BORDER))
                            .child(
                                div()
                                    .flex()
                                    .gap_1()
                                    .p_1()
                                    .rounded_md()
                                    .bg(rgb(BACKGROUND))
                                    .children(LogStream::ALL.map(|stream| {
                                        let selected = self.log_stream == stream;
                                        div()
                                            .id(SharedString::from(format!(
                                                "stream-{}",
                                                stream.as_str()
                                            )))
                                            .px_3()
                                            .py_1()
                                            .rounded_sm()
                                            .text_xs()
                                            .cursor_pointer()
                                            .bg(if selected {
                                                rgb(PANEL).into()
                                            } else {
                                                hsla(0., 0., 0., 0.)
                                            })
                                            .text_color(if selected {
                                                rgb(TEXT)
                                            } else {
                                                rgb(MUTED)
                                            })
                                            .shadow_sm()
                                            .when(!selected, |this| this.shadow_none())
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.set_log_stream(stream, cx);
                                            }))
                                            .child(stream.label())
                                    })),
                            )
                            .child(icon_button(
                                "refresh-logs",
                                "↻",
                                self.selected_run_id.is_some() && !self.logs_loading,
                                cx.listener(|this, _, _, cx| this.load_logs(cx)),
                            )),
                    )
                    .when_some(self.selected_run().cloned(), |container, run| {
                        container.child(
                            div()
                                .px_4()
                                .py_2()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .border_b_1()
                                .border_color(rgb(BORDER))
                                .child(format!("{} · {}", run.id, run.status)),
                        )
                    })
                    .when(
                        self.logs.as_ref().is_some_and(|logs| logs.truncated),
                        |container| {
                            container.child(
                                div()
                                    .px_4()
                                    .py_2()
                                    .text_xs()
                                    .text_color(rgb(WARNING))
                                    .bg(with_opacity(WARNING, 0.1))
                                    .child("仅显示最近 64 KiB"),
                            )
                        },
                    )
                    .child(
                        div()
                            .id("log-content")
                            .flex_1()
                            .min_h_0()
                            .overflow_scroll()
                            .p_4()
                            .bg(rgb(0x0f172a))
                            .text_color(rgb(0xe2e8f0))
                            .text_sm()
                            .font_family("monospace")
                            .when(self.logs_loading, |container| container.child("加载中…"))
                            .when(
                                !self.logs_loading && self.selected_run_id.is_none(),
                                |container| container.child("选择运行记录以查看日志"),
                            )
                            .when(
                                !self.logs_loading
                                    && self.selected_run_id.is_some()
                                    && self.logs.is_none(),
                                |container| container.child("点击刷新按钮加载日志"),
                            )
                            .when_some(self.logs.clone(), |container, logs| {
                                if logs.text.is_empty() {
                                    container.child("暂无输出")
                                } else {
                                    container.child(logs.text)
                                }
                            }),
                    ),
            )
    }
}

impl Render for QuakerApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border_width = px(1.);
        let radius = if window.is_maximized() || window.is_fullscreen() {
            px(0.)
        } else {
            px(12.)
        };
        // GPUI clips overflow to a rectangle. Round the panels touching the frame as well.
        let inner_radius = (radius - border_width).max(px(0.));
        div()
            .size_full()
            .rounded(radius)
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(rgb(BACKGROUND))
            .text_color(rgb(TEXT))
            .border(border_width)
            .border_color(rgb(BORDER))
            .child(self.render_header(cx).rounded_t(inner_radius))
            .child(self.render_messages(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_sidebar(cx).rounded_bl(inner_radius))
                    .child(self.render_detail(cx)),
            )
    }
}

#[derive(Clone, Copy)]
enum WindowControlKind {
    Minimize,
    Maximize,
    Close,
}

fn window_control_button(
    id: impl Into<ElementId>,
    area: WindowControlArea,
    kind: WindowControlKind,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let (icon, hover_bg, hover_text) = match kind {
        WindowControlKind::Minimize => ("─", with_opacity(MUTED, 0.12), TEXT),
        WindowControlKind::Maximize => ("▢", with_opacity(MUTED, 0.12), TEXT),
        WindowControlKind::Close => ("✕", rgb(DANGER).into(), 0xffffff),
    };

    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(36.))
        .h(px(28.))
        .rounded_lg()
        .text_sm()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(MUTED))
        .cursor_pointer()
        .window_control_area(area)
        .on_click(on_click)
        .hover(move |style| style.bg(hover_bg).text_color(rgb(hover_text)).shadow_sm())
        .child(icon)
}

fn primary_button(
    id: impl Into<ElementId>,
    label: SharedString,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex_none()
        .px_4()
        .py_2()
        .rounded_lg()
        .bg(rgb(ACCENT))
        .text_color(rgb(WHITE))
        .text_sm()
        .font_weight(gpui::FontWeight::MEDIUM)
        .shadow_sm()
        .when(enabled, |container| {
            container
                .cursor_pointer()
                .on_click(on_click)
                .hover(|style| style.bg(with_opacity(ACCENT, 0.85)).shadow_md())
        })
        .when(!enabled, |container| container.opacity(0.5).shadow_none())
        .child(label)
}

fn secondary_button(
    id: impl Into<ElementId>,
    label: SharedString,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex_none()
        .px_4()
        .py_2()
        .rounded_lg()
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(PANEL))
        .text_color(rgb(TEXT))
        .text_sm()
        .when(enabled, |container| {
            container
                .cursor_pointer()
                .on_click(on_click)
                .hover(|style| {
                    style
                        .bg(rgb(BACKGROUND))
                        .border_color(rgb(MUTED))
                        .shadow_sm()
                })
        })
        .when(!enabled, |container| container.opacity(0.5))
        .child(label)
}

fn danger_button(
    id: impl Into<ElementId>,
    label: SharedString,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex_none()
        .px_4()
        .py_2()
        .rounded_lg()
        .bg(rgb(DANGER))
        .text_color(rgb(WHITE))
        .text_sm()
        .font_weight(gpui::FontWeight::MEDIUM)
        .shadow_sm()
        .when(enabled, |container| {
            container
                .cursor_pointer()
                .on_click(on_click)
                .hover(|style| style.bg(with_opacity(DANGER, 0.85)).shadow_md())
        })
        .when(!enabled, |container| container.opacity(0.5).shadow_none())
        .child(label)
}

fn icon_button(
    id: impl Into<ElementId>,
    icon: &'static str,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(28.))
        .h(px(28.))
        .rounded_md()
        .text_lg()
        .text_color(rgb(MUTED))
        .when(enabled, |container| {
            container
                .cursor_pointer()
                .on_click(on_click)
                .hover(|style| style.bg(rgb(BACKGROUND)).text_color(rgb(TEXT)))
        })
        .when(!enabled, |container| container.opacity(0.4))
        .child(icon)
}

fn with_opacity(color: u32, opacity: f32) -> gpui::Hsla {
    let hsla: gpui::Hsla = rgb(color).into();
    hsla.opacity(opacity)
}

fn status_badge(status: Option<&str>, label: String) -> impl IntoElement {
    let (bg, text) = match status {
        Some("running") => (with_opacity(SUCCESS, 0.1), SUCCESS),
        Some("failed") => (with_opacity(DANGER, 0.1), DANGER),
        Some("building" | "starting" | "stopping") => (with_opacity(WARNING, 0.1), WARNING),
        _ => (with_opacity(MUTED, 0.1), MUTED),
    };
    div()
        .px_3()
        .py_1()
        .rounded_full()
        .bg(bg)
        .text_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(text))
        .child(label)
}

fn empty_state(title: &'static str, detail: &'static str) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .items_center()
        .justify_center()
        .p_8()
        .text_center()
        .child(
            div()
                .w(px(48.))
                .h(px(48.))
                .rounded_full()
                .bg(with_opacity(MUTED, 0.1))
                .flex()
                .items_center()
                .justify_center()
                .text_2xl()
                .text_color(rgb(MUTED))
                .child("◇"),
        )
        .child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgb(TEXT))
                .child(title),
        )
        .child(
            div()
                .text_xs()
                .text_color(rgb(MUTED))
                .max_w(px(240.))
                .child(detail),
        )
}

fn project_initials(name: &str) -> String {
    let initials = name
        .chars()
        .filter(|character| character.is_alphanumeric())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    if initials.is_empty() {
        "P".into()
    } else {
        initials
    }
}

fn project_color(id: &str) -> u32 {
    const COLORS: [u32; 6] = [0x3574f0, 0x8465b3, 0x2e8b8b, 0xb36a3c, 0x9d5481, 0x64803c];
    let hash = id.bytes().fold(0usize, |value, byte| {
        value.wrapping_mul(31).wrapping_add(byte as usize)
    });
    COLORS[hash % COLORS.len()]
}

fn status_label(status: &str) -> String {
    match status {
        "building" => "构建中".into(),
        "starting" => "启动中".into(),
        "running" => "运行中".into(),
        "stopping" => "停止中".into(),
        "exited" => "已退出".into(),
        "failed" => "失败".into(),
        "unknown" => "未知".into(),
        other => format!("未知（{other}）"),
    }
}

fn status_indicator_color(status: &str) -> u32 {
    match status {
        "running" => SUCCESS,
        "failed" => DANGER,
        "building" | "starting" | "stopping" => WARNING,
        _ => MUTED,
    }
}
