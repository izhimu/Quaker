use std::collections::HashSet;

use gpui::{
    App, ClickEvent, Context, ElementId, Entity, SharedString, Window, div, prelude::*, px, rgb,
};

use crate::{
    input::TextInput,
    ipc::{Config, IpcClient, IpcError, LogOutput, LogStream, Run},
};

const BACKGROUND: u32 = 0xf4f6fa;
const PANEL: u32 = 0xffffff;
const BORDER: u32 = 0xdfe4ec;
const TEXT: u32 = 0x1f2937;
const MUTED: u32 = 0x667085;
const ACCENT: u32 = 0x3157c8;
const DANGER: u32 = 0xb42318;

#[derive(Clone, Copy)]
enum ButtonTone {
    Primary,
    Secondary,
    Danger,
}

pub struct QuakerApp {
    client: Option<IpcClient>,
    socket_label: String,
    pub import_input: Entity<TextInput>,
    arg_inputs: Vec<Entity<TextInput>>,
    configs: Vec<Config>,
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
        let (client, socket_label, initial_error) = match IpcClient::from_runtime_dir() {
            Ok(client) => {
                let label = client.socket_label();
                (Some(client), label, None)
            }
            Err(error) => (
                None,
                "$XDG_RUNTIME_DIR/quaker/control.sock".into(),
                Some(error),
            ),
        };
        let import_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "",
                "/absolute/path/to/cargo/project（仅导入信任的目录）",
            )
        });
        let mut app = Self {
            client,
            socket_label,
            import_input,
            arg_inputs: Vec::new(),
            configs: Vec::new(),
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
        let task = cx.background_executor().spawn(async move { client.list() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if generation != this.list_generation {
                    return;
                }
                this.list_loading = false;
                match result {
                    Ok(configs) => {
                        this.connected = true;
                        if this.error.as_ref().is_some_and(|error| error.transport) {
                            this.clear_error();
                        }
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

    fn replace_configs(&mut self, configs: Vec<Config>, cx: &mut Context<Self>) {
        self.configs = configs;
        let selection_is_valid = self
            .selected_config_id
            .as_ref()
            .is_some_and(|id| self.configs.iter().any(|config| &config.id == id));
        if !selection_is_valid {
            let next = self.configs.first().map(|config| config.id.clone());
            match next {
                Some(id) => self.select_config(id, cx),
                None => {
                    self.selected_config_id = None;
                    self.arg_inputs.clear();
                    self.runs.clear();
                    self.selected_run_id = None;
                    self.logs = None;
                }
            }
        }
    }

    fn select_config(&mut self, id: String, cx: &mut Context<Self>) {
        if self.selected_config_id.as_deref() == Some(id.as_str()) {
            return;
        }
        self.selected_config_id = Some(id.clone());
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

    fn import_project(&mut self, cx: &mut Context<Self>) {
        let path = self.import_input.read(cx).text();
        if path.trim().is_empty() {
            self.error = Some(IpcError {
                code: "INVALID".into(),
                message: "请输入你信任的本地 Cargo 目录的绝对路径".into(),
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
        let task = cx
            .background_executor()
            .spawn(async move { client.import(path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove("import");
                match result {
                    Ok(imported) => {
                        this.connected = true;
                        this.clear_error();
                        this.notice = Some(format!("本次导入或复用 {} 份配置", imported.len()));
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

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .px_5()
            .py_4()
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Quaker"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("本地 Cargo 启动台 · {}", self.socket_label)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(if self.connected {
                                rgb(0x067647)
                            } else {
                                rgb(MUTED)
                            })
                            .child(if self.connected {
                                "已连接 quakerd"
                            } else {
                                "尚未连接 quakerd"
                            }),
                    )
                    .child(button(
                        "refresh",
                        if self.list_loading {
                            "刷新中…"
                        } else {
                            "刷新 / 重连"
                        }
                        .into(),
                        ButtonTone::Secondary,
                        !self.list_loading,
                        cx.listener(|this, _, _, cx| this.refresh(cx)),
                    )),
            )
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
                        .px_5()
                        .py_3()
                        .bg(rgb(0xfff1f0))
                        .border_b_1()
                        .border_color(rgb(0xfecdca))
                        .child(
                            div()
                                .flex_1()
                                .text_sm()
                                .text_color(rgb(DANGER))
                                .child(format!("{} · {}", error.code, error.message)),
                        )
                        .when(error.transport, |container| {
                            container.child(button(
                                "error-reconnect",
                                "重连".into(),
                                ButtonTone::Secondary,
                                !self.list_loading,
                                cx.listener(|this, _, _, cx| this.refresh(cx)),
                            ))
                        }),
                )
            })
            .when_some(self.notice.clone(), |container, notice| {
                container.child(
                    div()
                        .px_5()
                        .py_2()
                        .bg(rgb(0xeff4ff))
                        .border_b_1()
                        .border_color(rgb(0xd1e0ff))
                        .text_sm()
                        .text_color(rgb(ACCENT))
                        .child(notice),
                )
            })
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(310.))
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(PANEL))
            .border_r_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("导入 Cargo 项目"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("后台会读取清单；只导入你明确信任的本地目录。"),
                    )
                    .child(self.import_input.clone())
                    .child(button(
                        "import-project",
                        if self.pending.contains("import") {
                            "导入中…"
                        } else {
                            "信任并导入目录"
                        }
                        .into(),
                        ButtonTone::Primary,
                        !self.pending.contains("import"),
                        cx.listener(|this, _, _, cx| this.import_project(cx)),
                    )),
            )
            .child(
                div()
                    .px_4()
                    .pt_4()
                    .pb_2()
                    .flex()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("启动配置"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("{} 项", self.configs.len())),
                    ),
            )
            .child(
                div()
                    .id("config-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .pb_3()
                    .when(self.configs.is_empty() && !self.list_loading, |container| {
                        container.child(empty_state(
                            "暂无配置",
                            "导入一个包含可运行 bin 的 Cargo 目录；仅有 lib 时不会产生配置。",
                        ))
                    })
                    .when(self.configs.is_empty() && self.list_loading, |container| {
                        container
                            .child(empty_state("正在读取", "正在向 quakerd 查询真实配置列表。"))
                    })
                    .children(self.configs.iter().map(|config| {
                        let selected =
                            self.selected_config_id.as_deref() == Some(config.id.as_str());
                        let id = config.id.clone();
                        let status = config
                            .current_run
                            .as_ref()
                            .map(|run| status_label(&run.status))
                            .unwrap_or_else(|| "未启动".into());
                        let pending = self.is_pending("start", &config.id)
                            || self.is_pending("stop", &config.id);
                        div()
                            .id(SharedString::from(format!("config-{}", config.id)))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_3()
                            .mb_1()
                            .rounded_md()
                            .border_1()
                            .border_color(if selected { rgb(ACCENT) } else { rgb(PANEL) })
                            .bg(if selected { rgb(0xeef2ff) } else { rgb(PANEL) })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_config(id.clone(), cx);
                            }))
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(config.name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!("{} / {}", config.package, config.bin)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if pending { rgb(ACCENT) } else { rgb(MUTED) })
                                    .child(if pending {
                                        "操作进行中…".into()
                                    } else {
                                        status
                                    }),
                            )
                    })),
            )
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(config) = self.selected_config().cloned() else {
            return div()
                .flex_1()
                .items_center()
                .justify_center()
                .child(empty_state(
                    "尚未选择配置",
                    "从左侧导入并选择一个 Cargo bin，随后编辑参数并启动。",
                ));
        };
        let starting = self.is_pending("start", &config.id);
        let stopping = self.is_pending("stop", &config.id);
        let saving = self.is_pending("configure", &config.id);
        let active_run = config.current_run.clone();
        let status = active_run
            .as_ref()
            .map(|run| status_label(&run.status))
            .unwrap_or_else(|| "未启动".into());

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .p_5()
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
                                    .child(config.name.clone()),
                            )
                            .child(div().text_sm().text_color(rgb(MUTED)).child(format!(
                                "package: {} · bin: {}",
                                config.package, config.bin
                            )))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(config.root.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!("config_id: {}", config.id)),
                            ),
                    )
                    .child(
                        div()
                            .px_3()
                            .py_1()
                            .rounded_full()
                            .bg(rgb(status_color(
                                active_run.as_ref().map(|run| run.status.as_str()),
                            )))
                            .text_sm()
                            .child(status),
                    ),
            )
            .when_some(active_run.clone(), |container, run| {
                container.child(
                    div()
                        .p_3()
                        .rounded_md()
                        .bg(rgb(0xf8fafc))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!("当前 run_id: {}\n{}", run.id, run.detail)),
                )
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button(
                        "start-config",
                        if starting {
                            "构建并启动中…"
                        } else {
                            "构建并启动"
                        }
                        .into(),
                        ButtonTone::Primary,
                        active_run.is_none() && !starting && !stopping,
                        cx.listener(|this, _, _, cx| this.start_selected(cx)),
                    ))
                    .child(button(
                        "stop-config",
                        if stopping {
                            "停止中…"
                        } else {
                            "停止当前实例"
                        }
                        .into(),
                        ButtonTone::Danger,
                        active_run.is_some() && !stopping && !starting,
                        cx.listener(|this, _, _, cx| this.stop_selected(cx)),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child("程序启动参数"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child("每项对应一个 argv 元素；不经过 shell 拆分。"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(button(
                                "add-argument",
                                "添加参数".into(),
                                ButtonTone::Secondary,
                                true,
                                cx.listener(|this, _, _, cx| this.add_argument(cx)),
                            ))
                            .child(button(
                                "save-arguments",
                                if saving {
                                    "保存中…"
                                } else {
                                    "保存参数"
                                }
                                .into(),
                                ButtonTone::Primary,
                                !saving,
                                cx.listener(|this, _, _, cx| this.save_arguments(cx)),
                            )),
                    ),
            )
            .child(
                div()
                    .id("argument-list")
                    .max_h(px(156.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(self.arg_inputs.is_empty(), |container| {
                        container.child(
                            div()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .child("无启动参数。可保持为空，或点击“添加参数”。"),
                        )
                    })
                    .children(self.arg_inputs.iter().enumerate().map(|(index, input)| {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(28.))
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!("{}", index + 1)),
                            )
                            .child(div().flex_1().child(input.clone()))
                            .child(button(
                                SharedString::from(format!("remove-argument-{index}")),
                                "移除".into(),
                                ButtonTone::Secondary,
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
            .gap_3()
            .pt_2()
            .child(
                div()
                    .w(px(300.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .border_1()
                    .border_color(rgb(BORDER))
                    .rounded_md()
                    .bg(rgb(PANEL))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .p_3()
                            .border_b_1()
                            .border_color(rgb(BORDER))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child("历史运行（新到旧）"),
                            )
                            .child(button(
                                "refresh-runs",
                                "刷新".into(),
                                ButtonTone::Secondary,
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
                                container.child(empty_state(
                                    "暂无历史",
                                    "启动或构建失败后，真实运行记录会显示在这里。",
                                ))
                            })
                            .when(self.runs_loading, |container| {
                                container.child(
                                    div()
                                        .p_3()
                                        .text_sm()
                                        .text_color(rgb(MUTED))
                                        .child("读取历史中…"),
                                )
                            })
                            .children(self.runs.iter().map(|run| {
                                let selected =
                                    self.selected_run_id.as_deref() == Some(run.id.as_str());
                                let id = run.id.clone();
                                div()
                                    .id(SharedString::from(format!("run-{}", run.id)))
                                    .p_2()
                                    .mb_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(if selected { rgb(0xeef2ff) } else { rgb(PANEL) })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.select_run(id.clone(), cx);
                                    }))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(status_label(&run.status)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(MUTED))
                                            .child(run.id.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(MUTED))
                                            .child(run.detail.clone()),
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
                    .rounded_md()
                    .bg(rgb(PANEL))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .p_2()
                            .border_b_1()
                            .border_color(rgb(BORDER))
                            .child(div().flex().gap_1().children(LogStream::ALL.map(|stream| {
                                button(
                                    SharedString::from(format!("stream-{}", stream.as_str())),
                                    stream.label().into(),
                                    if self.log_stream == stream {
                                        ButtonTone::Primary
                                    } else {
                                        ButtonTone::Secondary
                                    },
                                    !self.logs_loading,
                                    cx.listener(move |this, _, _, cx| {
                                        this.set_log_stream(stream, cx);
                                    }),
                                )
                            })))
                            .child(button(
                                "refresh-logs",
                                if self.logs_loading {
                                    "读取中…"
                                } else {
                                    "重新读取"
                                }
                                .into(),
                                ButtonTone::Secondary,
                                self.selected_run_id.is_some() && !self.logs_loading,
                                cx.listener(|this, _, _, cx| this.load_logs(cx)),
                            )),
                    )
                    .when_some(self.selected_run().cloned(), |container, run| {
                        container.child(
                            div()
                                .px_3()
                                .py_2()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .border_b_1()
                                .border_color(rgb(BORDER))
                                .child(format!("{} · {} · {}", run.id, run.status, run.detail)),
                        )
                    })
                    .when(
                        self.logs.as_ref().is_some_and(|logs| logs.truncated),
                        |container| {
                            container.child(
                                div()
                                    .px_3()
                                    .py_2()
                                    .text_xs()
                                    .text_color(rgb(0x935f07))
                                    .bg(rgb(0xfffaeb))
                                    .child("后台已截断：仅显示最近 64 KiB。"),
                            )
                        },
                    )
                    .child(
                        div()
                            .id("log-content")
                            .flex_1()
                            .min_h_0()
                            .overflow_scroll()
                            .p_3()
                            .bg(rgb(0x101828))
                            .text_color(rgb(0xe4e7ec))
                            .text_sm()
                            .font_family("monospace")
                            .when(self.logs_loading, |container| {
                                container.child("正在读取日志…")
                            })
                            .when(
                                !self.logs_loading && self.selected_run_id.is_none(),
                                |container| container.child("请选择一条历史运行以读取日志。"),
                            )
                            .when(
                                !self.logs_loading
                                    && self.selected_run_id.is_some()
                                    && self.logs.is_none(),
                                |container| container.child("日志尚未读取；可点击“重新读取”。"),
                            )
                            .when_some(self.logs.clone(), |container, logs| {
                                if logs.text.is_empty() {
                                    container.child("此流暂无输出（后台返回空日志）。")
                                } else {
                                    container.child(logs.text)
                                }
                            }),
                    ),
            )
    }
}

impl Render for QuakerApp {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BACKGROUND))
            .text_color(rgb(TEXT))
            .child(self.render_header(cx))
            .child(self.render_messages(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_sidebar(cx))
                    .child(self.render_detail(cx)),
            )
    }
}

fn button(
    id: impl Into<ElementId>,
    label: SharedString,
    tone: ButtonTone,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let (background, foreground) = match tone {
        ButtonTone::Primary => (ACCENT, 0xffffff),
        ButtonTone::Secondary => (PANEL, TEXT),
        ButtonTone::Danger => (DANGER, 0xffffff),
    };
    div()
        .id(id)
        .flex_none()
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(match tone {
            ButtonTone::Secondary => rgb(BORDER),
            _ => rgb(background),
        })
        .bg(rgb(background))
        .text_color(rgb(foreground))
        .text_sm()
        .when(enabled, |container| {
            container.cursor_pointer().on_click(on_click)
        })
        .when(!enabled, |container| container.opacity(0.45))
        .child(label)
}

fn empty_state(title: &'static str, detail: &'static str) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .items_center()
        .justify_center()
        .p_5()
        .text_center()
        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
        .child(div().text_sm().text_color(rgb(MUTED)).child(detail))
}

fn status_label(status: &str) -> String {
    match status {
        "building" => "构建中".into(),
        "starting" => "启动中".into(),
        "running" => "运行中".into(),
        "stopping" => "停止中".into(),
        "exited" => "已退出".into(),
        "failed" => "失败".into(),
        "unknown" => "状态未知".into(),
        other => format!("未知状态（{other}）"),
    }
}

fn status_color(status: Option<&str>) -> u32 {
    match status {
        Some("running") => 0xd1fadf,
        Some("failed") => 0xfee4e2,
        Some("building" | "starting" | "stopping") => 0xe0e7ff,
        Some("unknown") => 0xfef0c7,
        _ => 0xeaecf0,
    }
}
