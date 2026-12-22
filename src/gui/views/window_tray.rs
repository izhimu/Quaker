use std::{rc::Rc, time::Duration};

use futures_lite::future::race;
use gpui::{
    App, ClickEvent, Context, FocusHandle, FontWeight, IntoElement, MouseButton, SharedString,
    Task, Window, WindowBounds, div, prelude::*,
};

use super::{QuakerApp, Tab, TabPrev, navigate_modal, settings::UpdateResumeSnapshot};
use crate::gui::theme::ui_length;
use perch_ui::{
    Color, IconName, ThemePalette,
    components::{ButtonSize, ButtonVariant, apply_stateful_corners, button, button_with_spinner},
    icons::svg_icon,
    motion::{
        DURATION_FAST, DURATION_STANDARD, animated_collapse, animated_presence, lerp_px,
        with_focus_visible,
    },
};

pub(super) struct ClosePrompt {
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    registration: Option<Task<()>>,
    tray_unavailable: bool,
    visible: bool,
    remember_choice: bool,
}

pub struct WindowResume {
    pub bounds: WindowBounds,
    selected_config: Option<String>,
    drafts: Vec<ArgumentDraftSnapshot>,
    prefer_tray: bool,
    skip_close_prompt: bool,
    update: Option<UpdateResumeSnapshot>,
}

struct ArgumentDraftSnapshot {
    key: String,
    args: Vec<String>,
    inherit: bool,
}

