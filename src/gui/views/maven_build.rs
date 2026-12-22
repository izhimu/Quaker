use gpui::{Context, Div, Entity, SharedString, div, prelude::*, rgb};
use crate::{BuildChange, BuildPreferences, BuildPreferencesView, KotlinMode, Runner};

use super::{
    NotificationKind, QuakerApp,
    settings::{settings_card, settings_notice_banner},
};
use perch_ui::TextInput;
use crate::gui::{
    components::{secondary_button, segmented_bar, segmented_tab},
    theme::{palette, ui_length},
};

#[derive(Clone, PartialEq)]
enum EditField {
    JavaHome,
    Profile,
    Env(Option<String>),
}

struct BuildEditor {
    field: EditField,
    name: Option<Entity<TextInput>>,
    value: Entity<TextInput>,
}

#[derive(Default)]
pub(super) struct BuildSettingsUi {
    project_id: Option<String>,
    picker_open: bool,
    busy: bool,
    view: Option<BuildPreferencesView>,
    error: Option<String>,
    details_open: bool,
    editor: Option<BuildEditor>,
}

impl BuildSettingsUi {
    pub(super) fn clear_deleted_project(&mut self, project_id: &str) {
        if self.project_id.as_deref() == Some(project_id) {
            self.project_id = None;
            self.editor = None;
            self.view = None;
            self.picker_open = false;
        }
    }
}

impl QuakerApp {
    pub(super) fn load_maven_build_settings(&mut self, cx: &mut Context<Self>) {
        if self.maven_build.busy {
            return;
        }
        if self.maven_build.project_id.as_ref().is_some_and(|id| {
            !self
                .projects
                .iter()
                .any(|p| &p.id == id && matches!(p.kind.as_str(), "maven" | "gradle"))
        }) {
            self.maven_build.project_id = None;
        }
        self.maven_build.editor = None;
        self.maven_build.view = None;
        self.maven_build.picker_open = false;
        self.request_maven_settings(None, cx);
    }

