use std::{
    collections::VecDeque,
    fs::{File, OpenOptions, TryLockError, remove_file},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    thread,
    time::Duration,
};

use anyhow::{Context, Result};
use crate::platform::{UnixListener, UnixStream};

const OPEN_REQUEST: &[u8] = b"open\n";
const OPEN_RESPONSE: &[u8] = b"ok\n";

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TrayAction {
    OpenDashboard,
    OpenProjectsTab,
    OpenStacksTab,
    OpenSettings,
    CheckUpdates,
    RefreshWorkspace,
    StartConfig(String),
    StopConfig(String),
    RestartConfig(String),
    StopAllRunning,
    StartStack(String),
    StopStack(String),
    RestartStack(String),
    StopAllAndQuit,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Signal {
    OpenWindow,
    Action(TrayAction),
    Quit,
}

pub struct Instance {
    socket_path: PathBuf,
    _lock: File,
    requests: Requests,
}

#[derive(Default)]
struct RequestSignal {
    open_pending: bool,
    quit_pending: bool,
    actions: VecDeque<TrayAction>,
    window_closed: bool,
}

#[derive(Clone, Default)]
pub struct Requests(Arc<(Mutex<RequestSignal>, Condvar)>);

impl Requests {
    pub fn request_open(&self) {
        let (lock, cvar) = &*self.0;
        let mut state = lock.lock().unwrap();
        state.open_pending = true;
        cvar.notify_all();
    }

    pub fn request_action(&self, action: TrayAction) {
        let (lock, cvar) = &*self.0;
        let mut state = lock.lock().unwrap();
        state.actions.push_back(action);
        cvar.notify_all();
    }

    pub fn request_quit(&self) {
        let (lock, cvar) = &*self.0;
        let mut state = lock.lock().unwrap();
        state.quit_pending = true;
        cvar.notify_all();
    }

    pub fn take_signal(&self) -> Option<Signal> {
        let mut state = self.0.0.lock().unwrap();
        if std::mem::take(&mut state.quit_pending) {
            state.open_pending = false;
            state.actions.clear();
            return Some(Signal::Quit);
        }
        if let Some(action) = state.actions.pop_front() {
            return Some(Signal::Action(action));
        }
        if std::mem::take(&mut state.open_pending) {
            return Some(Signal::OpenWindow);
        }
        None
    }

    pub fn reset_window_closed(&self) {
        let mut state = self.0.0.lock().unwrap();
        state.window_closed = false;
    }

    pub fn notify_window_closing(&self) {
        let (lock, cvar) = &*self.0;
        let mut state = lock.lock().unwrap();
        state.window_closed = true;
        cvar.notify_all();
    }

    /// Blocks on `Condvar` (`0.0` idle wakeups/sec) while the main window is open until
    /// an external IPC / tray signal arrives or the window closes (`None`).
    pub fn wait_while_window_open(&self) -> Option<Signal> {
        let (lock, cvar) = &*self.0;
        let mut state = lock.lock().unwrap();
        loop {
            if state.quit_pending {
                state.quit_pending = false;
                state.open_pending = false;
                state.actions.clear();
                return Some(Signal::Quit);
            }
            if let Some(action) = state.actions.pop_front() {
                return Some(Signal::Action(action));
            }
            if state.window_closed {
                return None;
            }
            if state.open_pending {
                state.open_pending = false;
                return Some(Signal::OpenWindow);
            }
            state = cvar.wait(state).unwrap();
        }
    }

    /// Waits up to `timeout` while the window is hidden in the system tray for a signal.
    pub fn wait_timeout_for_signal(&self, timeout: Duration) -> Option<Signal> {
        let (lock, cvar) = &*self.0;
        let mut state = lock.lock().unwrap();
        if state.quit_pending {
            state.quit_pending = false;
            state.open_pending = false;
            state.actions.clear();
            return Some(Signal::Quit);
        }
        if let Some(action) = state.actions.pop_front() {
            return Some(Signal::Action(action));
        }
        if state.open_pending {
            state.open_pending = false;
            return Some(Signal::OpenWindow);
        }
        let (mut state, _) = cvar.wait_timeout(state, timeout).unwrap();
        if state.quit_pending {
            state.quit_pending = false;
            state.open_pending = false;
            state.actions.clear();
            return Some(Signal::Quit);
        }
        if let Some(action) = state.actions.pop_front() {
            return Some(Signal::Action(action));
        }
        if state.open_pending {
            state.open_pending = false;
            return Some(Signal::OpenWindow);
        }
        None
    }
}

impl Instance {
    pub fn requests(&self) -> Requests {
        self.requests.clone()
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = remove_file(&self.socket_path);
    }
}

pub fn acquire() -> Result<Option<Instance>> {
    let socket_path = crate::platform::socket_path()?.with_file_name("desktop.sock");
    let directory = socket_path.parent().context("桌面 IPC 路径缺少父目录")?;
    crate::platform::private_dir(directory)
        .with_context(|| format!("无法初始化安全的桌面 IPC 目录 {}", directory.display()))?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("desktop.lock"))
        .context("无法打开桌面实例锁")?;

    match lock.try_lock() {
        Ok(()) => primary(socket_path, lock).map(Some),
        Err(TryLockError::WouldBlock) => {
            let mut last_error = None;
            for attempt in 0..50 {
                match notify(&socket_path) {
                    Ok(()) => return Ok(None),
                    Err(error) => last_error = Some(error),
                }
                if attempt < 49 {
                    thread::sleep(Duration::from_millis(100));
                }
            }
            Err(last_error.unwrap()).context("无法通知已运行的 Quaker 窗口")
        }
        Err(TryLockError::Error(error)) => Err(error).context("无法锁定桌面实例"),
    }
}