impl QuakerApp {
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
        self.sync_window_dimensions(window);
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
            window.focus(&prompt.focus, cx);
        }
        self.close_prompt = Some(prompt);
        if skip_prompt {
            self.close_to_tray(window, cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn quit_desktop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_window_dimensions(window);
        let remember = self
            .close_prompt
            .take()
            .is_some_and(|prompt| prompt.remember_choice);
        if remember {
            self.skip_close_prompt = true;
            self.prefer_tray = false;
        }
        self.save_tree_state();
        self.instance_requests.request_quit();
        self.cancel_window_tasks(window, cx);
        window.remove_window();
        #[cfg(target_os = "macos")]
        cx.quit();
    }

    pub(super) fn cancel_close_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prompt) = self.close_prompt.take() {
            if prompt.visible {
                window.focus(prompt.previous_focus.as_ref().unwrap_or(&self.tree_focus), cx);
            }
            cx.notify();
        }
    }

    fn finish_hide_to_resident_tray(
        &mut self,
        remember_choice: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_window_dimensions(window);
        if remember_choice {
            self.skip_close_prompt = true;
            self.prefer_tray = true;
        }
        self.save_tree_state();
        self.close_prompt = None;
        self.send_to_tray(window, cx);
        self.cancel_window_tasks(window, cx);
        window.remove_window();
    }

    fn close_to_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.close_prompt.as_mut() else {
            return;
        };
        let remember_choice = prompt.remember_choice;

        // Fast path: the resident system tray is already online across Linux, Windows, and macOS.
        if self.tray_controller.is_available() {
            self.finish_hide_to_resident_tray(remember_choice, window, cx);
            return;
        }

        if prompt.registration.is_some() {
            return;
        }
        prompt.tray_unavailable = false;
        let controller = self.tray_controller.clone();
        let timeout = cx.background_executor().timer(Duration::from_secs(2));
        prompt.registration = Some(cx.spawn_in(window, async move |view, cx| {
            let ok = race(controller.ensure_registered(), async move {
                timeout.await;
                false
            })
            .await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |view, cx| {
                    let Some(prompt) = view.close_prompt.as_mut() else {
                        return;
                    };
                    let remember = prompt.remember_choice;
                    let _completed = prompt.registration.take();
                    if ok {
                        view.finish_hide_to_resident_tray(remember, window, cx);
                    } else if cfg!(not(target_os = "linux")) {
                        // Fallback if OS tray creation was blocked: minimize to taskbar instead of losing the window.
                        if remember {
                            view.skip_close_prompt = true;
                            view.prefer_tray = true;
                            view.save_tree_state();
                        }
                        view.cancel_close_prompt(window, cx);
                        window.minimize_window();
                    } else {
                        prompt.tray_unavailable = true;
                        if !prompt.visible {
                            prompt.visible = true;
                            prompt.remember_choice = false;
                            prompt.previous_focus = window.focused(cx);
                            window.focus(&prompt.focus, cx);
                        }
                        cx.notify();
                    }
                });
            });
        }));
        cx.notify();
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
        let tray_supported = self.tray_controller.is_available() || cfg!(target_os = "linux");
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

        let p = perch_ui::theme::palette();
        let inner_corners = self.window_inner_corners;
        animated_presence(
            "close-prompt-presence",
            open,
            DURATION_STANDARD,
            DURATION_FAST,
            move |progress, is_open| {
                let on_tray = Rc::clone(&on_tray);
                let on_quit = Rc::clone(&on_quit);
                let on_cancel_backdrop = Rc::clone(&on_cancel);
                let on_cancel_btn = Rc::clone(&on_cancel);
                let on_remember = Rc::clone(&on_remember);
                let on_tab = Rc::clone(&on_tab);
                let on_tab_prev = Rc::clone(&on_tab_prev);
                let focus = focus.clone();

                let prog = progress.clamp(0.0, 1.0);
                let scrim_c = p.scrim.alpha(p.scrim.a * prog);
                let title_text = format!("关闭 {}", crate::gui::APP_NAME);
                let body_text = if tray_supported {
                    "收起后 Quaker 将常驻系统托盘，后台与已启动的服务继续运行，方便随时恢复窗口。"
                } else {
                    "当前桌面未检测到系统托盘，可选择最小化窗口或直接退出 Quaker。"
                };
                let tray_err_text = "无法连接系统托盘服务，可以重试连接，或选择直接退出。";
                let tray_btn_label: SharedString = if connecting {
                    "正在连接托盘…".into()
                } else if tray_supported {
                    "收起到托盘".into()
                } else {
                    "最小化窗口".into()
                };

                let tray_variant = if prefer_tray {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Outline
                };
                let quit_variant = if prefer_tray {
                    ButtonVariant::Outline
                } else {
                    ButtonVariant::Primary
                };

                apply_stateful_corners(
                    div().id("close-prompt-backdrop").absolute().inset_0(),
                    inner_corners,
                )
                .p(ui_length(20.))
                .bg(scrim_c)
                .flex()
                .items_center()
                .justify_center()
                .when(is_open, |backdrop| {
                    backdrop.occlude().on_click(move |ev, win, cx| {
                        if !connecting {
                            on_cancel_backdrop(ev, win, cx);
                        }
                    })
                })
                .child(
                    div()
                        .id("close-prompt")
                        .when_some(focus, |el, focus| el.track_focus(&focus))
                        .tab_group()
                        .tab_stop(false)
                        .opacity(prog)
                        .mt(lerp_px(10., 0., prog))
                        .when(is_open, |card| {
                            card.on_action(move |action, window, cx| on_tab(action, window, cx))
                                .on_action(move |action, window, cx| {
                                    on_tab_prev(action, window, cx)
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(|_, _, cx| {
                                    cx.stop_propagation();
                                })
                        })
                        .w(ui_length(440.))
                        .max_w_full()
                        .px(ui_length(22.))
                        .py(ui_length(18.))
                        .rounded(ui_length(p.radius_lg))
                        .border_1()
                        .border_color(p.border_strong.to_hsla())
                        .bg(p.surface)
                        .shadow_xl()
                        .flex()
                        .flex_col()
                        .gap(ui_length(14.))
                        .child(
                            div()
                                .text_size(ui_length(15.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.text.to_hsla())
                                .child(title_text),
                        )
                        .child(
                            div()
                                .text_size(ui_length(12.5))
                                .text_color(p.muted.to_hsla())
                                .child(body_text),
                        )
                        .child(animated_collapse(
                            "close-prompt-tray-err",
                            tray_unavailable,
                            DURATION_FAST,
                            div()
                                .px(ui_length(10.))
                                .py(ui_length(8.))
                                .rounded(ui_length(p.radius_sm))
                                .bg(p.danger.alpha(0.10))
                                .border_1()
                                .border_color(p.danger.alpha(0.32).to_hsla())
                                .text_size(ui_length(12.))
                                .text_color(p.danger.to_hsla())
                                .child(tray_err_text),
                        ))
                        .child(div().flex().child(remember_close_checkbox(
                            &p,
                            remember_choice,
                            is_open && !connecting,
                            move |event, window, cx| on_remember(event, window, cx),
                        )))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(ui_length(8.))
                                .pt(ui_length(2.))
                                .child(button(
                                    "cancel-close",
                                    &p,
                                    "取消",
                                    ButtonVariant::Ghost,
                                    ButtonSize::Small,
                                    None,
                                    false,
                                    !is_open || connecting,
                                    None,
                                    move |event, window, cx| on_cancel_btn(event, window, cx),
                                ))
                                .child(button(
                                    "confirm-quit",
                                    &p,
                                    format!("退出 {}", crate::gui::APP_NAME),
                                    quit_variant,
                                    ButtonSize::Small,
                                    None,
                                    false,
                                    !is_open,
                                    None,
                                    move |event, window, cx| on_quit(event, window, cx),
                                ))
                                .child(button_with_spinner(
                                    "confirm-tray",
                                    &p,
                                    tray_btn_label,
                                    tray_variant,
                                    ButtonSize::Small,
                                    connecting.then_some(IconName::Refresh),
                                    connecting,
                                    false,
                                    !is_open || connecting,
                                    None,
                                    move |event, window, cx| on_tray(event, window, cx),
                                )),
                        ),
                )
                .into_any_element()
            },
        )
    }

    fn send_to_tray(&self, window: &Window, cx: &App) {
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
        let _ = self.hidden_window.send(WindowResume {
            bounds: window.window_bounds(),
            selected_config: self.selected_config_id.clone(),
            drafts,
            prefer_tray: self.prefer_tray,
            skip_close_prompt: self.skip_close_prompt,
            update: self.update_ui.snapshot_for_resume(),
        });
    }
}

fn remember_close_checkbox(
    p: &ThemePalette,
    checked: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = *p;
    with_focus_visible(move |show_focus| {
        div()
            .id("remember-close-choice")
            .flex()
            .items_center()
            .gap(ui_length(8.))
            .px(ui_length(4.))
            .py(ui_length(4.))
            .rounded(ui_length(p.radius_sm))
            .border_1()
            .border_color(Color::TRANSPARENT.to_hsla())
            .text_size(ui_length(12.))
            .text_color(p.text.to_hsla())
            .when(enabled, |row| {
                row.tab_index(0)
                    .when(show_focus, |row| {
                        row.focus(move |style| style.border_color(p.accent.to_hsla()))
                    })
                    .cursor_pointer()
                    .hover(move |style| style.bg(p.hover))
                    .on_click(on_click)
            })
            .child(
                div()
                    .w(ui_length(15.))
                    .h(ui_length(15.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(ui_length(4.))
                    .border_1()
                    .border_color(if checked {
                        p.accent.to_hsla()
                    } else {
                        p.border_strong.to_hsla()
                    })
                    .when(checked, |box_el| {
                        box_el
                            .bg(p.accent)
                            .child(svg_icon(IconName::Check, 10.5, p.on_accent))
                    }),
            )
            .child("记住我的选择")
            .into_any_element()
    })
}
