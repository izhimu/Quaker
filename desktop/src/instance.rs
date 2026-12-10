use std::{
    fs::{File, OpenOptions, TryLockError, remove_file},
    io::{ErrorKind, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::Duration,
};

use anyhow::{Context, Result};

const OPEN_REQUEST: &[u8] = b"open\n";
const OPEN_RESPONSE: &[u8] = b"ok\n";

pub struct Instance {
    socket_path: PathBuf,
    _lock: File,
    requests: Requests,
}

#[derive(Clone)]
pub struct Requests(Arc<Mutex<Receiver<()>>>);

impl Requests {
    pub fn take(&self) -> bool {
        let requests = self.0.lock().unwrap();
        let mut requested = false;
        while requests.try_recv().is_ok() {
            requested = true;
        }
        requested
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
    let socket_path = quaker_backend::platform::socket_path()?.with_file_name("desktop.sock");
    let directory = socket_path.parent().context("桌面 IPC 路径缺少父目录")?;
    std::fs::create_dir_all(directory)
        .with_context(|| format!("无法创建桌面 IPC 目录 {}", directory.display()))?;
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
    let (send, requests) = channel();
    thread::spawn(move || serve(listener, send));
    Ok(Instance {
        socket_path,
        _lock: lock,
        requests: Requests(Arc::new(Mutex::new(requests))),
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

fn serve(listener: UnixListener, requests: Sender<()>) {
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else {
            break;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
        let mut request = [0; OPEN_REQUEST.len()];
        if stream.read_exact(&mut request).is_err() || request != OPEN_REQUEST {
            continue;
        }
        if requests.send(()).is_err() {
            break;
        }
        let _ = stream.write_all(OPEN_RESPONSE);
    }
}
