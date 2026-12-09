use std::rc::Rc;
#[cfg(target_os = "linux")]
use std::time::Duration;

#[cfg(target_os = "linux")]
use futures_lite::future::race;
use gpui::{
    App, ClickEvent, Context, FocusHandle, IntoElement, SharedString, Task, Window, div,
    prelude::*, rgb, rgba,
};

#[cfg(target_os = "linux")]
use super::settings::UpdateResumeSnapshot;
use super::{QuakerApp, Tab, TabPrev, navigate_modal};
use crate::{
    components::{primary_button, secondary_button, svg_icon},
    motion::{
        DURATION_FAST, DURATION_STANDARD, animated_collapse, animated_presence, lerp_px,
        with_focus_visible,
    },
    theme::{palette, ui_length},
};

#[cfg(target_os = "linux")]
use {crate::tray, gpui::WindowBounds};

pub(super) struct ClosePrompt {
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    registration: Option<Task<()>>,
    tray_unavailable: bool,
    visible: bool,
    remember_choice: bool,
}

#[cfg(target_os = "linux")]
pub struct MinimizedWindow {
    pub session: tray::Session,
    pub resume: WindowResume,
}

#[cfg(target_os = "linux")]
pub struct WindowResume {
    pub bounds: WindowBounds,
    selected_config: Option<String>,
    drafts: Vec<ArgumentDraftSnapshot>,
    prefer_tray: bool,
    skip_close_prompt: bool,
    update: Option<UpdateResumeSnapshot>,
}

#[cfg(target_os = "linux")]
struct ArgumentDraftSnapshot {
    key: String,
    args: Vec<String>,
    inherit: bool,
}

