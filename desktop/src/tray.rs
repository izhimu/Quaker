use std::{
    sync::{
        LazyLock,
        mpsc::{self, Receiver, Sender},
    },
    time::Duration,
};

use image::{ImageFormat, imageops::FilterType};
use ksni::{Icon, MenuItem, OfflineReason, Tray, TrayMethods, menu::StandardItem};

use crate::{APP_ICON_PNG, APP_ID};

static ICON_PIXMAPS: LazyLock<Vec<Icon>> = LazyLock::new(|| {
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
            for pixel in data.chunks_exact_mut(4) {
                pixel.rotate_right(1);
            }
            Icon {
                width: size as i32,
                height: size as i32,
                data,
            }
        })
        .collect()
});

#[derive(Clone, Copy)]
pub enum Action {
    OpenWindow,
    Quit,
}

pub struct Session {
    handle: ksni::Handle<QuakerTray>,
    actions: Receiver<Action>,
}

impl Session {
    pub async fn register() -> Result<Self, ksni::Error> {
        let (send, actions) = mpsc::channel();
        let handle = QuakerTray { send }.spawn().await?;
        Ok(Self { handle, actions })
    }

    pub fn wait(self, requests: &crate::instance::Requests) -> Action {
        loop {
            if requests.take() {
                return Action::OpenWindow;
            }
            match self.actions.recv_timeout(Duration::from_millis(100)) {
                Ok(action) => return action,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Action::OpenWindow,
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Request unregistration even if the window closes before the task can use this session.
        drop(self.handle.shutdown());
    }
}

struct QuakerTray {
    send: Sender<Action>,
}

impl Tray for QuakerTray {
    fn id(&self) -> String {
        APP_ID.into()
    }

    fn title(&self) -> String {
        "Quaker".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        ICON_PIXMAPS.clone()
    }

    fn activate(&mut self, _: i32, _: i32) {
        let _ = self.send.send(Action::OpenWindow);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: "打开 Quaker".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.send.send(Action::OpenWindow);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "退出 Quaker".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.send.send(Action::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }

    fn watcher_offline(&self, _: OfflineReason) -> bool {
        // Restore the window if the tray menu disappears while it is the way back in.
        let _ = self.send.send(Action::OpenWindow);
        false
    }
}
