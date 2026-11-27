use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::Duration,
};

use gpui::{
    Animation, AnimationExt, App, ClickEvent, ClipboardItem, Context, ElementId, Entity,
    FocusHandle, KeyDownEvent, MouseButton, PathPromptOptions, SharedString, Subscription, Window,
    WindowControlArea, actions, div, ease_in_out, hsla, prelude::*, px, rgb, svg,
};

use crate::{
    input::{InputChanged, TextInput},
    ipc::{Config, Group, IpcClient, IpcError, LogOutput, LogStream, Project, Run, ScanWarning},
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
const MAX_NOTIFICATIONS: usize = 100;

actions!(quaker, [Tab, TabPrev]);

#[derive(Clone, Copy)]
enum NotificationKind {
    Info,
    Error,
}

struct Notification {
    id: u64,
    kind: NotificationKind,
    message: String,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum EditorScope {
    Target,
    Project,
    Type,
}

struct ArgumentDraft {
    inputs: Vec<Entity<TextInput>>,
    inherit: bool,
    dirty: bool,
}

#[derive(Clone, Eq, PartialEq)]
enum TreeItem {
    Group(String),
    Project(String),
    Config(String),
}

pub struct QuakerApp {
    client: Option<IpcClient>,
    configs: Vec<Config>,
    open_config_after_refresh: Option<String>,
    expand_project_after_refresh: Option<String>,
    projects: Vec<Project>,
    groups: Vec<Group>,
    collapsed_groups: HashSet<String>,
    collapsed_projects: HashSet<String>,
    selected_project_id: Option<String>,
    selected_config_id: Option<String>,
    runs: Vec<Run>,
    selected_run_id: Option<String>,
    log_stream: LogStream,
    logs: Option<LogOutput>,
    connected: bool,
    error: Option<IpcError>,
    notifications: Vec<Notification>,
    notifications_open: bool,
    unread_notifications: usize,
    next_notification_id: u64,
    pending: HashSet<String>,
    list_loading: bool,
    list_generation: u64,
    runs_loading: bool,
    logs_loading: bool,
    runs_generation: u64,
    logs_generation: u64,
    editor_scope: EditorScope,
    editor_kind: String,
    scope_settings: HashMap<String, Option<Vec<String>>>,
    drafts: HashMap<String, ArgumentDraft>,
    subscriptions: Vec<Subscription>,
    add_menu_open: bool,
    project_menu: Option<(String, Option<String>)>,
    scan_warnings: Vec<ScanWarning>,
    scan_in_progress: bool,
    warnings_open: bool,
    member_mode: bool,
    member_selected: HashSet<String>,
    member_target_group_id: Option<String>,
    new_group_input: Entity<TextInput>,
    remove_confirmation: Option<(String, String)>,
    tree_focus: FocusHandle,
    tree_cursor: usize,
    locate_run_after_load: Option<(String, String, LogStream)>,
}

impl QuakerApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (client, initial_error) = match IpcClient::from_runtime_dir() {
            Ok(client) => (Some(client), None),
            Err(error) => (None, Some(error)),
        };
        let tree_focus = cx.focus_handle();
        window.focus(&tree_focus);
        let new_group_input = cx.new(|cx| TextInput::new(cx, "", "新项目组名称"));
        let mut app = Self {
            client,
            configs: Vec::new(),
            open_config_after_refresh: None,
            expand_project_after_refresh: None,
            projects: Vec::new(),
            groups: Vec::new(),
            collapsed_groups: HashSet::new(),
            collapsed_projects: HashSet::new(),
            selected_project_id: None,
            selected_config_id: None,
            runs: Vec::new(),
            selected_run_id: None,
            log_stream: LogStream::Build,
            logs: None,
            connected: false,
            error: None,
            notifications: Vec::new(),
            notifications_open: false,
            unread_notifications: 0,
            next_notification_id: 0,
            pending: HashSet::new(),
            list_loading: false,
            list_generation: 0,
            runs_loading: false,
            logs_loading: false,
            runs_generation: 0,
            logs_generation: 0,
            editor_scope: EditorScope::Target,
            editor_kind: "cargo".into(),
            scope_settings: HashMap::new(),
            drafts: HashMap::new(),
            subscriptions: Vec::new(),
            add_menu_open: false,
            project_menu: None,
            scan_warnings: Vec::new(),
            scan_in_progress: false,
            warnings_open: false,
            member_mode: false,
            member_selected: HashSet::new(),
            member_target_group_id: None,
            new_group_input,
            remove_confirmation: None,
            tree_focus,
            tree_cursor: 0,
            locate_run_after_load: None,
        };
        if let Some(error) = initial_error {
            app.set_error(error);
        }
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

    fn push_notification(&mut self, kind: NotificationKind, message: String) {
        self.next_notification_id += 1;
        self.notifications.push(Notification {
            id: self.next_notification_id,
            kind,
            message,
        });
        if self.notifications.len() > MAX_NOTIFICATIONS {
            self.notifications.remove(0);
        }
        if !self.notifications_open {
            self.unread_notifications =
                (self.unread_notifications + 1).min(self.notifications.len());
        }
    }

    fn set_error(&mut self, error: IpcError) {
        if error.transport {
            self.connected = false;
        }
        self.push_notification(
            NotificationKind::Error,
            format!("{} · {}", error.code, error.message),
        );
        self.error = Some(error);
    }

    fn set_notice(&mut self, notice: impl Into<String>) {
        self.push_notification(NotificationKind::Info, notice.into());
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

    fn replace_configs(&mut self, configs: Vec<Config>, cx: &mut Context<Self>) {
        let exited_run = self.selected_config().and_then(|config| {
            let previous = config.current_run.as_ref()?;
            let updated = configs.iter().find(|updated| updated.id == config.id)?;
            (updated.current_run.is_none() && previous.status != "stopping")
                .then(|| (config.id.clone(), previous.id.clone(), LogStream::Stderr))
        });
        self.configs = configs;
        if let Some(id) = self.expand_project_after_refresh.take() {
            self.collapsed_projects.remove(&id);
        }
        if let Some(id) = self.open_config_after_refresh.take()
            && self.configs.iter().any(|config| config.id == id)
        {
            self.select_config(id, cx);
            return;
        }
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
            self.runs.clear();
            self.selected_run_id = None;
            self.logs = None;
            self.runs_generation += 1;
            self.logs_generation += 1;
        }
        if let Some((config_id, run_id, stream)) = exited_run
            && self.selected_config_id.as_deref() == Some(config_id.as_str())
        {
            self.locate_run_after_load = Some((config_id, run_id, stream));
            self.load_runs(cx);
        }
    }

    fn select_project(&mut self, id: String, cx: &mut Context<Self>) {
        if self.member_mode {
            self.toggle_member_project(id, cx);
            return;
        }
        let config_ids = self
            .configs
            .iter()
            .filter(|config| config.project_id == id)
            .map(|config| config.id.clone())
            .collect::<Vec<_>>();
        self.selected_project_id = Some(id.clone());
        if config_ids.len() == 1 {
            self.select_config(config_ids[0].clone(), cx);
            return;
        }
        if !self.collapsed_projects.remove(&id) {
            self.collapsed_projects.insert(id);
        }
        self.selected_config_id = None;
        self.runs.clear();
        self.selected_run_id = None;
        self.logs = None;
        self.runs_generation += 1;
        self.logs_generation += 1;
        cx.notify();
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
        self.runs_generation += 1;
        self.logs_generation += 1;
        if let Some(config) = self.selected_config() {
            self.editor_kind = config.kind.clone();
        }
        self.editor_scope = EditorScope::Target;
        self.ensure_active_editor(cx);
        self.load_runs(cx);
        cx.notify();
    }

    fn tree_items(&self) -> Vec<TreeItem> {
        let mut items = Vec::new();
        for group in &self.groups {
            items.push(TreeItem::Group(group.id.clone()));
            if !self.collapsed_groups.contains(&group.id) {
                for project in &group.projects {
                    items.push(TreeItem::Project(project.id.clone()));
                    if !self.member_mode && !self.collapsed_projects.contains(&project.id) {
                        items.extend(
                            project
                                .targets
                                .iter()
                                .map(|target| TreeItem::Config(target.config_id.clone())),
                        );
                    }
                }
            }
        }
        for project in self.projects.iter().filter(|project| {
            !self
                .groups
                .iter()
                .any(|group| group.projects.iter().any(|member| member.id == project.id))
        }) {
            items.push(TreeItem::Project(project.id.clone()));
            if !self.member_mode && !self.collapsed_projects.contains(&project.id) {
                items.extend(
                    project
                        .targets
                        .iter()
                        .map(|target| TreeItem::Config(target.config_id.clone())),
                );
            }
        }
        items
    }

    fn is_tree_cursor(&self, item: &TreeItem) -> bool {
        self.tree_items().get(self.tree_cursor) == Some(item)
    }

    fn on_tree_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let items = self.tree_items();
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            if self.member_mode {
                self.cancel_member_mode(cx);
            }
            self.add_menu_open = false;
            self.project_menu = None;
            cx.notify();
            return;
        }
        if items.is_empty() {
            return;
        }
        self.tree_cursor = self.tree_cursor.min(items.len() - 1);
        match key {
            "up" => self.tree_cursor = self.tree_cursor.saturating_sub(1),
            "down" => self.tree_cursor = (self.tree_cursor + 1).min(items.len() - 1),
            "left" => match &items[self.tree_cursor] {
                TreeItem::Group(id) => {
                    self.collapsed_groups.insert(id.clone());
                }
                TreeItem::Project(id) => {
                    self.collapsed_projects.insert(id.clone());
                }
                TreeItem::Config(_) => {}
            },
            "right" => match &items[self.tree_cursor] {
                TreeItem::Group(id) => {
                    self.collapsed_groups.remove(id);
                }
                TreeItem::Project(id) => {
                    self.collapsed_projects.remove(id);
                }
                TreeItem::Config(_) => {}
            },
            "space" if self.member_mode => {
                if let TreeItem::Project(id) = &items[self.tree_cursor] {
                    self.toggle_member_project(id.clone(), cx);
                }
            }
            "enter" => match items[self.tree_cursor].clone() {
                TreeItem::Group(id) => {
                    if !self.collapsed_groups.remove(&id) {
                        self.collapsed_groups.insert(id);
                    }
                }
                TreeItem::Project(id) => self.select_project(id, cx),
                TreeItem::Config(id) => self.select_config(id, cx),
            },
            _ => return,
        }
        self.tree_cursor = self
            .tree_cursor
            .min(self.tree_items().len().saturating_sub(1));
        cx.stop_propagation();
        cx.notify();
    }

    fn open_project(&mut self, cx: &mut Context<Self>) {
        self.choose_directory(false, cx);
    }

    fn choose_directory(&mut self, recursive: bool, cx: &mut Context<Self>) {
        if self.pending.contains("directory-picker") || self.pending.contains("import") {
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                if recursive {
                    "扫描项目组"
                } else {
                    "打开项目"
                }
                .into(),
            ),
        });
        self.pending.insert("directory-picker".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = receiver.await;
            this.update(cx, |this, cx| {
                this.pending.remove("directory-picker");
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            if recursive {
                                this.scan_project_group(path, cx);
                            } else {
                                this.import_project(path, cx);
                            }
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => this.set_error(IpcError {
                        code: "FILE_PICKER".into(),
                        message: format!("无法打开系统目录选择器：{error}"),
                        transport: false,
                    }),
                    Err(_) => this.set_error(IpcError {
                        code: "FILE_PICKER".into(),
                        message: "系统目录选择器意外关闭".into(),
                        transport: false,
                    }),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn import_project(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let path = match path.into_os_string().into_string() {
            Ok(path) => path,
            Err(_) => {
                self.set_error(IpcError {
                    code: "INVALID".into(),
                    message: "项目路径需要使用 UTF-8".into(),
                    transport: false,
                });
                return;
            }
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        self.pending.insert("import".into());
        self.clear_error();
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
                        this.open_config_after_refresh = (imported.len() == 1)
                            .then(|| imported.first().map(|config| config.id.clone()))
                            .flatten();
                        this.expand_project_after_refresh =
                            imported.first().map(|config| config.project_id.clone());
                        this.set_notice(if imported.is_empty() {
                            "未找到可启动入口，请改选目录".to_string()
                        } else {
                            format!("本次导入或复用 {} 份配置", imported.len())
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

    fn scan_project_group(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let path = match path.into_os_string().into_string() {
            Ok(path) => path,
            Err(_) => {
                self.set_error(IpcError {
                    code: "INVALID".into(),
                    message: "项目组路径需要使用 UTF-8".into(),
                    transport: false,
                });
                return;
            }
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        self.pending.insert("import".into());
        self.scan_in_progress = true;
        self.clear_error();
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.scan_group(path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove("import");
                this.scan_in_progress = false;
                match result {
                    Ok(group) => {
                        this.connected = true;
                        this.clear_error();
                        this.collapsed_groups.remove(&group.id);
                        this.scan_warnings = group.warnings.clone();
                        this.warnings_open = !this.scan_warnings.is_empty();
                        this.set_notice(format!(
                            "项目组“{}”扫描完成，发现 {} 个项目",
                            group.name,
                            group.projects.len()
                        ));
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

    fn start_member_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.member_mode = true;
        self.tree_focus.focus(window);
        self.member_selected.clear();
        self.member_target_group_id = self.groups.first().map(|group| group.id.clone());
        self.add_menu_open = false;
        cx.notify();
    }

    fn cancel_member_mode(&mut self, cx: &mut Context<Self>) {
        self.member_mode = false;
        self.member_selected.clear();
        self.member_target_group_id = None;
        cx.notify();
    }

    fn toggle_member_project(&mut self, project_id: String, cx: &mut Context<Self>) {
        if !self.member_selected.remove(&project_id) {
            self.member_selected.insert(project_id);
        }
        cx.notify();
    }

    fn submit_members(&mut self, create: bool, cx: &mut Context<Self>) {
        if self.pending.contains("members") || self.member_selected.is_empty() {
            return;
        }
        let project_ids = self.member_selected.iter().cloned().collect::<Vec<_>>();
        let name = self.new_group_input.read(cx).text().trim().to_string();
        let group_id = self.member_target_group_id.clone();
        if create && name.is_empty() {
            self.set_error(IpcError {
                code: "INVALID".into(),
                message: "请输入新项目组名称".into(),
                transport: false,
            });
            return;
        }
        if !create && group_id.is_none() {
            self.set_error(IpcError {
                code: "INVALID".into(),
                message: "请选择要加入的项目组".into(),
                transport: false,
            });
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.pending.insert("members".into());
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            if create {
                client.create_group(name, project_ids)
            } else {
                client.add_to_group(group_id.unwrap(), project_ids)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove("members");
                match result {
                    Ok(group) => {
                        this.connected = true;
                        this.member_mode = false;
                        this.member_selected.clear();
                        this.member_target_group_id = None;
                        this.collapsed_groups.remove(&group.id);
                        this.set_notice(format!("已加入项目组“{}”", group.name));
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

    fn remove_member(&mut self, cx: &mut Context<Self>) {
        let Some((group_id, project_id)) = self.remove_confirmation.clone() else {
            return;
        };
        if self.pending.contains("members") {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.pending.insert("members".into());
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { client.remove_from_group(group_id, vec![project_id]) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove("members");
                this.remove_confirmation = None;
                match result {
                    Ok(group) => {
                        this.connected = true;
                        this.set_notice(format!("已从“{}”移出项目", group.name));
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

    fn active_editor_key(&self) -> Option<String> {
        match self.editor_scope {
            EditorScope::Target => Some(format!("target:{}", self.selected_config_id.as_ref()?)),
            EditorScope::Project => Some(format!("project:{}", self.selected_project_id.as_ref()?)),
            EditorScope::Type => Some(format!("type:{}", self.editor_kind)),
        }
    }

    fn new_argument_input(
        &mut self,
        key: &str,
        value: &str,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let input = cx.new(|cx| TextInput::new(cx, value, "参数（可为空）"));
        let key = key.to_string();
        self.subscriptions
            .push(cx.subscribe(&input, move |this, _, _: &InputChanged, cx| {
                if let Some(draft) = this.drafts.get_mut(&key) {
                    draft.dirty = true;
                    cx.notify();
                }
            }));
        input
    }

    fn create_draft(&mut self, key: String, args: Option<Vec<String>>, cx: &mut Context<Self>) {
        if self.drafts.contains_key(&key) {
            return;
        }
        let inherit = args.is_none() && !key.starts_with("type:");
        let values = args.unwrap_or_default();
        let inputs = values
            .iter()
            .map(|value| self.new_argument_input(&key, value, cx))
            .collect();
        self.drafts.insert(
            key,
            ArgumentDraft {
                inputs,
                inherit,
                dirty: false,
            },
        );
    }

    fn ensure_active_editor(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.active_editor_key() else {
            return;
        };
        if self.editor_scope == EditorScope::Target {
            let Some(config) = self.selected_config() else {
                return;
            };
            let args = (config.args_source == "target").then(|| config.args.clone());
            self.scope_settings.insert(key.clone(), args.clone());
            self.create_draft(key, args, cx);
            return;
        }
        if let Some(args) = self.scope_settings.get(&key).cloned() {
            self.create_draft(key, args, cx);
            return;
        }
        if self.pending.contains(&format!("settings:{key}")) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.pending.insert(format!("settings:{key}"));
        let task = if self.editor_scope == EditorScope::Project {
            let project_id = self.selected_project_id.clone().unwrap();
            cx.background_executor().spawn(async move {
                client
                    .project_settings(project_id)
                    .map(|settings| settings.args)
            })
        } else {
            let kind = self.editor_kind.clone();
            cx.background_executor().spawn(async move {
                client
                    .type_settings(kind)
                    .map(|settings| settings.args.into())
            })
        };
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove(&format!("settings:{key}"));
                match result {
                    Ok(args) => {
                        this.connected = true;
                        this.scope_settings.insert(key.clone(), args.clone());
                        this.create_draft(key, args, cx);
                    }
                    Err(error) => this.set_error(error),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_editor_scope(&mut self, scope: EditorScope, cx: &mut Context<Self>) {
        self.editor_scope = scope;
        self.ensure_active_editor(cx);
        cx.notify();
    }

    fn set_editor_kind(&mut self, kind: String, cx: &mut Context<Self>) {
        self.editor_kind = kind;
        self.ensure_active_editor(cx);
        cx.notify();
    }

    fn active_draft_dirty(&self) -> bool {
        self.active_editor_key()
            .and_then(|key| self.drafts.get(&key))
            .is_some_and(|draft| draft.dirty)
    }

    fn add_argument(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.active_editor_key() else {
            return;
        };
        let input = self.new_argument_input(&key, "", cx);
        if let Some(draft) = self.drafts.get_mut(&key) {
            draft.inherit = false;
            draft.inputs.push(input);
            draft.dirty = true;
        }
        cx.notify();
    }

    fn remove_argument(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(key) = self.active_editor_key() else {
            return;
        };
        if let Some(draft) = self.drafts.get_mut(&key)
            && index < draft.inputs.len()
        {
            draft.inputs.remove(index);
            draft.dirty = true;
            cx.notify();
        }
    }

    fn toggle_inheritance(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.active_editor_key() else {
            return;
        };
        let inherit = self.drafts.get(&key).is_some_and(|draft| draft.inherit);
        if inherit {
            let values = self
                .selected_config()
                .map(|config| config.args.clone())
                .unwrap_or_default();
            let inputs = values
                .iter()
                .map(|value| self.new_argument_input(&key, value, cx))
                .collect();
            if let Some(draft) = self.drafts.get_mut(&key) {
                draft.inputs = inputs;
                draft.inherit = false;
                draft.dirty = true;
            }
        } else if let Some(draft) = self.drafts.get_mut(&key) {
            draft.inputs.clear();
            draft.inherit = true;
            draft.dirty = true;
        }
        cx.notify();
    }

    fn discard_active_draft(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.active_editor_key() {
            self.drafts.remove(&key);
            self.ensure_active_editor(cx);
        }
        cx.notify();
    }

    fn save_arguments(&mut self, start_after: bool, cx: &mut Context<Self>) {
        let Some(key) = self.active_editor_key() else {
            return;
        };
        if self.pending.contains(&format!("configure:{key}")) {
            return;
        }
        let Some(config_id) = self.selected_config_id.clone() else {
            return;
        };
        let start_config_id = config_id.clone();
        let Some(draft) = self.drafts.get(&key) else {
            return;
        };
        let args = if draft.inherit {
            None
        } else {
            Some(
                draft
                    .inputs
                    .iter()
                    .map(|input| input.read(cx).text())
                    .collect::<Vec<_>>(),
            )
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        let scope = self.editor_scope;
        let project_id = self.selected_project_id.clone().unwrap();
        let kind = self.editor_kind.clone();
        let operation_key = format!("configure:{key}");
        self.pending.insert(operation_key.clone());
        self.clear_error();
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            match scope {
                EditorScope::Target => client
                    .configure(config_id, args.clone())
                    .map(|config| (key, args, Some(config))),
                EditorScope::Project => client
                    .project_configure(project_id, args.clone())
                    .map(|_| (key, args, None)),
                EditorScope::Type => client
                    .type_configure(kind, args.clone().unwrap_or_default())
                    .map(|_| (key, args, None)),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.pending.remove(&operation_key);
                match result {
                    Ok((key, args, config)) => {
                        this.connected = true;
                        this.clear_error();
                        this.scope_settings.insert(key.clone(), args);
                        if let Some(config) = config {
                            this.update_config(config);
                        }
                        if let Some(draft) = this.drafts.get_mut(&key) {
                            draft.dirty = false;
                        }
                        this.set_notice(match scope {
                            EditorScope::Target => "入口参数已保存，将在下次启动时生效",
                            EditorScope::Project => {
                                "项目参数已保存，继承它的入口将在下次启动时使用"
                            }
                            EditorScope::Type => {
                                "类型默认参数已保存，继承它的入口将在下次启动时使用"
                            }
                        });
                        if start_after {
                            this.start_config(start_config_id, cx);
                        }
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
        if self.active_draft_dirty() {
            self.save_arguments(true, cx);
            return;
        }
        if let Some(config_id) = self.selected_config_id.clone() {
            self.start_config(config_id, cx);
        }
    }

    fn start_config(&mut self, config_id: String, cx: &mut Context<Self>) {
        if !self.connected {
            return;
        }
        let Some(config) = self
            .configs
            .iter()
            .find(|config| config.id == config_id)
            .cloned()
        else {
            return;
        };
        if config.current_run.is_some() || self.is_pending("start", &config.id) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let operation_key = Self::operation_key("start", &config.id);
        let operation_config_id = config.id.clone();
        self.pending.insert(operation_key.clone());
        self.clear_error();
        self.set_notice(format!(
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
                        this.set_notice(format!("启动完成：{} · {}", run.id, run.status));
                        this.refresh(cx);
                        this.load_runs(cx);
                    }
                    Err(error) => {
                        let should_reload_runs = error.code == "BUILD_FAILED";
                        this.set_error(error);
                        if should_reload_runs {
                            this.locate_run_after_load = Some((
                                operation_config_id.clone(),
                                String::new(),
                                LogStream::Build,
                            ));
                        }
                        this.refresh(cx);
                        if should_reload_runs
                            && this.selected_config_id.as_deref()
                                == Some(operation_config_id.as_str())
                        {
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
        if !self.connected {
            return;
        }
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
        self.set_notice(format!("正在停止 {}（{}）", config.name, run.id));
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
                        this.set_notice(format!("停止完成：{} · {}", run.id, run.status));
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
                        if let Some((config_id, run_id, stream)) =
                            this.locate_run_after_load.clone()
                            && this.selected_config_id.as_deref() == Some(config_id.as_str())
                        {
                            let located = this
                                .runs
                                .iter()
                                .find(|run| run_id.is_empty() || run.id == run_id)
                                .map(|run| run.id.clone());
                            if let Some(located) = located {
                                this.locate_run_after_load = None;
                                this.selected_run_id = Some(located);
                                this.log_stream = stream;
                                this.logs = None;
                                this.load_logs(cx);
                            }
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
                    .child(self.render_notification_button(cx))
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

    fn render_notification_button(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let unread = self.unread_notifications;
        let icon_color = if self.notifications_open { TEXT } else { MUTED };
        div()
            .id("notifications-toggle")
            .tab_index(0)
            .focus(|style| style.border_1().border_color(rgb(ACCENT)))
            .h(px(28.))
            .w(if unread > 0 { px(48.) } else { px(28.) })
            .flex()
            .items_center()
            .justify_center()
            .gap_1()
            .rounded_md()
            .cursor_pointer()
            .text_color(rgb(icon_color))
            .bg(if self.notifications_open {
                with_opacity(ACCENT, 0.2)
            } else {
                hsla(0., 0., 0., 0.)
            })
            .hover(|style| style.bg(with_opacity(MUTED, 0.1)).text_color(rgb(TEXT)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.notifications_open = !this.notifications_open;
                if this.notifications_open {
                    this.unread_notifications = 0;
                }
                cx.notify();
            }))
            .child(
                svg()
                    .path("icons/bell.svg")
                    .w(px(16.))
                    .h(px(16.))
                    .text_color(rgb(icon_color)),
            )
            .when(unread > 0, |container| {
                container.child(
                    div()
                        .min_w(px(16.))
                        .h(px(16.))
                        .px_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(rgb(DANGER))
                        .text_xs()
                        .text_color(rgb(WHITE))
                        .child(unread.to_string()),
                )
            })
    }

    fn render_notifications(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id("notification-card")
            .absolute()
            .top(px(52.))
            .right(px(12.))
            .w(px(420.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded_lg()
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL))
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .p_3()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child("通知记录"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!("{} 条", self.notifications.len())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(secondary_button(
                                "clear-notifications",
                                "清空".into(),
                                !self.notifications.is_empty(),
                                cx.listener(|this, _, _, cx| {
                                    this.notifications.clear();
                                    this.unread_notifications = 0;
                                    cx.notify();
                                }),
                            ))
                            .child(icon_button(
                                "close-notifications",
                                "×",
                                true,
                                cx.listener(|this, _, _, cx| {
                                    this.notifications_open = false;
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .id("notification-list")
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .p_2()
                    .when(self.notifications.is_empty(), |container| {
                        container.child(
                            div()
                                .p_6()
                                .text_center()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .child("暂无通知"),
                        )
                    })
                    .children(self.notifications.iter().rev().map(|notification| {
                        let color = match notification.kind {
                            NotificationKind::Info => ACCENT,
                            NotificationKind::Error => DANGER,
                        };
                        let icon = match notification.kind {
                            NotificationKind::Info => "i",
                            NotificationKind::Error => "!",
                        };
                        div()
                            .id(("notification", notification.id))
                            .flex()
                            .items_start()
                            .gap_3()
                            .p_3()
                            .mb_1()
                            .rounded_md()
                            .bg(rgb(SURFACE))
                            .child(
                                div()
                                    .w(px(20.))
                                    .h(px(20.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .bg(with_opacity(color, 0.15))
                                    .text_sm()
                                    .text_color(rgb(color))
                                    .child(icon),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .py_0p5()
                                    .text_sm()
                                    .text_color(rgb(TEXT))
                                    .child(notification.message.clone()),
                            )
                    })),
            )
            .when(
                self.error.as_ref().is_some_and(|error| error.transport),
                |container| {
                    container.child(div().p_3().border_t_1().border_color(rgb(BORDER)).child(
                        secondary_button(
                            "notification-reconnect",
                            "重连".into(),
                            !self.list_loading,
                            cx.listener(|this, _, _, cx| this.refresh(cx)),
                        ),
                    ))
                },
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let importing =
            self.pending.contains("import") || self.pending.contains("directory-picker");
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
                            .child("项目"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(format!("{} 个项目", self.projects.len())),
                            )
                            .child(icon_button(
                                "project-actions",
                                "+",
                                !importing,
                                cx.listener(|this, _, _, cx| {
                                    this.add_menu_open = !this.add_menu_open;
                                    this.project_menu = None;
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .when(self.scan_in_progress, |container| {
                container.child(
                    div()
                        .px_4()
                        .py_2()
                        .text_xs()
                        .text_color(rgb(ACCENT))
                        .child("正在扫描项目组…"),
                )
            })
            .when(!self.scan_warnings.is_empty(), |container| {
                container.child(self.render_scan_warnings(cx))
            })
            .child(
                div()
                    .id("project-list")
                    .track_focus(&self.tree_focus)
                    .on_key_down(cx.listener(Self::on_tree_key))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .focus(|style| style.border_1().border_color(rgb(ACCENT)))
                    .when(
                        self.projects.is_empty() && self.groups.is_empty() && !self.list_loading,
                        |container| {
                            container.child(empty_state(
                                "暂无项目",
                                "使用右侧“打开项目”按钮选择本地目录。",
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
                            .map(|project| self.render_project(project, None, cx)),
                    ),
            )
            .when(self.member_mode, |container| {
                container.child(self.render_member_panel(cx))
            })
    }

    fn render_scan_warnings(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .p_2()
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .id("toggle-scan-warnings")
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .cursor_pointer()
                    .text_xs()
                    .text_color(rgb(WARNING))
                    .hover(|style| style.bg(with_opacity(WARNING, 0.1)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.warnings_open = !this.warnings_open;
                        cx.notify();
                    }))
                    .child(if self.warnings_open { "⌄" } else { "›" })
                    .child(format!("扫描警告（{}）", self.scan_warnings.len())),
            )
            .when(self.warnings_open, |container| {
                container.children(self.scan_warnings.iter().map(|warning| {
                    div()
                        .p_2()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(format!("{} · {}", warning.path, warning.message))
                }))
            })
    }

    fn render_member_panel(&self, cx: &mut Context<Self>) -> gpui::Div {
        let pending = self.pending.contains("members");
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .border_t_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SURFACE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(format!("已选 {} 个", self.member_selected.len())),
                    )
                    .child(secondary_button(
                        "cancel-members",
                        "取消".into(),
                        !pending,
                        cx.listener(|this, _, _, cx| this.cancel_member_mode(cx)),
                    )),
            )
            .child(
                div()
                    .id("member-group-list")
                    .max_h(px(112.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(self.groups.iter().map(|group| {
                        let selected = self.member_target_group_id.as_deref() == Some(&group.id);
                        let id = group.id.clone();
                        div()
                            .id(SharedString::from(format!("member-group-{}", group.id)))
                            .p_2()
                            .rounded_md()
                            .cursor_pointer()
                            .text_xs()
                            .bg(if selected {
                                with_opacity(ACCENT, 0.2)
                            } else {
                                hsla(0., 0., 0., 0.)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.member_target_group_id = Some(id.clone());
                                cx.notify();
                            }))
                            .child(group.name.clone())
                    })),
            )
            .child(secondary_button(
                "add-selected-to-group",
                "加入项目组".into(),
                !pending
                    && !self.member_selected.is_empty()
                    && self.member_target_group_id.is_some(),
                cx.listener(|this, _, _, cx| this.submit_members(false, cx)),
            ))
            .child(self.new_group_input.clone())
            .child(primary_button(
                "create-group-with-members",
                "新建并加入".into(),
                !pending && !self.member_selected.is_empty(),
                cx.listener(|this, _, _, cx| this.submit_members(true, cx)),
            ))
    }

    fn render_group(&self, group: &Group, cx: &mut Context<Self>) -> gpui::Div {
        let collapsed = self.collapsed_groups.contains(&group.id);
        let cursor = self.is_tree_cursor(&TreeItem::Group(group.id.clone()));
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
                    .border_1()
                    .border_color(if cursor {
                        rgb(ACCENT).into()
                    } else {
                        hsla(0., 0., 0., 0.)
                    })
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
                        .map(|project| self.render_project(project, Some(&group.id), cx)),
                )
            })
    }

    fn render_project(
        &self,
        project: &Project,
        group_id: Option<&String>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let selected = self.selected_project_id.as_deref() == Some(project.id.as_str());
        let project_id = project.id.clone();
        let color = project_color(&project.id);
        let collapsed = self.collapsed_projects.contains(&project.id);
        let cursor = self.is_tree_cursor(&TreeItem::Project(project.id.clone()));
        let checked = self.member_selected.contains(&project.id);
        let already_joined = self
            .member_target_group_id
            .as_ref()
            .is_some_and(|group_id| {
                self.groups.iter().any(|group| {
                    &group.id == group_id
                        && group.projects.iter().any(|member| member.id == project.id)
                })
            });
        let menu_group_id = group_id.cloned();
        let menu_project_id = project.id.clone();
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
                    .border_1()
                    .border_color(if selected || cursor {
                        rgb(ACCENT).into()
                    } else {
                        hsla(0., 0., 0., 0.)
                    })
                    .bg(if selected {
                        with_opacity(ACCENT, 0.2)
                    } else {
                        hsla(0., 0., 0., 0.)
                    })
                    .hover(|style| style.bg(with_opacity(MUTED, 0.1)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_project(project_id.clone(), cx);
                    }))
                    .when(self.member_mode, |container| {
                        container.child(
                            div()
                                .w(px(20.))
                                .text_sm()
                                .text_color(if checked { rgb(ACCENT) } else { rgb(MUTED) })
                                .child(if checked { "■" } else { "□" }),
                        )
                    })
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
                            .flex_1()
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
                            .child(div().text_xs().text_color(rgb(MUTED)).child(
                                if already_joined {
                                    format!("{} · 已加入", project.kind)
                                } else {
                                    format!("{} · {}", project.kind, project.path)
                                },
                            )),
                    )
                    .when(!self.member_mode, |container| {
                        container.child(icon_button(
                            SharedString::from(format!("project-menu-{}", project.id)),
                            "⋯",
                            true,
                            cx.listener(move |this, _, _, cx| {
                                this.project_menu =
                                    Some((menu_project_id.clone(), menu_group_id.clone()));
                                this.add_menu_open = false;
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        ))
                    }),
            )
            .when(!collapsed && !self.member_mode, |container| {
                container.children(project.targets.iter().filter_map(|target| {
                    let config = self
                        .configs
                        .iter()
                        .find(|config| config.id == target.config_id)?;
                    let selected = self.selected_config_id.as_deref() == Some(config.id.as_str());
                    let cursor = self.is_tree_cursor(&TreeItem::Config(config.id.clone()));
                    let id = config.id.clone();
                    let status_color = config
                        .current_run
                        .as_ref()
                        .map(|run| status_indicator_color(&run.status))
                        .unwrap_or(MUTED);
                    let status = if !self.connected && config.current_run.is_some() {
                        "待确认".to_string()
                    } else {
                        config
                            .current_run
                            .as_ref()
                            .map(|run| status_label(&run.status))
                            .unwrap_or_else(|| "未启动".into())
                    };
                    Some(
                        div()
                            .id(SharedString::from(format!("config-{}", config.id)))
                            .ml(px(38.))
                            .mr_2()
                            .min_h(px(28.))
                            .pl_3()
                            .pr_2()
                            .py_1()
                            .flex()
                            .items_center()
                            .gap_2()
                            .rounded_sm()
                            .cursor_pointer()
                            .border_1()
                            .border_color(if selected || cursor {
                                rgb(ACCENT).into()
                            } else {
                                hsla(0., 0., 0., 0.)
                            })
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
                                    .flex_1()
                                    .text_xs()
                                    .text_color(if selected { rgb(TEXT) } else { rgb(MUTED) })
                                    .child(target.name.clone()),
                            )
                            .child(
                                div()
                                    .w(px(6.))
                                    .h(px(6.))
                                    .rounded_full()
                                    .bg(rgb(status_color)),
                            )
                            .child(div().text_xs().text_color(rgb(status_color)).child(status)),
                    )
                }))
            })
    }

    fn render_add_menu(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id("add-menu")
            .absolute()
            .left(px(240.))
            .top(px(52.))
            .w(px(220.))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL))
            .shadow_lg()
            .child(menu_item(
                "menu-open-project",
                "打开项目",
                cx.listener(|this, _, _, cx| {
                    this.add_menu_open = false;
                    this.open_project(cx);
                }),
            ))
            .child(menu_item(
                "menu-scan-group",
                "扫描项目组",
                cx.listener(|this, _, _, cx| {
                    this.add_menu_open = false;
                    this.choose_directory(true, cx);
                }),
            ))
            .child(menu_item(
                "menu-manage-members",
                "管理成员",
                cx.listener(|this, _, window, cx| {
                    this.start_member_mode(window, cx);
                }),
            ))
    }

    fn render_project_menu(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let (project_id, group_id) = self.project_menu.clone().unwrap();
        let project = self
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .cloned()
            .unwrap();
        let path = project.path.clone();
        div()
            .id("project-menu")
            .absolute()
            .left(px(240.))
            .top(px(140.))
            .w(px(300.))
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL))
            .shadow_lg()
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(project.name.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .font_family("monospace")
                    .text_color(rgb(MUTED))
                    .child(project.path.clone()),
            )
            .child(menu_item(
                "copy-project-path",
                "复制源码路径",
                cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                    this.project_menu = None;
                    this.set_notice("源码路径已复制");
                    cx.notify();
                }),
            ))
            .when_some(group_id, |container, group_id| {
                container.child(menu_item(
                    "remove-project-from-group",
                    "移出此组",
                    cx.listener(move |this, _, _, cx| {
                        this.remove_confirmation = Some((group_id.clone(), project_id.clone()));
                        this.project_menu = None;
                        cx.notify();
                    }),
                ))
            })
    }

    fn render_remove_confirmation(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let (group_id, project_id) = self.remove_confirmation.clone().unwrap();
        let group_name = self
            .groups
            .iter()
            .find(|group| group.id == group_id)
            .map(|group| group.name.clone())
            .unwrap_or_default();
        let project_name = self
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .map(|project| project.name.clone())
            .unwrap_or_default();
        div()
            .id("remove-member-confirmation")
            .absolute()
            .right(px(80.))
            .top(px(180.))
            .w(px(360.))
            .flex()
            .flex_col()
            .gap_4()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(PANEL))
            .shadow_lg()
            .child(
                div()
                    .text_base()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("移出项目组"),
            )
            .child(div().text_sm().text_color(rgb(MUTED)).child(format!(
                "将“{project_name}”从“{group_name}”移出。源码、配置和运行历史会保留。"
            )))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(secondary_button(
                        "cancel-remove-member",
                        "取消".into(),
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.remove_confirmation = None;
                            cx.notify();
                        }),
                    ))
                    .child(danger_button(
                        "confirm-remove-member",
                        "移出此组".into(),
                        true,
                        cx.listener(|this, _, _, cx| {
                            this.remove_member(cx);
                        }),
                    )),
            )
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(config) = self.selected_config().cloned() else {
            let opening =
                self.pending.contains("directory-picker") || self.pending.contains("import");
            return div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(BACKGROUND))
                .child(primary_button(
                    "open-project",
                    if opening {
                        "打开中…"
                    } else {
                        "打开项目"
                    }
                    .into(),
                    !opening,
                    cx.listener(|this, _, _, cx| this.open_project(cx)),
                ));
        };
        let starting = self.is_pending("start", &config.id);
        let stopping = self.is_pending("stop", &config.id);
        let editor_key = self.active_editor_key();
        let saving = editor_key
            .as_ref()
            .is_some_and(|key| self.pending.contains(&format!("configure:{key}")));
        let draft = editor_key.as_ref().and_then(|key| self.drafts.get(key));
        let draft_dirty = draft.is_some_and(|draft| draft.dirty);
        let active_run = config.current_run.clone();
        let status = if !self.connected && active_run.is_some() {
            "待确认".into()
        } else {
            active_run
                .as_ref()
                .map(|run| status_label(&run.status))
                .unwrap_or_else(|| "未启动".into())
        };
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
                        } else if draft_dirty {
                            "保存并启动"
                        } else {
                            "启动"
                        }
                        .into(),
                        self.connected && active_run.is_none() && !starting && !stopping && !saving,
                        cx.listener(|this, _, _, cx| this.start_selected(cx)),
                    ))
                    .child(danger_button(
                        "stop-config",
                        if stopping { "停止中…" } else { "停止" }.into(),
                        self.connected
                            && active_run
                                .as_ref()
                                .is_some_and(|run| run.status != "unknown")
                            && !stopping
                            && !starting,
                        cx.listener(|this, _, _, cx| this.stop_selected(cx)),
                    )),
            )
            .child(self.render_argument_editor(cx))
            .child(self.render_history_and_logs(cx))
    }

    fn render_argument_editor(&self, cx: &mut Context<Self>) -> gpui::Div {
        let editor_key = self.active_editor_key();
        let saving = editor_key
            .as_ref()
            .is_some_and(|key| self.pending.contains(&format!("configure:{key}")));
        let loading = editor_key
            .as_ref()
            .is_some_and(|key| self.pending.contains(&format!("settings:{key}")));
        let draft = editor_key.as_ref().and_then(|key| self.drafts.get(key));
        let inputs = draft.map(|draft| draft.inputs.clone()).unwrap_or_default();
        let inherit = draft.is_some_and(|draft| draft.inherit);
        let dirty = draft.is_some_and(|draft| draft.dirty);
        let config = self.selected_config().unwrap();
        let source = match config.args_source.as_str() {
            "target" => "自定义入口",
            "project" => "继承项目",
            "type" => "继承类型默认",
            _ => "内置默认",
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_4()
            .border_t_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child("启动参数"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if dirty { rgb(WARNING) } else { rgb(MUTED) })
                                    .child(if dirty { "未保存" } else { "已保存" }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(choice_button(
                                "scope-type",
                                "类型默认",
                                self.editor_scope == EditorScope::Type,
                                true,
                                cx.listener(|this, _, _, cx| {
                                    this.set_editor_scope(EditorScope::Type, cx)
                                }),
                            ))
                            .child(choice_button(
                                "scope-project",
                                "项目",
                                self.editor_scope == EditorScope::Project,
                                true,
                                cx.listener(|this, _, _, cx| {
                                    this.set_editor_scope(EditorScope::Project, cx)
                                }),
                            ))
                            .child(choice_button(
                                "scope-target",
                                "启动入口",
                                self.editor_scope == EditorScope::Target,
                                true,
                                cx.listener(|this, _, _, cx| {
                                    this.set_editor_scope(EditorScope::Target, cx)
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(format!("来源：{source} · 每项对应一个 argv 元素")),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .when(dirty, |container| {
                                container.child(secondary_button(
                                    "discard-arguments",
                                    "放弃草稿".into(),
                                    !saving,
                                    cx.listener(|this, _, _, cx| this.discard_active_draft(cx)),
                                ))
                            })
                            .when(
                                self.editor_scope != EditorScope::Type && draft.is_some(),
                                |container| {
                                    container.child(secondary_button(
                                        "toggle-inheritance",
                                        if inherit { "自定义" } else { "恢复继承" }.into(),
                                        !saving,
                                        cx.listener(|this, _, _, cx| this.toggle_inheritance(cx)),
                                    ))
                                },
                            )
                            .child(secondary_button(
                                "add-argument",
                                "添加".into(),
                                !saving && draft.is_some() && !inherit,
                                cx.listener(|this, _, _, cx| this.add_argument(cx)),
                            ))
                            .child(primary_button(
                                "save-arguments",
                                if saving { "保存中…" } else { "保存" }.into(),
                                !saving && draft.is_some(),
                                cx.listener(|this, _, _, cx| this.save_arguments(false, cx)),
                            )),
                    ),
            )
            .when(self.editor_scope == EditorScope::Type, |container| {
                container.child(
                    div()
                        .flex()
                        .gap_1()
                        .children(["maven", "cargo", "node"].map(|kind| {
                            choice_button(
                                SharedString::from(format!("argument-kind-{kind}")),
                                kind,
                                self.editor_kind == kind,
                                true,
                                cx.listener(move |this, _, _, cx| {
                                    this.set_editor_kind(kind.into(), cx)
                                }),
                            )
                        })),
                )
            })
            .when(
                config.kind == "maven" && config.args_source == "default",
                |container| {
                    container.child(
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child("启动时读取已有 JDock 应用参数；JVM 参数与应用参数分别处理。"),
                    )
                },
            )
            .when(loading, |container| {
                container.child(
                    div()
                        .text_sm()
                        .text_color(rgb(MUTED))
                        .child("正在读取参数…"),
                )
            })
            .when(inherit && !loading, |container| {
                container.child(
                    div()
                        .id("inherited-arguments")
                        .max_h(px(140.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(MUTED))
                                .child("当前继承上层；最终采用参数："),
                        )
                        .when(config.args.is_empty(), |container| {
                            container.child(div().text_sm().text_color(rgb(MUTED)).child("无参数"))
                        })
                        .children(config.args.iter().enumerate().map(|(index, arg)| {
                            div()
                                .text_sm()
                                .font_family("monospace")
                                .text_color(rgb(TEXT))
                                .child(format!("{}  {}", index + 1, arg))
                        })),
                )
            })
            .when(!inherit && !loading, |container| {
                container.child(
                    div()
                        .id("argument-list")
                        .max_h(px(140.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .when(inputs.is_empty() && draft.is_some(), |container| {
                            container.child(
                                div()
                                    .py_3()
                                    .text_sm()
                                    .text_color(rgb(MUTED))
                                    .child("自定义为空（0 个参数）"),
                            )
                        })
                        .children(inputs.iter().enumerate().map(|(index, input)| {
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
            })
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
                                    .tab_index(0)
                                    .focus(|style| style.border_1().border_color(rgb(ACCENT)))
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
                                            .tab_index(0)
                                            .focus(|style| {
                                                style.border_1().border_color(rgb(ACCENT))
                                            })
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
                                .child(format!(
                                    "{} · {} · {}",
                                    run.id,
                                    status_label(&run.status),
                                    run.detail
                                )),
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
                                    .child("仅显示末尾 64 KiB"),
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
                                    container.child("此流暂无输出")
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
            .track_focus(&self.tree_focus)
            .on_action(cx.listener(|_, _: &Tab, window, _| window.focus_next()))
            .on_action(cx.listener(|_, _: &TabPrev, window, _| window.focus_prev()))
            .rounded(radius)
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(rgb(BACKGROUND))
            .text_color(rgb(TEXT))
            .border(border_width)
            .border_color(rgb(BORDER))
            .child(self.render_header(cx).rounded_t(inner_radius))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_sidebar(cx).rounded_bl(inner_radius))
                    .child(self.render_detail(cx)),
            )
            .when(self.add_menu_open, |container| {
                container.child(self.render_add_menu(cx))
            })
            .when(self.project_menu.is_some(), |container| {
                container.child(self.render_project_menu(cx))
            })
            .when(self.remove_confirmation.is_some(), |container| {
                container.child(self.render_remove_confirmation(cx))
            })
            .when(self.notifications_open, |container| {
                container.child(self.render_notifications(cx))
            })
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

fn menu_item(
    id: impl Into<ElementId>,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .w_full()
        .p_2()
        .rounded_md()
        .cursor_pointer()
        .text_sm()
        .text_color(rgb(TEXT))
        .tab_index(0)
        .focus(|style| style.border_1().border_color(rgb(ACCENT)))
        .hover(|style| style.bg(with_opacity(MUTED, 0.1)))
        .on_click(on_click)
        .child(label)
}

fn choice_button(
    id: impl Into<ElementId>,
    label: &'static str,
    selected: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded_md()
        .text_xs()
        .text_color(if selected { rgb(TEXT) } else { rgb(MUTED) })
        .bg(if selected {
            with_opacity(ACCENT, 0.2)
        } else {
            hsla(0., 0., 0., 0.)
        })
        .tab_index(0)
        .focus(|style| style.border_1().border_color(rgb(ACCENT)))
        .when(enabled, |container| {
            container
                .cursor_pointer()
                .on_click(on_click)
                .hover(|style| style.bg(with_opacity(MUTED, 0.1)))
        })
        .when(!enabled, |container| container.opacity(0.5))
        .child(label)
}

fn primary_button(
    id: impl Into<ElementId>,
    label: SharedString,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .tab_index(0)
        .focus(|style| style.border_1().border_color(rgb(ACCENT)))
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
        .tab_index(0)
        .focus(|style| style.border_1().border_color(rgb(ACCENT)))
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
        .tab_index(0)
        .focus(|style| style.border_1().border_color(rgb(ACCENT)))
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
        .tab_index(0)
        .focus(|style| style.border_1().border_color(rgb(ACCENT)))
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