impl QuakerApp {
    #[cfg(target_os = "linux")]
    pub(super) fn restore_window(&mut self, resume: WindowResume, cx: &mut Context<Self>) {
        self.open_config_after_refresh = resume.selected_config;
        self.prefer_tray = resume.prefer_tray;
        self.skip_close_prompt = resume.skip_close_prompt;
        for snapshot in resume.drafts {
            self.create_draft(snapshot.key.clone(), Some(snapshot.args), cx);
            if let Some(draft) = self.drafts.get_mut(&snapshot.key) {
                draft.inherit = snapshot.inherit;
                draft.dirty = true;
            }
        }
        if let Some(update_resume) = resume.update {
            self.update_ui.restore_from_resume(update_resume);
            self.sync_update_snapshot();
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
        if self.skip_close_prompt && !self.prefer_tray {
            self.quit_desktop(window, cx);
            return;
        }
        let skip_prompt = self.skip_close_prompt;
        let prompt = ClosePrompt {
            focus: cx.focus_handle(),
            previous_focus: window.focused(cx),
            registration: None,
            tray_unavailable: false,
            visible: !skip_prompt,
            remember_choice: skip_prompt,
        };
        if prompt.visible {
            window.focus(&prompt.focus);
        }
        self.close_prompt = Some(prompt);
        if skip_prompt {
            self.close_to_tray(window, cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn quit_desktop(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        let remember = self
            .close_prompt
            .take()
            .is_some_and(|prompt| prompt.remember_choice);
        if remember {
            self.skip_close_prompt = true;
            self.prefer_tray = false;
            self.save_tree_state();
        }
        window.remove_window();
        #[cfg(not(target_os = "linux"))]
        _cx.quit();
    }

    pub(super) fn cancel_close_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prompt) = self.close_prompt.take() {
            if prompt.visible {
                window.focus(prompt.previous_focus.as_ref().unwrap_or(&self.tree_focus));
            }
            cx.notify();
        }
    }

    #[cfg(target_os = "linux")]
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
                        if prompt.remember_choice {
                            view.skip_close_prompt = true;
                            view.prefer_tray = true;
                            view.save_tree_state();
                        }
                        view.send_to_tray(session, window, cx);
                        window.remove_window();
                    } else {
                        let _completed = prompt.registration.take();
                        prompt.tray_unavailable = true;
                        if !prompt.visible {
                            prompt.visible = true;
                            prompt.remember_choice = false;
                            prompt.previous_focus = window.focused(cx);
                            window.focus(&prompt.focus);
                        }
                        cx.notify();
                    }
                });
            });
        }));
        cx.notify();
    }

    #[cfg(not(target_os = "linux"))]
    fn close_to_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .close_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.remember_choice)
        {
            self.skip_close_prompt = true;
            self.prefer_tray = true;
            self.save_tree_state();
        }
        self.cancel_close_prompt(window, cx);
        window.minimize_window();
    }

    pub(super) fn render_close_prompt(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self
            .close_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.visible);
        if let Some(prompt) = &self.close_prompt {
            self.last_close_prompt_unavailable
                .set(prompt.tray_unavailable);
        }
        let tray_unavailable = self.close_prompt.as_ref().map_or_else(
            || self.last_close_prompt_unavailable.get(),
            |p| p.tray_unavailable,
        );
        let connecting = self
            .close_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.registration.is_some());
        let focus = self
            .close_prompt
            .as_ref()
            .map(|prompt| prompt.focus.clone());
        let remember_choice = self
            .close_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.remember_choice);
        let prefer_tray = self.prefer_tray && !tray_unavailable;
        let on_tray = Rc::new(cx.listener(|this, _, window, cx| this.close_to_tray(window, cx)));
        let on_quit = Rc::new(cx.listener(|this, _, window, cx| {
            this.quit_desktop(window, cx);
        }));
        let on_cancel = Rc::new(cx.listener(|this, _, window, cx| {
            this.cancel_close_prompt(window, cx);
        }));
        let on_remember = Rc::new(cx.listener(|this, _: &ClickEvent, _, cx| {
            if let Some(prompt) = &mut this.close_prompt {
                prompt.remember_choice = !prompt.remember_choice;
                cx.notify();
            }
        }));
        let on_tab = Rc::new(cx.listener(|this, _: &Tab, window, cx| {
            if let Some(prompt) = &this.close_prompt {
                navigate_modal(&prompt.focus, window, cx, false);
            }
        }));
        let on_tab_prev = Rc::new(cx.listener(|this, _: &TabPrev, window, cx| {
            if let Some(prompt) = &this.close_prompt {
                navigate_modal(&prompt.focus, window, cx, true);
            }
        }));

        animated_presence(
            "close-prompt-presence",
            open,
            DURATION_STANDARD,
            DURATION_FAST,
            move |progress, is_open| {
                let on_tray = Rc::clone(&on_tray);
                let on_quit = Rc::clone(&on_quit);
                let on_cancel = Rc::clone(&on_cancel);
                let on_remember = Rc::clone(&on_remember);
                let on_tab = Rc::clone(&on_tab);
                let on_tab_prev = Rc::clone(&on_tab_prev);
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
                            .border_color(rgb(palette().border))
                            .bg(rgb(palette().panel))
                            .shadow_lg()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette().text))
                                    .child("关闭 Quaker"),
                            )
                            .child(div().text_xs().text_color(rgb(palette().muted)).child(
                                if cfg!(target_os = "linux") { "收起后可从系统托盘恢复窗口。后台和已启动的项目会继续运行。" } else { "可最小化窗口，或退出桌面。后台和已启动的项目会继续运行。" },
                            ))
                            .child(animated_collapse(
                                "close-prompt-tray-err",
                                tray_unavailable,
                                DURATION_FAST,
                                div()
                                    .text_xs()
                                    .text_color(rgb(palette().danger))
                                    .child("无法连接系统托盘。可以重试，或选择退出 Quaker。"),
                            ))
                            .child(div().flex().child(remember_close_checkbox(
                                remember_choice,
                                is_open,
                                move |event, window, cx| on_remember(event, window, cx),
                            )))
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
                                        } else if cfg!(target_os = "linux") {
                                            "收起到托盘"
                                        } else {
                                            "最小化窗口"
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

    #[cfg(target_os = "linux")]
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
                prefer_tray: self.prefer_tray,
                skip_close_prompt: self.skip_close_prompt,
                update: self.update_ui.snapshot_for_resume(),
            },
        });
    }
}

fn remember_close_checkbox(
    checked: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let c = palette();
    with_focus_visible(move |show_focus| {
        div()
            .id("remember-close-choice")
            .flex()
            .items_center()
            .gap_2()
            .px_1()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(rgba(0x00000000))
            .text_xs()
            .text_color(rgb(c.text))
            .when(enabled, |row| {
                row.tab_index(0)
                    .when(show_focus, |row| {
                        row.focus(move |style| style.border_color(rgb(c.accent)))
                    })
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(c.hover)))
                    .on_click(on_click)
            })
            .child(
                div()
                    .w(ui_length(14.))
                    .h(ui_length(14.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(if checked { c.accent } else { c.muted }))
                    .when(checked, |box_el| {
                        box_el
                            .bg(rgb(c.accent))
                            .child(svg_icon("icons/check.svg", 10., c.white))
                    }),
            )
            .child("不再提醒")
            .into_any_element()
    })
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
