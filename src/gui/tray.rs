//! Always-resident cross-platform system tray (`Linux` StatusNotifierItem via `ksni`;
//! `Windows` Shell_NotifyIconW and `macOS` NSStatusBar via `tray-icon`).
//!
//! Registered once at desktop startup and kept alive for the entire process lifetime, dynamically
//! reflecting running polyglot services, orchestration stacks, runtime dashboard, settings, and updates.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
#[cfg(target_os = "linux")]
use std::sync::LazyLock;

use image::{ImageFormat, imageops::FilterType};

use crate::{
    gui::{APP_ICON_PNG, APP_ID, APP_NAME, ipc::IpcClient, theme::is_active_status},
    platform::instance::{Requests, TrayAction},
};

const TRAY_LABEL_OPEN: &str = "显示主窗口";
const TRAY_LABEL_DASHBOARD: &str = "运行看板";
const TRAY_LABEL_RECONNECT: &str = "重连后台";
const TRAY_LABEL_SETTINGS: &str = "设置…";
const TRAY_LABEL_STOP_AND_QUIT: &str = "停止服务并退出";
const TRAY_LABEL_QUIT: &str = "退出 Quaker";

/// Caps dynamic service and stack names so tray menus and submenus stay narrow.
const MAX_TRAY_ITEM_NAME_CHARS: usize = 18;
const MAX_TRAY_STACK_NAME_CHARS: usize = 14;

const MENU_ID_OPEN: &str = "open";
const MENU_ID_DASHBOARD: &str = "dashboard";
const MENU_ID_PROJECTS: &str = "projects";
const MENU_ID_STACKS: &str = "stacks";
const MENU_ID_STOP_ALL: &str = "stop_all";
const MENU_ID_REFRESH: &str = "refresh";
const MENU_ID_SETTINGS: &str = "settings";
const MENU_ID_UPDATES: &str = "updates";
const MENU_ID_STOP_QUIT: &str = "stop_quit";
const MENU_ID_QUIT: &str = "quit";