fn primary(socket_path: PathBuf, lock: File) -> Result<Instance> {
    match remove_file(&socket_path) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("无法清理旧桌面 IPC 套接字"),
    }
    let listener = UnixListener::bind(&socket_path).context("无法监听桌面实例请求")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))
            .context("无法设置桌面 IPC 套接字权限")?;
    }
    let requests = Requests::default();
    let requests_for_thread = requests.clone();
    thread::Builder::new()
        .name("quaker-instance-ipc".into())
        .spawn(move || serve(listener, requests_for_thread))
        .context("无法启动单实例监听线程")?;
    Ok(Instance {
        socket_path,
        _lock: lock,
        requests,
    })
}

fn notify(socket_path: &Path) -> Result<()> {
    let mut stream = UnixStream::connect(socket_path).context("无法连接现有桌面实例")?;
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    stream.write_all(OPEN_REQUEST)?;
    let mut response = [0; OPEN_RESPONSE.len()];
    stream.read_exact(&mut response)?;
    anyhow::ensure!(response == OPEN_RESPONSE, "现有桌面实例响应无效");
    Ok(())
}

fn serve(listener: UnixListener, requests: Requests) {
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else {
            break;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
        let mut request = [0; OPEN_REQUEST.len()];
        if stream.read_exact(&mut request).is_err() || request != OPEN_REQUEST {
            continue;
        }
        requests.request_open();
        let _ = stream.write_all(OPEN_RESPONSE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_condvar_wakes_on_open_action_quit_and_unblocks_on_window_closing() {
        let req = Requests::default();
        assert_eq!(req.take_signal(), None);

        let req_bg = req.clone();
        let waiter = thread::spawn(move || req_bg.wait_while_window_open());
        req.request_open();
        assert_eq!(waiter.join().unwrap(), Some(Signal::OpenWindow));

        let req_act = req.clone();
        let act_waiter = thread::spawn(move || req_act.wait_while_window_open());
        req.request_action(TrayAction::OpenDashboard);
        assert_eq!(
            act_waiter.join().unwrap(),
            Some(Signal::Action(TrayAction::OpenDashboard))
        );

        let req_quit = req.clone();
        let quit_waiter = thread::spawn(move || req_quit.wait_while_window_open());
        req.request_quit();
        assert_eq!(quit_waiter.join().unwrap(), Some(Signal::Quit));

        let req_close = req.clone();
        let close_waiter = thread::spawn(move || req_close.wait_while_window_open());
        req.notify_window_closing();
        assert_eq!(close_waiter.join().unwrap(), None);

        req.reset_window_closed();
        assert_eq!(req.take_signal(), None);
    }
}
