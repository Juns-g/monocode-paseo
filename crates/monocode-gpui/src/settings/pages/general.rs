//! GeneralPage and UpdateRow.
use crate::notifications::updater::{self, Action};
use crate::settings::{
    SettingsView,
    widgets::{primary_button, secondary_button},
};
use crate::theme::*;
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

impl SettingsView {
    pub(super) fn general_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = self.prefs.clone();
        let alerts = vec![
            self.row(
                Some("sounds"),
                true,
                crate::i18n::t("Sounds"),
                Some("Play sounds for activity, completed turns, and updates.".into()),
                vec![
                    self.toggle("sounds", "Sounds", p.sounds, false, cx, |this, on, cx| {
                        this.update(cx, |p| p.sounds = on)
                    }),
                ],
            ),
            self.row(
                Some("notifications"),
                false,
                crate::i18n::t("Notifications"),
                Some("Alert when reminders are due or agents finish or need input.".into()),
                {
                    let mut controls = self.notification_permission_controls(cx);
                    controls.push(self.toggle(
                        "notifications",
                        "Notifications",
                        p.notifications,
                        false,
                        cx,
                        |this, on, cx| {
                            this.update(cx, |p| p.notifications = on);
                            if on {
                                this.probe_notification_permission(true, cx);
                            }
                        },
                    ));
                    controls
                },
            ),
        ];
        let language = crate::i18n::language().to_owned();
        let mut workspace = vec![
            self.row(
                Some("file-tabs"),
                true,
                crate::i18n::t("File tabs"),
                Some("Choose where files open.".into()),
                vec![self.segmented(
                    "file-tabs",
                    "File tabs",
                    &p.file_tabs,
                    &[("pane", "Beside chat"), ("workspace", "Top bar")],
                    cx,
                    |this, v, cx| this.update(cx, |p| p.file_tabs = v.into()),
                )],
            ),
            self.row(
                Some("file-word-wrap"),
                false,
                crate::i18n::t("Word wrap"),
                Some("Wrap long lines to fit the editor.".into()),
                vec![self.toggle(
                    "file-word-wrap",
                    "Word wrap",
                    p.file_word_wrap,
                    false,
                    cx,
                    |this, on, cx| this.update(cx, |p| p.file_word_wrap = on),
                )],
            ),
            self.row(
                Some("tab-animations"),
                false,
                crate::i18n::t("Tab animations"),
                Some("Animate tabs as they open and close.".into()),
                vec![self.toggle(
                    "tab-animations",
                    "Tab animations",
                    p.tab_animations,
                    false,
                    cx,
                    |this, on, cx| this.update(cx, |p| p.tab_animations = on),
                )],
            ),
            self.row(
                Some("session-title-header"),
                false,
                crate::i18n::t("Session title header"),
                Some(crate::i18n::t("Auto shows the session title when more than six tabs are visible.").into()),
                vec![self.segmented(
                    "session-title-header",
                    "Session title header",
                    &p.session_title_header,
                    &[("auto", "Auto"), ("tabs", "Tab strip"), ("compact", "Compact title")],
                    cx,
                    |this, value, cx| this.update(cx, |p| p.session_title_header = value.into()),
                )],
            ),
            self.row(
                Some("notes"),
                false,
                crate::i18n::t("Notes"),
                Some("Show Notes in project navigation. Mention saved notes with @note.".into()),
                vec![
                    self.toggle("notes", "Notes", p.notes, false, cx, |this, on, cx| {
                        this.update(cx, |p| p.notes = on)
                    }),
                ],
            ),
        ];
        if crate::paseo_host::project_ui(&p) {
            let hosts: Vec<crate::paseo_host::RemoteHostInfo> = p
                .extra
                .get(crate::paseo_host::PASEO_HOSTS)
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            if hosts.len() > 1 {
                let mut options: Vec<(String, gpui::SharedString, Option<AnyElement>)> =
                    Vec::with_capacity(hosts.len() + 1);
                options.push((
                    String::new(),
                    crate::i18n::t("Follow current project").into(),
                    None,
                ));
                for host in &hosts {
                    if !crate::shell::footer_status::host_enabled(host) {
                        continue;
                    }
                    let Some(server_id) = host.server_id.clone() else {
                        continue;
                    };
                    options.push((
                        server_id,
                        crate::shell::footer_status::host_display_name(host).into(),
                        None,
                    ));
                }
                let selected = p
                    .default_new_chat_host
                    .as_deref()
                    .filter(|id| options.iter().any(|(v, _, _)| v == id))
                    .unwrap_or("");
                workspace.insert(
                    0,
                    self.row(
                        Some("default-new-chat-host"),
                        false,
                        crate::i18n::t("Default for new chats"),
                        Some(
                            crate::i18n::t(
                                "Choose which Paseo host new conversations start on by default.",
                            )
                            .into(),
                        ),
                        vec![self.select(
                            "default-new-chat-host",
                            "Default for new chats",
                            selected,
                            options,
                            Some(220.),
                            cx,
                            |this, v, cx| {
                                this.update(cx, |p| {
                                    p.default_new_chat_host = (!v.is_empty()).then_some(v);
                                })
                            },
                        )],
                    ),
                );
            }
            workspace.insert(
                0,
                self.row(
                    Some("native-language"),
                    true,
                    crate::i18n::t("Language"),
                    None,
                    vec![self.segmented(
                        "native-language",
                        "Language",
                        &language,
                        &[("en", "English"), ("zh-CN", "简体中文")],
                        cx,
                        |this, v, cx| this.update(cx, |p| p.native_locale = Some(v.into())),
                    )],
                ),
            );
        }
        if cfg!(target_os = "macos") {
            workspace.push(self.row(
                Some("quick-composer"),
                false,
                crate::i18n::t("Quick composer"),
                Some(format!(
                    "Press {} from any app. Return starts a session in the background; ⌘Return opens it. Change the shortcut in Keybindings.",
                    super::keybindings::quick_composer_label(&p)
                ).into()),
                {let mut controls=Vec::new();if let Some(error)=&self.ctx.quick_error{controls.push(super::super::widgets::note(error.clone()));}controls.push(self.toggle(
                    "quick-composer",
                    "Quick composer",
                    p.quick_composer,
                    false,
                    cx,
                    |this, on, cx| this.update(cx, |p| p.quick_composer = on),
                ));controls},
            ));
        }
        if !crate::paseo_host::project_ui(&p) {
            workspace.push(self.row(
                Some("search-panel"),
                false,
                "Search as command panel",
                Some(
                    "Open search as a floating panel over your work instead of a page with its own tab."
                        .into(),
                ),
                vec![self.toggle(
                    "search-panel",
                    "Search as command panel",
                    p.search_panel,
                    false,
                    cx,
                    |this, on, cx| this.update(cx, |p| p.search_panel = on),
                )],
            ));
        }
        workspace.push(self.row(
            Some("working-agents"),
            false,
            crate::i18n::t("Working agents"),
            Some("Show active chats across projects. Finished chats stay until opened.".into()),
            vec![self.toggle(
                "working-agents",
                "Working agents",
                p.working_agents,
                false,
                cx,
                |this, on, cx| this.update(cx, |p| p.working_agents = on),
            )],
        ));
        workspace.push(self.row(
            Some("show-footer-actions"),
            false,
            crate::i18n::t("Show footer actions"),
            Some(crate::i18n::t("Show the quick Actions command button in the bottom bar.").into()),
            vec![self.toggle(
                "show-footer-actions",
                "Show footer actions",
                p.show_footer_actions,
                false,
                cx,
                |this, on, cx| this.update(cx, |p| p.show_footer_actions = on),
            )],
        ));
        workspace.push(self.row(
            Some("action-opens-terminal"),
            false,
            crate::i18n::t("Show terminal for actions"),
            Some(
                "Open the terminal when an action runs. Off, actions run in the background.".into(),
            ),
            vec![self.toggle(
                "action-opens-terminal",
                "Show terminal for actions",
                p.action_opens_terminal,
                false,
                cx,
                |this, on, cx| this.update(cx, |p| p.action_opens_terminal = on),
            )],
        ));
        workspace.push(self.row(
            Some("terminal-placement"),
            false,
            crate::i18n::t("Terminal"),
            Some("Where new terminals open: docked below the chat, as a tab in the right panel (Focused layout), or as their own tabs in the title bar.".into()),
            vec![self.segmented(
                "terminal-placement",
                "Terminal",
                p.terminal_placement(),
                &[("bottom", "Bottom"), ("panel", "Side panel"), ("title", "Title bar")],
                cx,
                |this, v, cx| this.update(cx, |p| p.set_terminal_placement(v)),
            )],
        ));
        if cfg!(target_os = "windows") {
            workspace.push(self.row(
                Some("close-to-tray"),
                false,
                crate::i18n::t("Close to tray"),
                Some("Closing a window hides it to the system tray instead of quitting, so running agents keep going. Reopen from the tray icon, and quit for real from its menu. Turn this off to have close end the window.".into()),
                vec![self.toggle(
                    "close-to-tray",
                    "Close to tray",
                    p.close_to_tray,
                    false,
                    cx,
                    |this, on, cx| this.update(cx, |p| p.close_to_tray = on),
                )],
            ));
        }
        let version = crate::notifications::updater::version();
        let about = vec![
            self.row(
                Some("update"),
                true,
                div()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .child(crate::i18n::t("Version"))
                    .child(
                        div()
                            .font_family(crate::fonts::mono())
                            .text_size(px(12.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(content(0.45))
                            .child(version),
                    ),
                Some(
                    cx.try_global::<updater::Shared>()
                        .and_then(|shared| updater::status(&shared.0, cx))
                        .unwrap_or_else(|| {
                            "View release notes and check for app and agent updates.".into()
                        })
                        .into(),
                ),
                vec![
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            secondary_button("whats-new", "What's new", false, false)
                                .child(crate::i18n::t("What's new"))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(crate::settings::SettingsEvent::WhatsNew)
                                })),
                        )
                        .child(
                            secondary_button(
                                "check-harness-updates",
                                "Check harness updates",
                                false,
                                false,
                            )
                            .child(crate::i18n::t("Check harness updates"))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(crate::settings::SettingsEvent::CheckHarnessUpdates)
                            })),
                        )
                        .child(self.app_update_button(cx))
                        .into_any_element(),
                ],
            ),
        ];
        vec![
            self.group(None, true, crate::i18n::t("Alerts"), None, None, alerts),
            self.group(
                None,
                false,
                crate::i18n::t("Workspace"),
                None,
                None,
                workspace,
            ),
            self.group(None, false, crate::i18n::t("About"), None, None, about),
        ]
    }
}
impl SettingsView {
    /// Check for updates, or once one is found, install it in place.
    fn app_update_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let updater = cx
            .try_global::<updater::Shared>()
            .map(|shared| shared.0.clone());
        match updater.as_ref().map(|u| updater::action(u, cx)) {
            Some(Action::Install(version)) => {
                let label = format!("Update to {version}");
                let mut ink = shell_fill();
                ink.a = 1.;
                primary_button("check-updates", label.clone(), false)
                    .child(icon("arrow-down-circle", 14.).text_color(ink))
                    .child(label)
                    .on_click(move |_, _, cx| {
                        if let Some(updater) = &updater {
                            updater::install(updater, cx)
                        }
                    })
                    .into_any_element()
            }
            Some(Action::Busy(label)) => {
                secondary_button("check-updates", label.clone(), false, true)
                    .child(icon("loader", 14.).text_color(content(0.7)))
                    .child(label)
                    .into_any_element()
            }
            Some(Action::Check) | None => {
                secondary_button("check-updates", "Check for updates", false, false)
                    .child(icon("refresh-cw", 14.).text_color(content(0.7)))
                    .child(crate::i18n::t("Check for updates"))
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(crate::settings::SettingsEvent::CheckAppUpdates)
                    }))
                    .into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Preferences, Section};
    use gpui::{TestAppContext, VisualTestContext};

    #[gpui::test]
    fn search_panel_setting_is_hidden_in_paseo(cx: &mut TestAppContext) {
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| SettingsView::new(Section::General, Preferences::default(), Default::default(), cx))
            }).unwrap()
        });
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("settings-toggle-search-panel").is_some());
        window.update(visual, |view, _, cx| {
            view.prefs.extra.insert(crate::paseo_host::PROJECT_SELECTION.into(), serde_json::json!({}));
            cx.notify();
        }).unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("settings-toggle-search-panel").is_none());
    }
}