fn truncate_menu_text(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('…');
    out
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TrayServiceEntry {
    pub config_id: String,
    pub project_name: String,
    pub target_name: String,
    pub kind: String,
    pub active: bool,
    pub status: Option<String>,
}

impl TrayServiceEntry {
    pub fn display_title(&self) -> String {
        if self.project_name.is_empty() || self.project_name == self.target_name {
            format!("{} ({})", self.target_name, self.kind)
        } else {
            format!("{} / {} ({})", self.project_name, self.target_name, self.kind)
        }
    }

    pub fn compact_menu_title(&self) -> String {
        let raw = if self.project_name.is_empty() || self.project_name == self.target_name {
            self.target_name.clone()
        } else {
            format!("{}/{}", self.project_name, self.target_name)
        };
        truncate_menu_text(&raw, MAX_TRAY_ITEM_NAME_CHARS)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TrayStackEntry {
    pub stack_id: String,
    pub name: String,
    pub active_items: usize,
    pub total_items: usize,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TrayMenuSnapshot {
    pub connected: bool,
    pub project_count: usize,
    pub services: Vec<TrayServiceEntry>,
    pub stacks: Vec<TrayStackEntry>,
    pub update_available_version: Option<String>,
}

impl TrayMenuSnapshot {
    pub fn running_count(&self) -> usize {
        self.services.iter().filter(|s| s.active).count()
    }

    pub fn from_ipc_snapshot(
        snap: &crate::gui::ipc::WorkspaceSnapshot,
        update_available_version: Option<String>,
    ) -> Self {
        let project_names: std::collections::HashMap<&str, &str> = snap
            .projects
            .iter()
            .map(|p| (p.id.as_str(), p.name.as_str()))
            .collect();
        let services: Vec<TrayServiceEntry> = snap
            .configs
            .iter()
            .map(|cfg| {
                let active = cfg
                    .current_run
                    .as_ref()
                    .is_some_and(|r| is_active_status(&r.status));
                TrayServiceEntry {
                    config_id: cfg.id.clone(),
                    project_name: project_names
                        .get(cfg.project_id.as_str())
                        .copied()
                        .unwrap_or("")
                        .to_string(),
                    target_name: cfg.name.clone(),
                    kind: cfg.kind.clone(),
                    active,
                    status: cfg.current_run.as_ref().map(|r| r.status.clone()),
                }
            })
            .collect();
        let active_cfg_ids: std::collections::HashSet<&str> = services
            .iter()
            .filter(|s| s.active)
            .map(|s| s.config_id.as_str())
            .collect();
        let stacks = snap
            .stacks
            .iter()
            .map(|st| {
                let enabled_items: Vec<_> = st.items.iter().filter(|i| i.enabled).collect();
                let active_items = enabled_items
                    .iter()
                    .filter(|i| active_cfg_ids.contains(i.config_id.as_str()))
                    .count();
                TrayStackEntry {
                    stack_id: st.id.clone(),
                    name: st.name.clone(),
                    active_items,
                    total_items: enabled_items.len(),
                }
            })
            .collect();
        Self {
            connected: true,
            project_count: snap.projects.len(),
            services,
            stacks,
            update_available_version,
        }
    }

    pub fn status_menu_label(&self) -> String {
        if !self.connected {
            return "○ 后台未连接".to_string();
        }
        let running = self.running_count();
        let total = self.services.len();
        if running > 0 {
            format!("● 运行中 {running}/{total} · {} 项目", self.project_count)
        } else {
            format!("○ 空闲就绪 · {total} 服务")
        }
    }

    pub fn ordered_services(&self) -> Vec<&TrayServiceEntry> {
        let mut list: Vec<&TrayServiceEntry> = self.services.iter().collect();
        list.sort_by_key(|s| !s.active);
        list
    }

    pub fn format_tooltip(&self) -> String {
        if !self.connected {
            return format!("{APP_NAME} · 后台未连接");
        }
        let running = self.running_count();
        let total = self.services.len();
        if self.stacks.is_empty() {
            format!(
                "{APP_NAME} · 运行中服务 {running}/{total} · {} 个项目",
                self.project_count
            )
        } else {
            format!(
                "{APP_NAME} · 运行中服务 {running}/{total} · {} 个项目 · {} 个编排蓝图",
                self.project_count,
                self.stacks.len()
            )
        }
    }
}

/// Thread-safe handle shared with `QuakerApp` so views and background loops can inspect tray
/// availability and push live service/stack snapshots to the OS tray menu.
#[derive(Clone)]
pub struct TrayController {
    available: Arc<AtomicBool>,
    snapshot: Arc<Mutex<TrayMenuSnapshot>>,
    #[cfg(target_os = "linux")]
    linux: Arc<LinuxResidentTray>,
    #[cfg(not(target_os = "linux"))]
    native_dirty: Arc<AtomicBool>,
}

impl TrayController {
    #[inline]
    pub fn is_available(&self) -> bool {
        self.available.load(Ordering::Acquire)
    }

    pub fn update_snapshot(&self, next: TrayMenuSnapshot) {
        {
            let mut guard = self.snapshot.lock().unwrap();
            if *guard == next {
                return;
            }
            *guard = next.clone();
        }
        #[cfg(target_os = "linux")]
        {
            let _ = self.linux.sync_tx.send(next);
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.native_dirty.store(true, Ordering::Release);
        }
    }

    pub fn refresh_from_daemon(&self) {
        let prev_update = self
            .snapshot
            .lock()
            .unwrap()
            .update_available_version
            .clone();
        let Ok(client) = IpcClient::from_runtime_dir() else {
            return;
        };
        if let Ok(ws) = client.workspace_snapshot() {
            self.update_snapshot(TrayMenuSnapshot::from_ipc_snapshot(&ws, prev_update));
        }
    }

    #[cfg(target_os = "linux")]
    pub async fn ensure_registered(&self) -> bool {
        if self.is_available() {
            return true;
        }
        let initial = self.snapshot.lock().unwrap().clone();
        self.linux.try_register(&self.available, initial).await
    }

    #[cfg(not(target_os = "linux"))]
    pub async fn ensure_registered(&self) -> bool {
        self.is_available()
    }
}

/// Executes daemon-side tray actions (`StartConfig`, `StopConfig`, `StopAllRunning`, `StartStack`, etc.)
/// directly over `IpcClient` when the GPUI window is closed to the resident tray, returning
/// `(should_open_window, should_quit_process, deferred_window_action)`.
pub fn execute_headless_tray_action(
    action: TrayAction,
    controller: &TrayController,
    requests: &Requests,
) -> (bool, bool, Option<TrayAction>) {
    match action {
        TrayAction::OpenDashboard
        | TrayAction::OpenProjectsTab
        | TrayAction::OpenStacksTab
        | TrayAction::OpenSettings
        | TrayAction::CheckUpdates => (true, false, Some(action)),
        TrayAction::RefreshWorkspace => {
            let ctrl = controller.clone();
            let _ = std::thread::Builder::new()
                .name("quaker-tray-refresh".into())
                .spawn(move || {
                    ctrl.refresh_from_daemon();
                });
            (false, false, None)
        }
        TrayAction::StartConfig(config_id) => {
            let ctrl = controller.clone();
            let _ = std::thread::spawn(move || {
                if let Ok(client) = IpcClient::from_runtime_dir() {
                    let _ = client.start_with_stack(config_id, None);
                }
                ctrl.refresh_from_daemon();
            });
            (false, false, None)
        }
        TrayAction::StopConfig(config_id) => {
            let ctrl = controller.clone();
            let _ = std::thread::spawn(move || {
                if let Ok(client) = IpcClient::from_runtime_dir()
                    && let Ok(configs) = client.list()
                    && let Some(cfg) = configs.into_iter().find(|c| c.id == config_id)
                    && let Some(run) = cfg.current_run
                {
                    let _ = client.stop(cfg.id, run.id);
                }
                ctrl.refresh_from_daemon();
            });
            (false, false, None)
        }
        TrayAction::RestartConfig(config_id) => {
            let ctrl = controller.clone();
            let _ = std::thread::spawn(move || {
                if let Ok(client) = IpcClient::from_runtime_dir() {
                    if let Ok(configs) = client.list()
                        && let Some(cfg) = configs.into_iter().find(|c| c.id == config_id)
                        && let Some(run) = cfg.current_run
                    {
                        let _ = client.stop(cfg.id, run.id);
                    }
                    let _ = client.start_with_stack(config_id, None);
                }
                ctrl.refresh_from_daemon();
            });
            (false, false, None)
        }
        TrayAction::StopAllRunning => {
            let ctrl = controller.clone();
            let _ = std::thread::spawn(move || {
                stop_all_active_services_sync();
                ctrl.refresh_from_daemon();
            });
            (false, false, None)
        }
        TrayAction::StartStack(stack_id) => {
            let ctrl = controller.clone();
            let _ = std::thread::spawn(move || {
                if let Ok(client) = IpcClient::from_runtime_dir() {
                    let _ = client.start_stack(&stack_id);
                }
                ctrl.refresh_from_daemon();
            });
            (false, false, None)
        }
        TrayAction::StopStack(stack_id) => {
            let ctrl = controller.clone();
            let _ = std::thread::spawn(move || {
                if let Ok(client) = IpcClient::from_runtime_dir() {
                    let _ = client.stop_stack(&stack_id);
                }
                ctrl.refresh_from_daemon();
            });
            (false, false, None)
        }
        TrayAction::RestartStack(stack_id) => {
            let ctrl = controller.clone();
            let _ = std::thread::spawn(move || {
                if let Ok(client) = IpcClient::from_runtime_dir() {
                    let _ = client.restart_stack(&stack_id);
                }
                ctrl.refresh_from_daemon();
            });
            (false, false, None)
        }
        TrayAction::StopAllAndQuit => {
            let req = requests.clone();
            let _ = std::thread::Builder::new()
                .name("quaker-tray-stop-quit".into())
                .spawn(move || {
                    stop_all_active_services_sync();
                    req.request_quit();
                });
            (false, false, None)
        }
    }
}

pub fn stop_all_active_services_sync() {
    let Ok(client) = IpcClient::from_runtime_dir() else {
        return;
    };
    let Ok(configs) = client.list() else {
        return;
    };
    let active_targets: Vec<(String, String)> = configs
        .into_iter()
        .filter_map(|cfg| {
            let run = cfg.current_run?;
            is_active_status(&run.status).then_some((cfg.id, run.id))
        })
        .collect();
    std::thread::scope(|scope| {
        for (cfg_id, run_id) in active_targets {
            let c = client.clone();
            scope.spawn(move || {
                let _ = c.stop(cfg_id, run_id);
            });
        }
    });
}

/// Main-thread owner of the resident tray icon; dropping it unregisters the tray icon on exit.
pub struct MainThreadTray {
    controller: TrayController,
    #[cfg(not(target_os = "linux"))]
    _tray: Option<tray_icon::TrayIcon>,
    #[cfg(not(target_os = "linux"))]
    init_attempted: bool,
    #[cfg(not(target_os = "linux"))]
    requests: Requests,
}

impl MainThreadTray {
    pub fn new(requests: Requests) -> Self {
        let available = Arc::new(AtomicBool::new(false));
        let snapshot = Arc::new(Mutex::new(TrayMenuSnapshot::default()));

        #[cfg(target_os = "linux")]
        {
            let (sync_tx, sync_rx) = std::sync::mpsc::channel::<TrayMenuSnapshot>();
            let linux = Arc::new(LinuxResidentTray {
                requests,
                handle: Mutex::new(None),
                sync_tx,
            });
            let linux_for_sync = linux.clone();
            let _ = std::thread::Builder::new()
                .name("quaker-tray-sync".into())
                .spawn(move || {
                    while let Ok(mut latest) = sync_rx.recv() {
                        while let Ok(newer) = sync_rx.try_recv() {
                            latest = newer;
                        }
                        let handle_opt = linux_for_sync.handle.lock().unwrap().clone();
                        if let Some(handle) = handle_opt {
                            futures_lite::future::block_on(handle.update(move |tray| {
                                tray.snapshot = latest;
                            }));
                        }
                    }
                });
            let controller = TrayController {
                available: available.clone(),
                snapshot: snapshot.clone(),
                linux: linux.clone(),
            };
            let ctrl_init = controller.clone();
            let _ = std::thread::Builder::new()
                .name("quaker-tray-init".into())
                .spawn(move || {
                    let initial = snapshot.lock().unwrap().clone();
                    futures_lite::future::block_on(linux.try_register(&available, initial));
                    ctrl_init.refresh_from_daemon();
                });
            Self { controller }
        }

        #[cfg(not(target_os = "linux"))]
        {
            let native_dirty = Arc::new(AtomicBool::new(false));
            let controller = TrayController {
                available,
                snapshot,
                native_dirty,
            };
            Self {
                controller,
                _tray: None,
                init_attempted: false,
                requests,
            }
        }
    }

    pub fn controller(&self) -> TrayController {
        self.controller.clone()
    }

    /// Ensures the native Windows (`Shell_NotifyIconW`) or macOS (`NSStatusBar`) tray icon is
    /// created once inside GPUI's `run` callback and refreshes native `muda` menus when dirty.
    pub fn ensure_initialized_on_ui_thread(&mut self) {
        #[cfg(not(target_os = "linux"))]
        {
            if !self.init_attempted {
                self.init_attempted = true;
                let snap = self.controller.snapshot.lock().unwrap().clone();
                if let Some(tray) = spawn_native_tray(self.requests.clone(), &snap) {
                    self._tray = Some(tray);
                    self.controller.available.store(true, Ordering::Release);
                    self.controller.native_dirty.store(false, Ordering::Release);
                }
            } else {
                self.flush_native_menu_if_dirty();
            }
        }
    }

    pub fn flush_native_menu_if_dirty(&mut self) {
        #[cfg(not(target_os = "linux"))]
        if self.controller.native_dirty.swap(false, Ordering::AcqRel)
            && let Some(ref tray) = self._tray
        {
            let snap = self.controller.snapshot.lock().unwrap().clone();
            if let Some(menu) = build_native_tray_menu(&snap) {
                tray.set_menu(Some(Box::new(menu)));
            }
            let _ = tray.set_tooltip(Some(snap.format_tooltip()));
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for MainThreadTray {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.controller.linux.handle.lock()
            && let Some(handle) = guard.take()
        {
            drop(handle.shutdown());
        }
    }
}

#[cfg(target_os = "linux")]
static LINUX_ICON_PIXMAPS: LazyLock<Vec<ksni::Icon>> = LazyLock::new(|| {
    let image = image::load_from_memory_with_format(APP_ICON_PNG, ImageFormat::Png)
        .expect("bundled Quaker app icon is a valid PNG");
    [24, 48]
        .into_iter()
        .map(|size| {
            let mut data = image
                .resize_exact(size, size, FilterType::Lanczos3)
                .into_rgba8()
                .into_raw();
            // StatusNotifierItem uses ARGB32 in network byte order.
            for pixel in data.as_chunks_mut::<4>().0 {
                pixel.rotate_right(1);
            }
            ksni::Icon {
                width: size as i32,
                height: size as i32,
                data,
            }
        })
        .collect()
});

#[cfg(target_os = "linux")]
struct LinuxResidentTray {
    requests: Requests,
    handle: Mutex<Option<ksni::Handle<QuakerSniTray>>>,
    sync_tx: std::sync::mpsc::Sender<TrayMenuSnapshot>,
}

#[cfg(target_os = "linux")]
impl LinuxResidentTray {
    async fn try_register(
        &self,
        available: &Arc<AtomicBool>,
        snapshot: TrayMenuSnapshot,
    ) -> bool {
        use ksni::TrayMethods;

        if available.load(Ordering::Acquire) {
            return true;
        }
        let tray = QuakerSniTray {
            requests: self.requests.clone(),
            available: available.clone(),
            snapshot,
        };
        let Ok(new_handle) = tray.spawn().await else {
            return false;
        };
        let mut guard = self.handle.lock().unwrap();
        if guard.is_some() && available.load(Ordering::Acquire) {
            drop(new_handle.shutdown());
        } else {
            if let Some(old_handle) = guard.replace(new_handle) {
                drop(old_handle.shutdown());
            }
            available.store(true, Ordering::Release);
        }
        true
    }
}

#[cfg(target_os = "linux")]
fn escape_ksni_label(raw: &str) -> String {
    raw.replace('_', "__")
}

#[cfg(target_os = "linux")]
struct QuakerSniTray {
    requests: Requests,
    available: Arc<AtomicBool>,
    snapshot: TrayMenuSnapshot,
}

#[cfg(target_os = "linux")]
impl ksni::Tray for QuakerSniTray {
    fn id(&self) -> String {
        APP_ID.into()
    }

    fn title(&self) -> String {
        APP_NAME.into()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: self.snapshot.format_tooltip(),
            description: String::new(),
            icon_name: String::new(),
            icon_pixmap: Vec::new(),
        }
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        LINUX_ICON_PIXMAPS.clone()
    }

    fn activate(&mut self, _: i32, _: i32) {
        self.requests.request_open();
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{MenuItem, StandardItem, SubMenu};

        let running = self.snapshot.running_count();
        let total = self.snapshot.services.len();
        let mut items: Vec<MenuItem<Self>> = Vec::with_capacity(12);

        // 1. Top: Read-Only Live Status Info
        items.push(
            StandardItem {
                label: escape_ksni_label(&self.snapshot.status_menu_label()),
                enabled: false,
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);

        // 2. Middle: High-Frequency Operations (strictly capped width)
        items.push(
            StandardItem {
                label: TRAY_LABEL_OPEN.into(),
                activate: Box::new(|tray: &mut Self| tray.requests.request_open()),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: TRAY_LABEL_DASHBOARD.into(),
                activate: Box::new(|tray: &mut Self| {
                    tray.requests.request_action(TrayAction::OpenDashboard);
                }),
                ..Default::default()
            }
            .into(),
        );

        if !self.snapshot.connected {
            items.push(
                StandardItem {
                    label: TRAY_LABEL_RECONNECT.into(),
                    activate: Box::new(|tray: &mut Self| {
                        tray.requests.request_action(TrayAction::RefreshWorkspace);
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }

        let ordered_svcs = self.snapshot.ordered_services();
        if !ordered_svcs.is_empty() {
            let mut launch_sub: Vec<MenuItem<Self>> = Vec::with_capacity(ordered_svcs.len().min(16));
            for svc in ordered_svcs.into_iter().take(16) {
                let cid = svc.config_id.clone();
                let is_active = svc.active;
                let short_title = svc.compact_menu_title();
                let label = if is_active {
                    format!("■ 停止 {short_title}")
                } else {
                    format!("▶ 启动 {short_title}")
                };
                launch_sub.push(
                    StandardItem {
                        label: escape_ksni_label(&label),
                        activate: Box::new(move |tray: &mut Self| {
                            let act = if is_active {
                                TrayAction::StopConfig(cid.clone())
                            } else {
                                TrayAction::StartConfig(cid.clone())
                            };
                            tray.requests.request_action(act);
                        }),
                        ..Default::default()
                    }
                    .into(),
                );
            }
            items.push(
                SubMenu {
                    label: format!("快捷启停 ({running}/{total})"),
                    submenu: launch_sub,
                    ..Default::default()
                }
                .into(),
            );
        }

        if !self.snapshot.stacks.is_empty() {
            let mut stack_sub: Vec<MenuItem<Self>> = Vec::with_capacity(self.snapshot.stacks.len().min(12));
            for st in self.snapshot.stacks.iter().take(12) {
                let sid = st.stack_id.clone();
                let is_active = st.active_items > 0;
                let short_name = truncate_menu_text(&st.name, MAX_TRAY_STACK_NAME_CHARS);
                let st_label = if is_active {
                    format!("■ 停止 {short_name} ({}/{})", st.active_items, st.total_items)
                } else {
                    format!("▶ 启动 {short_name}")
                };
                stack_sub.push(
                    StandardItem {
                        label: escape_ksni_label(&st_label),
                        activate: Box::new(move |tray: &mut Self| {
                            let act = if is_active {
                                TrayAction::StopStack(sid.clone())
                            } else {
                                TrayAction::StartStack(sid.clone())
                            };
                            tray.requests.request_action(act);
                        }),
                        ..Default::default()
                    }
                    .into(),
                );
            }
            items.push(
                SubMenu {
                    label: format!("编排启停 ({})", self.snapshot.stacks.len()),
                    submenu: stack_sub,
                    ..Default::default()
                }
                .into(),
            );
        }

        if running > 0 {
            items.push(
                StandardItem {
                    label: format!("全部停止 ({running})"),
                    activate: Box::new(|tray: &mut Self| {
                        tray.requests.request_action(TrayAction::StopAllRunning);
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }

        items.push(MenuItem::Separator);

        // 3. Bottom: Update Notice / Settings / Exit
        if let Some(ref ver) = self.snapshot.update_available_version {
            let clean_ver = truncate_menu_text(ver, 12);
            items.push(
                StandardItem {
                    label: escape_ksni_label(&format!("新版本 v{clean_ver}…")),
                    activate: Box::new(|tray: &mut Self| {
                        tray.requests.request_action(TrayAction::CheckUpdates);
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }
        items.push(
            StandardItem {
                label: TRAY_LABEL_SETTINGS.into(),
                activate: Box::new(|tray: &mut Self| {
                    tray.requests.request_action(TrayAction::OpenSettings);
                }),
                ..Default::default()
            }
            .into(),
        );
        if running > 0 {
            items.push(
                StandardItem {
                    label: TRAY_LABEL_STOP_AND_QUIT.into(),
                    activate: Box::new(|tray: &mut Self| {
                        tray.requests.request_action(TrayAction::StopAllAndQuit);
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }
        items.push(
            StandardItem {
                label: TRAY_LABEL_QUIT.into(),
                activate: Box::new(|tray: &mut Self| tray.requests.request_quit()),
                ..Default::default()
            }
            .into(),
        );

        items
    }

    fn watcher_online(&self) {
        self.available.store(true, Ordering::Release);
    }

    fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
        self.available.store(false, Ordering::Release);
        true
    }
}

pub fn parse_tray_menu_id(id: &str) -> Option<Result<TrayAction, bool>> {
    match id {
        MENU_ID_OPEN => Some(Err(false)),
        MENU_ID_QUIT => Some(Err(true)),
        MENU_ID_DASHBOARD => Some(Ok(TrayAction::OpenDashboard)),
        MENU_ID_PROJECTS => Some(Ok(TrayAction::OpenProjectsTab)),
        MENU_ID_STACKS => Some(Ok(TrayAction::OpenStacksTab)),
        MENU_ID_STOP_ALL => Some(Ok(TrayAction::StopAllRunning)),
        MENU_ID_REFRESH => Some(Ok(TrayAction::RefreshWorkspace)),
        MENU_ID_SETTINGS => Some(Ok(TrayAction::OpenSettings)),
        MENU_ID_UPDATES => Some(Ok(TrayAction::CheckUpdates)),
        MENU_ID_STOP_QUIT => Some(Ok(TrayAction::StopAllAndQuit)),
        _ => {
            if let Some(cid) = id.strip_prefix("svc:start:") {
                Some(Ok(TrayAction::StartConfig(cid.to_string())))
            } else if let Some(cid) = id.strip_prefix("svc:stop:") {
                Some(Ok(TrayAction::StopConfig(cid.to_string())))
            } else if let Some(cid) = id.strip_prefix("svc:restart:") {
                Some(Ok(TrayAction::RestartConfig(cid.to_string())))
            } else if let Some(sid) = id.strip_prefix("stack:start:") {
                Some(Ok(TrayAction::StartStack(sid.to_string())))
            } else if let Some(sid) = id.strip_prefix("stack:stop:") {
                Some(Ok(TrayAction::StopStack(sid.to_string())))
            } else {
                id.strip_prefix("stack:restart:")
                    .map(|sid| Ok(TrayAction::RestartStack(sid.to_string())))
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn build_native_tray_menu(snapshot: &TrayMenuSnapshot) -> Option<tray_icon::menu::Menu> {
    use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};

    let running = snapshot.running_count();
    let total = snapshot.services.len();
    let menu = Menu::new();

    // 1. Top: Read-Only Live Status Info
    let _ = menu.append(&MenuItem::new(snapshot.status_menu_label(), false, None));
    let _ = menu.append(&PredefinedMenuItem::separator());

    // 2. Middle: High-Frequency Operations (strictly capped width)
    let _ = menu.append(&MenuItem::with_id(MENU_ID_OPEN, TRAY_LABEL_OPEN, true, None));
    let _ = menu.append(&MenuItem::with_id(
        MENU_ID_DASHBOARD,
        TRAY_LABEL_DASHBOARD,
        true,
        None,
    ));

    if !snapshot.connected {
        let _ = menu.append(&MenuItem::with_id(
            MENU_ID_REFRESH,
            TRAY_LABEL_RECONNECT,
            true,
            None,
        ));
    }

    let ordered_svcs = snapshot.ordered_services();
    if !ordered_svcs.is_empty() {
        let launch_sub = Submenu::new(format!("快捷启停 ({running}/{total})"), true);
        for svc in ordered_svcs.into_iter().take(16) {
            let short_title = svc.compact_menu_title();
            let (id, label) = if svc.active {
                (
                    format!("svc:stop:{}", svc.config_id),
                    format!("■ 停止 {short_title}"),
                )
            } else {
                (
                    format!("svc:start:{}", svc.config_id),
                    format!("▶ 启动 {short_title}"),
                )
            };
            let _ = launch_sub.append(&MenuItem::with_id(id, label, true, None));
        }
        let _ = menu.append(&launch_sub);
    }

    if !snapshot.stacks.is_empty() {
        let stack_sub = Submenu::new(format!("编排启停 ({})", snapshot.stacks.len()), true);
        for st in snapshot.stacks.iter().take(12) {
            let short_name = truncate_menu_text(&st.name, MAX_TRAY_STACK_NAME_CHARS);
            let (id, label) = if st.active_items > 0 {
                (
                    format!("stack:stop:{}", st.stack_id),
                    format!("■ 停止 {short_name} ({}/{})", st.active_items, st.total_items),
                )
            } else {
                (
                    format!("stack:start:{}", st.stack_id),
                    format!("▶ 启动 {short_name}"),
                )
            };
            let _ = stack_sub.append(&MenuItem::with_id(id, label, true, None));
        }
        let _ = menu.append(&stack_sub);
    }

    if running > 0 {
        let _ = menu.append(&MenuItem::with_id(
            MENU_ID_STOP_ALL,
            format!("全部停止 ({running})"),
            true,
            None,
        ));
    }
    let _ = menu.append(&PredefinedMenuItem::separator());

    // 3. Bottom: Update Notice / Settings / Exit
    if let Some(ref ver) = snapshot.update_available_version {
        let clean_ver = truncate_menu_text(ver, 12);
        let _ = menu.append(&MenuItem::with_id(
            MENU_ID_UPDATES,
            format!("新版本 v{clean_ver}…"),
            true,
            None,
        ));
    }
    let _ = menu.append(&MenuItem::with_id(
        MENU_ID_SETTINGS,
        TRAY_LABEL_SETTINGS,
        true,
        None,
    ));

    if running > 0 {
        let _ = menu.append(&MenuItem::with_id(
            MENU_ID_STOP_QUIT,
            TRAY_LABEL_STOP_AND_QUIT,
            true,
            None,
        ));
    }
    let _ = menu.append(&MenuItem::with_id(MENU_ID_QUIT, TRAY_LABEL_QUIT, true, None));

    Some(menu)
}

#[cfg(not(target_os = "linux"))]
fn spawn_native_tray(
    requests: Requests,
    snapshot: &TrayMenuSnapshot,
) -> Option<tray_icon::TrayIcon> {
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent, menu::MenuEvent,
    };

    const ICON_SIZE: u32 = 48;
    let rgba = image::load_from_memory_with_format(APP_ICON_PNG, ImageFormat::Png)
        .ok()?
        .resize_exact(ICON_SIZE, ICON_SIZE, FilterType::Lanczos3)
        .into_rgba8()
        .into_raw();
    let icon = Icon::from_rgba(rgba, ICON_SIZE, ICON_SIZE).ok()?;
    let menu = build_native_tray_menu(snapshot)?;

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(cfg!(target_os = "macos"))
        .with_autosave_name(APP_ID)
        .with_tooltip(snapshot.format_tooltip())
        .with_icon(icon)
        .build()
        .ok()?;

    let req_menu = requests.clone();
    std::thread::Builder::new()
        .name("quaker-tray-menu".into())
        .spawn(move || {
            let recv = MenuEvent::receiver();
            while let Ok(ev) = recv.recv() {
                match parse_tray_menu_id(ev.id().0.as_str()) {
                    Some(Err(false)) => req_menu.request_open(),
                    Some(Err(true)) => req_menu.request_quit(),
                    Some(Ok(action)) => req_menu.request_action(action),
                    None => {}
                }
            }
        })
        .ok()?;

    if !cfg!(target_os = "macos") {
        std::thread::Builder::new()
            .name("quaker-tray-click".into())
            .spawn(move || {
                let recv = TrayIconEvent::receiver();
                while let Ok(ev) = recv.recv() {
                    let should_open = matches!(
                        ev,
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } | TrayIconEvent::DoubleClick {
                            button: MouseButton::Left,
                            ..
                        }
                    );
                    if should_open {
                        requests.request_open();
                    }
                }
            })
            .ok()?;
    }

    Some(tray)
}

#[cfg(windows)]
pub fn pump_windows_tray_messages() {
    #[repr(C)]
    #[derive(Default)]
    struct PointW {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct MsgW {
        hwnd: *mut core::ffi::c_void,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: PointW,
    }
    const PM_REMOVE: u32 = 0x0001;
    unsafe extern "system" {
        fn PeekMessageW(
            lp_msg: *mut MsgW,
            h_wnd: *mut core::ffi::c_void,
            w_msg_filter_min: u32,
            w_msg_filter_max: u32,
            w_remove_msg: u32,
        ) -> i32;
        fn TranslateMessage(lp_msg: *const MsgW) -> i32;
        fn DispatchMessageW(lp_msg: *const MsgW) -> isize;
    }
    // SAFETY: Drains the main thread's Win32 message queue while GPUI's window loop is paused so
    // `tray-icon`'s hidden message HWND processes clicks and context menus without delay.
    unsafe {
        let mut msg = MsgW::default();
        while PeekMessageW(&mut msg, core::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
    }
}

#[cfg(not(windows))]
pub fn pump_windows_tray_messages() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_menu_ids_and_tooltip_format_accurately() {
        assert_eq!(
            parse_tray_menu_id("svc:start:cfg-1"),
            Some(Ok(TrayAction::StartConfig("cfg-1".into())))
        );
        assert_eq!(
            parse_tray_menu_id("stack:restart:st-2"),
            Some(Ok(TrayAction::RestartStack("st-2".into())))
        );
        assert_eq!(
            parse_tray_menu_id(MENU_ID_STOP_ALL),
            Some(Ok(TrayAction::StopAllRunning))
        );
        assert_eq!(parse_tray_menu_id(MENU_ID_OPEN), Some(Err(false)));
        assert_eq!(parse_tray_menu_id(MENU_ID_QUIT), Some(Err(true)));

        let snap = TrayMenuSnapshot {
            connected: true,
            project_count: 2,
            services: vec![
                TrayServiceEntry {
                    config_id: "c1".into(),
                    project_name: "api".into(),
                    target_name: "server".into(),
                    kind: "cargo".into(),
                    active: true,
                    status: Some("running".into()),
                },
                TrayServiceEntry {
                    config_id: "c2".into(),
                    project_name: "web".into(),
                    target_name: "dev".into(),
                    kind: "node".into(),
                    active: false,
                    status: None,
                },
            ],
            stacks: vec![TrayStackEntry {
                stack_id: "s1".into(),
                name: "Fullstack".into(),
                active_items: 1,
                total_items: 2,
            }],
            update_available_version: Some("0.1.9".into()),
        };
        assert_eq!(snap.running_count(), 1);
        assert_eq!(snap.status_menu_label(), "● 运行中 1/2 · 2 项目");
        assert!(snap.format_tooltip().contains("运行中服务 1/2"));

        let long_svc = TrayServiceEntry {
            config_id: "c3".into(),
            project_name: "enterprise-microservice-gateway".into(),
            target_name: "http-proxy-worker".into(),
            kind: "cargo".into(),
            active: false,
            status: None,
        };
        assert_eq!(
            long_svc.compact_menu_title().chars().count(),
            MAX_TRAY_ITEM_NAME_CHARS
        );
        assert!(long_svc.compact_menu_title().ends_with('…'));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watcher_offline_keeps_window_hidden_and_builds_rich_menu() {
        use crate::platform::instance::Signal;
        use ksni::Tray;

        let requests = Requests::default();
        let available = Arc::new(AtomicBool::new(true));
        let mut tray = QuakerSniTray {
            requests: requests.clone(),
            available: available.clone(),
            snapshot: TrayMenuSnapshot {
                connected: true,
                project_count: 1,
                services: vec![TrayServiceEntry {
                    config_id: "cfg_a".into(),
                    project_name: "demo_proj".into(),
                    target_name: "main".into(),
                    kind: "cargo".into(),
                    active: true,
                    status: Some("running".into()),
                }],
                stacks: Vec::new(),
                update_available_version: None,
            },
        };

        let menu = tray.menu();
        assert_eq!(menu.len(), 10);
        assert!(tray.watcher_offline(ksni::OfflineReason::No));
        assert!(!available.load(Ordering::Acquire));
        assert_eq!(requests.take_signal(), None);

        tray.watcher_online();
        assert!(available.load(Ordering::Acquire));
        tray.activate(0, 0);
        assert_eq!(requests.take_signal(), Some(Signal::OpenWindow));
    }
}
