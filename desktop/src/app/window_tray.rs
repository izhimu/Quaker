use std::time::Duration;

use futures_lite::future::race;
use gpui::{
    App, ClickEvent, Context, FocusHandle, IntoElement, SharedString, Task, Window, WindowBounds,
    div, prelude::*, rgb, rgba,
};

use super::{QuakerApp, Tab, TabPrev, navigate_modal};
use crate::{
    components::{primary_button, secondary_button},
    motion::{
        DURATION_FAST, DURATION_MICRO, DURATION_STANDARD, animated_collapse, animated_presence,
        lerp_px,
    },
    theme::{BORDER, DANGER, MUTED, PANEL, TEXT, ui_length},
    tray,
};

pub(super) struct ClosePrompt {
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    registration: Option<Task<()>>,
    tray_unavailable: bool,
}

pub struct MinimizedWindow {
    pub session: tray::Session,
    pub resume: WindowResume,
}

pub struct WindowResume {
    pub bounds: WindowBounds,
    selected_config: Option<String>,
    drafts: Vec<ArgumentDraftSnapshot>,
}

struct ArgumentDraftSnapshot {
    key: String,
    args: Vec<String>,
    inherit: bool,
}

impl QuakerApp {
    pub(super) fn restore_window(&mut self, resume: WindowResume, cx: &mut Context<Self>) {
        self.open_config_after_refresh = resume.selected_config;
        for snapshot in resume.drafts {
            self.create_draft(snapshot.key.clone(), Some(snapshot.args), cx);
            if let Some(draft) = self.drafts.get_mut(&snapshot.key) {
                draft.inherit = snapshot.inherit;
                draft.dirty = true;
            }
        }
    }