    fn request_maven_settings(&mut self, change: Option<BuildChange>, cx: &mut Context<Self>) {
        if self.maven_build.busy {
            return;
        }
        let Some(client) = self.client.clone() else {
            self.maven_build.error = Some("请先连接 Quaker 后台".into());
            cx.notify();
            return;
        };
        let saved = change.is_some();
        let refresh_tools = matches!(
            change,
            Some(BuildChange::Runner(_) | BuildChange::JavaHome(_))
        );
        let project_id = self.maven_build.project_id.clone();
        self.maven_build.busy = true;
        self.maven_build.error = None;
        let task = cx
            .background_executor()
            .spawn(async move { client.maven_preferences(project_id.as_deref(), change) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.maven_build.busy = false;
                match result {
                    Ok(view) => {
                        this.maven_build.view = Some(view);
                        if saved {
                            this.maven_build.editor = None;
                            this.settings_feedback = Some((
                                NotificationKind::Info,
                                "构建设置已保存，下次启动时生效".into(),
                            ));
                        }
                        if refresh_tools {
                            this.check_environments(false, cx);
                        }
                    }
                    Err(error) => this.maven_build.error = Some(error.message),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_build_scope(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.maven_build.project_id = id;
        self.load_maven_build_settings(cx);
    }

    pub(super) fn render_maven_build_settings(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.maven_build;
        let scope = state
            .project_id
            .as_ref()
            .and_then(|id| self.projects.iter().find(|p| p.id == *id));
        let enabled = self.connected && !state.busy;
        let c = palette();
        let is_gradle_scope = scope.is_some_and(|p| p.kind == "gradle");
        let mut card = settings_card("JVM（Maven / Gradle）与 Kotlin 构建").child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child("应用范围")
                .child(secondary_button(
                    "maven-build-scope",
                    None,
                    scope.map_or_else(|| "全局默认".into(), |p| p.name.clone().into()),
                    enabled,
                    cx.listener(|this, _, _, cx| {
                        this.maven_build.picker_open = !this.maven_build.picker_open;
                        cx.notify();
                    }),
                )),
        );
        if state.picker_open {
            let mut list = div()
                .id("maven-build-scopes")
                .max_h(ui_length(180.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .items_start()
                .gap_1()
                .child(secondary_button(
                    "maven-scope-global",
                    None,
                    "全局默认".into(),
                    enabled,
                    cx.listener(|this, _, _, cx| this.choose_build_scope(None, cx)),
                ));
            for project in self
                .projects
                .iter()
                .filter(|p| matches!(p.kind.as_str(), "maven" | "gradle"))
            {
                let id = project.id.clone();
                list = list.child(secondary_button(
                    SharedString::from(format!("maven-scope-{id}")),
                    None,
                    format!("{} · {}", project.name, project.path).into(),
                    enabled,
                    cx.listener(move |this, _, _, cx| {
                        this.choose_build_scope(Some(id.clone()), cx)
                    }),
                ));
            }
            card = card.child(list);
        }
        if let Some(project) = scope {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(rgb(c.muted))
                    .child(project.path.clone()),
            );
        }
        if let Some(error) = &state.error {
            card = card
                .child(settings_notice_banner(true, error.clone()))
                .child(secondary_button(
                    "maven-build-reload",
                    None,
                    "重新读取".into(),
                    enabled,
                    cx.listener(|this, _, _, cx| this.load_maven_build_settings(cx)),
                ));
        }
        let Some(view) = &state.view else {
            return card.when(state.busy, |card| card.child("正在读取构建设置…"));
        };
        let local = state.project_id.is_some();
        let prefs = if local { &view.local } else { &view.global };
        if !is_gradle_scope {
            let mut runners = vec![
                (
                    "自动（优先 Wrapper）",
                    BuildChange::Runner(Some(Runner::Auto)),
                ),
                ("mvnd", BuildChange::Runner(Some(Runner::Mvnd))),
            ];
            if local {
                runners.insert(0, ("继承全局", BuildChange::Runner(None)));
            }
            let selected = if local {
                prefs.runner
            } else {
                Some(prefs.runner.unwrap_or_default())
            };
            card = card.child(self.build_option_row(
                "maven-runner",
                "Maven 构建工具",
                runners,
                BuildChange::Runner(selected),
                cx,
            ));
        }
        for (id, label, mode, build_change) in [
            (
                "kotlin-incremental",
                "Kotlin 增量编译",
                prefs.kotlin_incremental,
                BuildChange::KotlinIncremental as fn(_) -> _,
            ),
            (
                "kotlin-daemon",
                "Kotlin 编译守护进程",
                prefs.kotlin_daemon,
                BuildChange::KotlinDaemon,
            ),
        ] {
            let mut choices = vec![
                ("跟随项目", build_change(Some(KotlinMode::Project))),
                ("开启", build_change(Some(KotlinMode::On))),
                ("关闭", build_change(Some(KotlinMode::Off))),
            ];
            if local {
                choices.insert(0, ("继承全局", build_change(None)));
            }
            let selected = if local {
                mode
            } else {
                Some(mode.unwrap_or(KotlinMode::Project))
            };
            card =
                card.child(self.build_option_row(id, label, choices, build_change(selected), cx));
        }
        card = card.child(secondary_button(
            "maven-build-details",
            None,
            if state.details_open {
                "收起 JDK、Profile 与环境变量"
            } else {
                "配置 JDK、Profile 与环境变量"
            }
            .into(),
            enabled,
            cx.listener(|this, _, _, cx| {
                this.maven_build.details_open = !this.maven_build.details_open;
                cx.notify();
            }),
        ));
        if state.details_open {
            card = card.child(self.build_details(prefs, &view.global, local, cx));
        }
        card
    }

    fn open_build_editor(&mut self, field: EditField, value: &str, cx: &mut Context<Self>) {
        let hint = match field {
            EditField::JavaHome => "JDK 绝对路径",
            EditField::Profile => "Spring profile",
            EditField::Env(_) => "新值（可以为空）",
        };
        self.maven_build.editor = Some(BuildEditor {
            name: matches!(field, EditField::Env(None))
                .then(|| cx.new(|cx| TextInput::new(cx, "", "变量名"))),
            field,
            value: cx.new(|cx| TextInput::new(cx, value, hint)),
        });
        cx.notify();
    }

    fn save_build_editor(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.maven_build.editor else {
            return;
        };
        let value = editor.value.read(cx).text();
        let change = match &editor.field {
            EditField::JavaHome => BuildChange::JavaHome(Some(value.into())),
            EditField::Profile => BuildChange::Profile(Some(value)),
            EditField::Env(key) => {
                let key = key
                    .clone()
                    .or_else(|| editor.name.as_ref().map(|i| i.read(cx).text()))
                    .unwrap_or_default();
                BuildChange::Env {
                    key,
                    value: Some(value),
                }
            }
        };
        self.request_maven_settings(Some(change), cx);
    }

    fn build_details(
        &self,
        prefs: &BuildPreferences,
        global: &BuildPreferences,
        local: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = self.connected && !self.maven_build.busy;
        let mut details = div().flex().flex_col().gap_2();
        let path =
            |prefs: &BuildPreferences| prefs.java_home.as_ref().map(|p| p.display().to_string());
        for (id, label, field, value, inherited, default, reset) in [
            (
                "java-home",
                "JDK 路径",
                EditField::JavaHome,
                path(prefs),
                path(global),
                "自动检测",
                BuildChange::JavaHome(None),
            ),
            (
                "spring-profile",
                "默认 Spring profile",
                EditField::Profile,
                prefs.profile.clone(),
                global.profile.clone(),
                "dev",
                BuildChange::Profile(None),
            ),
        ] {
            let display = value.clone().unwrap_or_else(|| {
                if local {
                    format!("继承全局 · {}", inherited.as_deref().unwrap_or(default))
                } else {
                    default.to_owned()
                }
            });
            let explicit = value.is_some();
            let mut row = div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .child(format!("{label} · {display}")),
                )
                .child(secondary_button(
                    (id, 0usize),
                    None,
                    "编辑".into(),
                    enabled,
                    cx.listener(move |this, _, _, cx| {
                        this.open_build_editor(field.clone(), value.as_deref().unwrap_or(""), cx)
                    }),
                ));
            if explicit {
                row = row.child(secondary_button(
                    (id, 1usize),
                    None,
                    if local {
                        "继承全局"
                    } else {
                        "恢复默认"
                    }
                    .into(),
                    enabled,
                    cx.listener(move |this, _, _, cx| {
                        this.request_maven_settings(Some(reset.clone()), cx)
                    }),
                ));
            }
            details = details.child(row);
        }
        details = details.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child("环境变量")
                .child(secondary_button(
                    "maven-env-add",
                    None,
                    "添加变量".into(),
                    enabled,
                    cx.listener(|this, _, _, cx| {
                        this.open_build_editor(EditField::Env(None), "", cx)
                    }),
                )),
        );
        let keys: std::collections::BTreeSet<_> =
            global.env_keys.iter().chain(&prefs.env_keys).collect();
        for (index, key) in keys.into_iter().enumerate() {
            let explicit = prefs.env_keys.binary_search(key).is_ok();
            let name = key.clone();
            let mut row = div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().min_w_0().text_sm().child(if explicit {
                    key.clone()
                } else {
                    format!("{key} · 继承全局")
                }))
                .child(secondary_button(
                    ("env-edit", index),
                    None,
                    if explicit { "设置新值" } else { "覆盖" }.into(),
                    enabled,
                    cx.listener(move |this, _, _, cx| {
                        this.open_build_editor(EditField::Env(Some(name.clone())), "", cx)
                    }),
                ));
            if explicit {
                let key = key.clone();
                row = row.child(secondary_button(
                    ("env-remove", index),
                    None,
                    "移除".into(),
                    enabled,
                    cx.listener(move |this, _, _, cx| {
                        this.request_maven_settings(
                            Some(BuildChange::Env {
                                key: key.clone(),
                                value: None,
                            }),
                            cx,
                        )
                    }),
                ));
            }
            details = details.child(row);
        }
        if let Some(editor) = &self.maven_build.editor {
            let label = match &editor.field {
                EditField::JavaHome => "编辑 JDK 路径".into(),
                EditField::Profile => "编辑默认 Spring profile".into(),
                EditField::Env(key) => key.as_ref().map_or("添加环境变量".into(), |key| {
                    format!("设置 {key} 的新值")
                }),
            };
            details = details.child(div().text_sm().child(label));
            if let Some(input) = &editor.name {
                details = details.child(input.clone());
            }
            details = details.child(editor.value.clone()).child(
                div()
                    .flex()
                    .gap_2()
                    .child(secondary_button(
                        "maven-editor-save",
                        None,
                        "保存".into(),
                        enabled,
                        cx.listener(|this, _, _, cx| this.save_build_editor(cx)),
                    ))
                    .child(secondary_button(
                        "maven-editor-cancel",
                        None,
                        "取消".into(),
                        enabled,
                        cx.listener(|this, _, _, cx| {
                            this.maven_build.editor = None;
                            cx.notify();
                        }),
                    )),
            );
        }
        details
    }

    fn build_option_row(
        &self,
        id: &'static str,
        label: &'static str,
        choices: Vec<(&'static str, BuildChange)>,
        selected: BuildChange,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = self.connected && !self.maven_build.busy;
        let index = choices
            .iter()
            .position(|(_, value)| *value == selected)
            .unwrap_or(0);
        let tabs = choices
            .into_iter()
            .enumerate()
            .map(|(i, (name, value))| {
                let active = value == selected;
                segmented_tab(
                    (id, i),
                    name,
                    value == selected,
                    enabled,
                    24.,
                    cx.listener(move |this, _, _, cx| {
                        if !active {
                            this.request_maven_settings(Some(value.clone()), cx);
                        }
                    }),
                )
                .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(div().text_sm().child(label))
            .child(segmented_bar(id, index, palette().background, tabs))
    }
}
