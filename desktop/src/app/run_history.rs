use std::rc::Rc;

use gpui::{Context, FocusHandle, Hsla, Window, div, prelude::*, rgb, rgba};

use super::{QuakerApp, Tab, TabPrev, navigate_modal};
use crate::{
    components::{danger_button, secondary_button},
    ipc::Run,
    motion::{
        DURATION_FAST, DURATION_MICRO, DURATION_STANDARD, animated_collapse, animated_presence,
        lerp_px,
    },
    theme::{BORDER, DANGER, MUTED, PANEL, TEXT, ui_length},
};

pub(super) struct RunDeletion {
    run: Run,
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    pending: bool,
    error: Option<String>,
}

impl QuakerApp {
    pub(super) fn request_run_deletion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(run) = self.selected_run().filter(|run| run.can_delete()).cloned() else {
            return;
        };
        if !self.connected || self.run_deletion.is_some() {
            return;
        }
        self.close_overlays();
        let focus = cx.focus_handle();
        let previous_focus = window.focused(cx);
        window.focus(&focus);
        self.run_deletion = Some(RunDeletion {
            run,
            focus,
            previous_focus,
            pending: false,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn cancel_run_deletion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .run_deletion
            .as_ref()
            .is_some_and(|dialog| !dialog.pending)
            && let Some(dialog) = self.run_deletion.take()
        {
            if self.close_prompt.is_none() {
                window.focus(dialog.previous_focus.as_ref().unwrap_or(&self.tree_focus));
            }
            cx.notify();
        }
    }

    fn confirm_run_deletion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(dialog), Some(client)) = (self.run_deletion.as_mut(), self.client.clone()) else {
            return;
        };
        if dialog.pending {
            return;
        }
        dialog.pending = true;
        dialog.error = None;
        let run = dialog.run.clone();
        cx.notify();
        let task = cx.background_executor().spawn({
            let run = run.clone();
            async move { client.delete_run(&run.config_id, &run.id) }
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    let Some(dialog) = this.run_deletion.as_mut() else {
                        return;
                    };
                    dialog.pending = false;
                    let (is_warning, message) = match result {
                        Ok(reply) if reply.cleanup_pending => (
                            true,
                            "运行记录已删除。后台将在下次启动时重试清理日志。",
                        ),
                        Ok(_) => (false, "运行记录和日志已删除。"),
                        Err(error) if error.code == "NOT_FOUND" => (true, "这条运行记录已不存在。"),
                        Err(error) => {
                            dialog.error = Some(error.message);
                            cx.notify();
                            return;
                        }
                    };
                    this.cancel_run_deletion(window, cx);
                    if is_warning {
                        this.set_warning(message);
                    } else {
                        this.set_notice(message);
                    }
                    if this.selected_config_id.as_deref() == Some(run.config_id.as_str()) {
                        this.runs.retain(|entry| entry.id != run.id);
                        if this.selected_run_id.as_deref() == Some(run.id.as_str()) {
                            this.selected_run_id = None;
                            this.logs_generation += 1;
                            this.logs = None;
                            this.logs_loading = false;
                        }
                        this.load_runs(cx);
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(super) fn render_run_deletion(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.run_deletion.is_some();
        if let Some(dialog) = &self.run_deletion {
            *self.last_run_deletion.borrow_mut() =
                Some((dialog.run.id.clone(), dialog.error.clone()));
        }
        let Some((run_id, error_msg)) = self
            .run_deletion
            .as_ref()
            .map(|dialog| (dialog.run.id.clone(), dialog.error.clone()))
            .or_else(|| self.last_run_deletion.borrow().clone())
        else {
            return div().into_any_element();
        };
        let pending = self
            .run_deletion
            .as_ref()
            .is_some_and(|dialog| dialog.pending);
        let focus = self.run_deletion.as_ref().map(|dialog| dialog.focus.clone());
        let on_cancel = Rc::new(cx.listener(|this, _, window, cx| {
            this.cancel_run_deletion(window, cx)
        }));
        let on_confirm = Rc::new(cx.listener(|this, _, window, cx| {
            this.confirm_run_deletion(window, cx)
        }));
        let on_tab = Rc::new(cx.listener(|this, _: &Tab, window, cx| {
            if let Some(dialog) = &this.run_deletion {
                navigate_modal(&dialog.focus, window, cx, false);
            }
        }));
        let on_tab_prev = Rc::new(cx.listener(|this, _: &TabPrev, window, cx| {
            if let Some(dialog) = &this.run_deletion {
                navigate_modal(&dialog.focus, window, cx, true);
            }
        }));

        animated_presence(
            "delete-run-modal-presence",
            open,
            DURATION_STANDARD,
            DURATION_MICRO,
            move |progress, is_open| {
                let on_cancel = Rc::clone(&on_cancel);
                let on_confirm = Rc::clone(&on_confirm);
                let on_tab = Rc::clone(&on_tab);
                let on_tab_prev = Rc::clone(&on_tab_prev);
                let focus = focus.clone();
                let run_id = run_id.clone();
                let err_text = error_msg.clone().unwrap_or_default();

                div()
                    .id("delete-run-backdrop")
                    .absolute()
                    .inset_0()
                    .p_5()
                    .bg(Hsla::from(rgba(0x00000077)).opacity(progress))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(is_open, |backdrop| backdrop.occlude())
                    .child(
                        div()
                            .id("delete-run-dialog")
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
                            .w(ui_length(400.))
                            .max_w_full()
                            .p_5()
                            .rounded_lg()
                            .border_1()
                            .border_color(rgb(BORDER))
                            .bg(rgb(PANEL))
                            .shadow_lg()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(TEXT))
                                    .child("删除运行记录？"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child("这条运行记录及其构建输出、标准输出和标准错误将永久删除。"),
                            )
                            .child(
                                div()
                                    .font_family("monospace")
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .truncate()
                                    .child(run_id),
                            )
                            .child(animated_collapse(
                                "delete-run-error-collapse",
                                error_msg.is_some(),
                                DURATION_FAST,
                                div()
                                    .text_xs()
                                    .text_color(rgb(DANGER))
                                    .child(err_text),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(secondary_button(
                                        "cancel-run-delete",
                                        None,
                                        "取消".into(),
                                        is_open && !pending,
                                        move |event, window, cx| on_cancel(event, window, cx),
                                    ))
                                    .child(danger_button(
                                        "confirm-run-delete",
                                        if pending {
                                            "正在删除…"
                                        } else {
                                            "删除"
                                        }
                                        .into(),
                                        is_open && !pending,
                                        move |event, window, cx| on_confirm(event, window, cx),
                                    )),
                            ),
                    )
                    .into_any_element()
            },
        )
        .into_any_element()
    }
}