    pub(super) fn register_close_handler(window: &Window, cx: &Context<Self>) {
        let view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let Some(view) = view.upgrade() else {
                return true;
            };
            window.defer(cx, move |window, cx| {
                view.update(cx, |view, cx| view.request_window_close(window, cx));
            });
            false
        });
    }

    pub(super) fn request_window_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_prompt.is_some() {
            return;
        }
        let prompt = ClosePrompt {
            focus: cx.focus_handle(),
            previous_focus: window.focused(cx),
            registration: None,
            tray_unavailable: false,
        };
        window.focus(&prompt.focus);
        self.close_prompt = Some(prompt);
        cx.notify();
    }

    pub(super) fn cancel_close_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prompt) = self.close_prompt.take() {
            window.focus(prompt.previous_focus.as_ref().unwrap_or(&self.tree_focus));
            cx.notify();
        }
    }

    fn close_to_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.close_prompt.as_mut() else {
            return;
        };
        if prompt.registration.is_some() {
            return;
        }
        prompt.tray_unavailable = false;
        let timeout = cx.background_executor().timer(Duration::from_secs(2));
        prompt.registration = Some(cx.spawn_in(window, async move |view, cx| {
            let session = race(async { tray::Session::register().await.ok() }, async move {
                timeout.await;
                None
            })
            .await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |view, cx| {
                    let Some(prompt) = view.close_prompt.as_mut() else {
                        return;
                    };
                    if let Some(session) = session {
                        view.send_to_tray(session, window, cx);
                        window.remove_window();
                    } else {
                        let _completed = prompt.registration.take();
                        prompt.tray_unavailable = true;
                        cx.notify();
                    }
                });
            });
        }));
        cx.notify();
    }

    pub(super) fn render_close_prompt(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.close_prompt.is_some();
        if let Some(prompt) = &self.close_prompt {
            self.last_close_prompt_unavailable
                .set(prompt.tray_unavailable);
        }
        let tray_unavailable = self
            .close_prompt
            .as_ref()
            .map_or_else(|| self.last_close_prompt_unavailable.get(), |p| p.tray_unavailable);
        let connecting = self
            .close_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.registration.is_some());
        let focus = self.close_prompt.as_ref().map(|prompt| prompt.focus.clone());
        let prefer_tray = self.prefer_tray && !tray_unavailable;
        let on_tray = std::rc::Rc::new(cx.listener(|this, _, window, cx| this.close_to_tray(window, cx)));
        let on_quit = std::rc::Rc::new(cx.listener(|this, _, window, _| {
            this.close_prompt = None;
            window.remove_window();
        }));
        let on_cancel = std::rc::Rc::new(cx.listener(|this, _, window, cx| {
            this.cancel_close_prompt(window, cx);
        }));
        let on_tab = std::rc::Rc::new(cx.listener(|this, _: &Tab, window, cx| {
            if let Some(prompt) = &this.close_prompt {
                navigate_modal(&prompt.focus, window, cx, false);
            }
        }));
        let on_tab_prev = std::rc::Rc::new(cx.listener(|this, _: &TabPrev, window, cx| {
            if let Some(prompt) = &this.close_prompt {
                navigate_modal(&prompt.focus, window, cx, true);
            }
        }));

        animated_presence(
            "close-prompt-presence",
            open,
            DURATION_STANDARD,
            DURATION_MICRO,
            move |progress, is_open| {
                let on_tray = std::rc::Rc::clone(&on_tray);
                let on_quit = std::rc::Rc::clone(&on_quit);
                let on_cancel = std::rc::Rc::clone(&on_cancel);
                let on_tab = std::rc::Rc::clone(&on_tab);
                let on_tab_prev = std::rc::Rc::clone(&on_tab_prev);
                let focus = focus.clone();

                div()
                    .id("close-prompt-backdrop")
                    .absolute()
                    .inset_0()
                    .p_5()
                    .bg(gpui::Hsla::from(rgba(0x00000077)).opacity(progress))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(is_open, |backdrop| backdrop.occlude())
                    .child(
                        div()
                            .id("close-prompt")
                            .when_some(focus, |el, focus| el.track_focus(&focus))
                            .tab_group()
                            .tab_stop(false)
                            .opacity(progress)
                            .mt(lerp_px(12., 0., progress))
                            .when(is_open, |card| {
                                card.on_action(move |action, window, cx| on_tab(action, window, cx))
                                    .on_action(move |action, window, cx| {
                                        on_tab_prev(action, window, cx)
                                    })
                                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                            })
                            .w(ui_length(420.))
                            .max_w_full()
                            .p_5()
                            .rounded_lg()
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(PANEL))
                            .shadow_lg()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(TEXT))
                                    .child("关闭 Quaker"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child("收起后可从系统托盘恢复窗口。后台和已启动的项目会继续运行。"),
                            )
                            .child(animated_collapse(
                                "close-prompt-tray-err",
                                tray_unavailable,
                                DURATION_FAST,
                                div()
                                    .text_xs()
                                    .text_color(rgb(DANGER))
                                    .child("无法连接系统托盘。可以重试，或选择退出 Quaker。"),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(secondary_button(
                                        "cancel-close",
                                        None,
                                        "取消".into(),
                                        is_open,
                                        move |event, window, cx| on_cancel(event, window, cx),
                                    ))
                                    .child(close_choice_button(
                                        "confirm-quit",
                                        "退出 Quaker".into(),
                                        !prefer_tray,
                                        is_open,
                                        move |event, window, cx| on_quit(event, window, cx),
                                    ))
                                    .child(close_choice_button(
                                        "confirm-tray",
                                        if connecting {
                                            "正在连接托盘…"
                                        } else {
                                            "收起到托盘"
                                        }
                                        .into(),
                                        prefer_tray,
                                        is_open && !connecting,
                                        move |event, window, cx| on_tray(event, window, cx),
                                    )),
                            ),
                    )
                    .into_any_element()
            },
        )
    }

    fn send_to_tray(&self, session: tray::Session, window: &Window, cx: &App) {
        let drafts = self
            .drafts
            .iter()
            .filter(|(_, draft)| draft.dirty)
            .map(|(key, draft)| ArgumentDraftSnapshot {
                key: key.clone(),
                args: draft
                    .inputs
                    .iter()
                    .map(|input| input.read(cx).text())
                    .collect(),
                inherit: draft.inherit,
            })
            .collect();
        let _ = self.minimized_window.send(MinimizedWindow {
            session,
            resume: WindowResume {
                bounds: window.window_bounds(),
                selected_config: self.selected_config_id.clone(),
                drafts,
            },
        });
    }
}

fn close_choice_button(
    id: &'static str,
    label: SharedString,
    preferred: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    if preferred {
        primary_button(id, None, label, enabled, on_click).into_any_element()
    } else {
        secondary_button(id, None, label, enabled, on_click).into_any_element()
    }
}
