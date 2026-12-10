use super::*;
use crate::{i18n::t, notifications::surface::toast_frame, settings::command_shortcut};
use std::time::Duration;

pub(super) const COMMAND: &str = "App: Undo Last Action";
const TIMEOUT: Duration = Duration::from_secs(5);

pub(super) enum Action {
    ArchiveSessions {
        ids: Vec<i64>,
        cascaded_ids: Vec<i64>,
        reopen_id: Option<i64>,
        had_running: bool,
        label: String,
    },
    UnpinSessions {
        ids: Vec<i64>,
        label: String,
    },
    UnpinTitleTab {
        tab: TitleTab,
        index: usize,
        label: String,
    },
}

impl Shell {
    pub(super) fn show_archive_undo(
        &mut self,
        ids: Vec<i64>,
        cascaded_ids: Vec<i64>,
        reopen_id: Option<i64>,
        had_running: bool,
        title: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let label = if ids.len() == 1 {
            t("Archived “{title}”").replace("{title}", &title.unwrap_or_default())
        } else {
            t("Archived {count} conversations").replace("{count}", &ids.len().to_string())
        };
        self.show_undo_toast(Action::ArchiveSessions { ids, cascaded_ids, reopen_id, had_running, label }, cx);
    }

    pub(super) fn show_undo_toast(&mut self, action: Action, cx: &mut Context<Self>) {
        self.undo_toast = Some(action);
        self.undo_generation += 1;
        let generation = self.undo_generation;
        let timer = cx.background_executor().timer(TIMEOUT);
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                if this.undo_generation == generation && this.undo_toast.take().is_some() {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn is_editing_text_input(&self, window: &Window, cx: &App) -> bool {
        // Every Input registers this action, including search and rename fields.
        window.is_action_available(&input::Undo, cx)
    }

    pub(super) fn undo_last_action(&mut self, cx: &mut Context<Self>) {
        let Some(action) = self.undo_toast.take() else {
            return;
        };
        match action {
            Action::ArchiveSessions { ids, cascaded_ids, reopen_id, .. } => {
                self.update_archive_sessions(ids, false, reopen_id, cascaded_ids, cx);
            }
            Action::UnpinSessions { mut ids, .. } => {
                ids.retain(|id| {
                    self.session_summaries.contains_key(id)
                        && !self.session_metadata(*id, cx).summary.pinned
                });
                if !ids.is_empty() {
                    self.set_sidebar_pinned(ids, true, cx);
                }
            }
            Action::UnpinTitleTab { tab, index, .. } => self.restore_pinned_tab(tab, index, cx),
        }
        cx.notify();
    }

    pub(super) fn undo_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (label, interrupted) = match self.undo_toast.as_ref()? {
            Action::ArchiveSessions { label, had_running, .. } => (label, *had_running),
            Action::UnpinSessions { label, .. } | Action::UnpinTitleTab { label, .. } => {
                (label, false)
            }
        };
        let shortcut = command_shortcut(&self.workspace.preferences, COMMAND);
        let message = div()
            .flex_1()
            .min_w_0()
            .child(div().truncate().child(label.clone()))
            .when(interrupted, |d| {
                d.child(div().text_color(content(0.65)).child(t("Interrupted turns won't restart")))
            });
        let undo = div()
            .id("undo-toast-action")
            .debug_selector(|| "undo-toast-action".into())
            .role(Role::Button)
            .aria_label(t("Undo"))
            .flex().items_center().gap_1().flex_shrink_0().px_2().py_1()
            .rounded_sm().bg(content(0.1)).hover(|s| s.bg(content(0.2)))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| this.undo_last_action(cx)))
            .child(t("Undo"))
            .when_some(shortcut, |d, shortcut| {
                d.child(div().text_color(content(0.65)).child(shortcut))
            });
        let dismiss = icon_button("dismiss-undo-toast", "Dismiss", "close")
            .aria_label(t("Dismiss"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.undo_toast = None;
                cx.notify();
            }));
        Some(
            toast_frame()
                .id("undo-toast")
                .debug_selector(|| "undo-toast".into())
                .role(Role::Status)
                .child(
                    div().relative().flex().items_center().gap_2().p_2().text_size(px(12.))
                        .child(message)
                        .child(undo)
                        .child(dismiss),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    const MODIFIER: &str = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };

    #[gpui::test]
    fn archive_undo_reopens_active_session_and_yields_to_search_input(cx: &mut TestAppContext) {
        cx.update(|cx| {
            input::bind(cx);
            bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        let (window, id, _) = super::super::tests::window(cx);
        window.update(cx, |shell, w, cx| {
            shell.open(id, w, cx);
            shell.toggle_archive(id, cx);
        }).unwrap();
        cx.run_until_parked();
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("undo-toast").is_some());
        window.update(visual, |shell, w, cx| {
            assert!(!shell.workspace.open_sessions().contains(&id));
            shell.open_app_search(w, cx);
        }).unwrap();
        visual.run_until_parked();
        visual.simulate_keystrokes(&format!("{MODIFIER}-z"));
        window.update(visual, |shell, w, cx| {
            assert!(shell.undo_toast.is_some());
            assert!(shell.session_metadata(id, cx).summary.archived);
            shell.close_app_search(w, cx);
            w.focus(&shell.focus, cx);
        }).unwrap();
        visual.run_until_parked();
        visual.simulate_keystrokes(&format!("{MODIFIER}-z"));
        visual.run_until_parked();
        assert!(visual.debug_bounds("undo-toast").is_none());
        window.update(visual, |shell, _, _| {
            assert_eq!(shell.workspace.active, Some(id));
            let stored = locked(&shell.store).unwrap().sessions().unwrap();
            assert!(!stored.iter().find(|s| s.id == id).unwrap().archived);
        }).unwrap();
    }

    #[gpui::test]
    fn bulk_archive_uses_one_toast_and_restores_all_sessions(cx: &mut TestAppContext) {
        let (window, a, b) = super::super::tests::window(cx);
        window.update(cx, |shell, _, cx| {
            shell.sessions[&b].update(cx, |chat, _| chat.summary.has_messages = true);
            shell.set_sessions_archived(vec![a, b], true, None, cx);
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |shell, _, cx| {
            assert!(matches!(&shell.undo_toast, Some(Action::ArchiveSessions { ids, reopen_id: None, label, .. })
                if ids == &[a, b] && label == "Archived 2 conversations"));
            shell.undo_last_action(cx);
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |shell, _, cx| {
            for id in [a, b] {
                assert!(!shell.session_metadata(id, cx).summary.archived);
                assert!(!shell.workspace.open_sessions().contains(&id));
            }
        }).unwrap();
    }

    #[gpui::test]
    fn paseo_archive_undo_restores_cascaded_children_but_not_independent_siblings(cx: &mut TestAppContext) {
        use crate::paseo_host::tests::MockLoopbackHost;
        use monocode_core::remote::Connections;
        use serde_json::json;

        const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let previous = monocode_core::remote::default_connections().ok();
        let (window, _, _) = super::super::tests::window(cx);
        cx.update(bind_keys);
        let directory = std::env::temp_dir().join(monocode_core::mono::new_id());
        let client = Arc::new(Connections::new(&directory));
        let state = Arc::new(Mutex::new((HashSet::from(["old".to_owned()]), Vec::new())));
        let served = state.clone();
        let host = MockLoopbackHost::spawn("archive-cascade", TOKEN, vec![], move |method, params| {
            if method != "sessions.update" {
                return Ok(json!([]));
            }
            let mut state = served.lock().unwrap();
            let id = params["sessionId"].as_str().unwrap();
            let archived = params["archived"].as_bool().unwrap();
            state.1.push((id.to_owned(), archived));
            if archived {
                state.0.insert(id.to_owned());
                if id == "root" {
                    state.0.extend(["kid".into(), "grandkid".into()]);
                }
            } else {
                state.0.remove(id);
            }
            Ok(json!({"id":id, "archived":archived}))
        });
        client.connect("test".into(), host.endpoint.clone(), TOKEN.into()).unwrap();
        let [root, kid, grandkid, sibling, old] = window.update(cx, |shell, _, cx| {
            let rows = ["root", "kid", "grandkid", "sibling", "old"].map(|id| json!({
                "id": id, "harness": "codex", "archived": id == "old",
                "paseoParentAgentId": match id { "kid" | "sibling" | "old" => Some("root"), "grandkid" => Some("kid"), _ => None }
            }));
            let registered = {
                let store = locked(&shell.store).unwrap();
                let project = store.remember_remote_project("archive-cascade", &json!({"id":"p","cwd":"/repo"})).unwrap();
                store.sync_remote_summaries(&project, &rows).unwrap()
            };
            let ids: [i64; 5] = registered.iter().map(|r| r.summary.id).collect::<Vec<_>>().try_into().unwrap();
            for (row, remote) in rows.iter().zip(registered) {
                let actual_parent = (row["id"] != "sibling").then_some(&row["paseoParentAgentId"]);
                shell.remote_details.insert(remote.summary.id, json!({
                    "paseoAgentId": row["id"], "paseoArchiveParentAgentId": actual_parent
                }));
                shell.add(remote.summary, cx);
            }
            // The sidebar nests this sibling under the workspace anchor.
            shell.started_by.insert(ids[3], ids[0]);
            shell.remote = client.clone();
            monocode_core::remote::set_default_connections(client.clone());
            shell.toggle_archive(ids[0], cx);
            ids
        }).unwrap();
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        window.update(visual, |shell, w, cx| {
            assert!(matches!(shell.undo_toast.as_ref(),
                Some(Action::ArchiveSessions { ids, cascaded_ids, .. })
                    if ids == &[root] && cascaded_ids.iter().copied().collect::<HashSet<_>>() == HashSet::from([kid, grandkid])));
            assert!(!shell.session_metadata(sibling, cx).summary.archived);
            let store = locked(&shell.store).unwrap();
            assert!(store.remote_session(kid).unwrap().unwrap().summary.archived);
            w.focus(&shell.focus, cx);
        }).unwrap();
        visual.simulate_keystrokes(&format!("{MODIFIER}-z"));
        visual.run_until_parked();
        window.update(visual, |shell, _, cx| {
            for id in [root, kid, grandkid, sibling] {
                assert!(!shell.session_metadata(id, cx).summary.archived);
            }
            assert!(shell.session_metadata(old, cx).summary.archived);
            assert!(shell.undo_toast.is_none());
        }).unwrap();
        let (archived, mutations) = &*state.lock().unwrap();
        assert_eq!(archived, &HashSet::from(["old".to_owned()]));
        assert_eq!(mutations[..2], [("root".into(), true), ("root".into(), false)]);
        assert_eq!(mutations[2..].iter().cloned().collect::<HashSet<_>>(),
            HashSet::from([("kid".into(), false), ("grandkid".into(), false)]));
        if let Some(previous) = previous {
            monocode_core::remote::set_default_connections(previous);
        }
        let _ = std::fs::remove_dir_all(directory);
    }

    #[gpui::test]
    fn unpins_restore_sidebar_and_title_order_and_replace_the_timer(cx: &mut TestAppContext) {
        let (window, a, b) = super::super::tests::window(cx);
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        window.update(visual, |shell, _, cx| {
            shell.toggle_pin_tab(TitleTab::Session(a), cx);
            shell.toggle_pin_tab(TitleTab::Session(b), cx);
            shell.toggle_pin_tab(TitleTab::Session(a), cx);
            shell.undo_last_action(cx);
            assert_eq!(shell.workspace.pinned_tabs, [TitleTab::Session(a), TitleTab::Session(b)]);
            shell.toggle_pin_tab(TitleTab::Session(a), cx);
        }).unwrap();
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_secs(4));
        window.update(visual, |shell, w, cx| {
            shell.run_session_menu(b, "pin", w, cx);
            shell.run_session_menu(b, "pin", w, cx);
        }).unwrap();
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_secs(1));
        visual.run_until_parked();
        let undo = visual.debug_bounds("undo-toast-action").unwrap();
        visual.simulate_click(undo.center(), Default::default());
        visual.run_until_parked();
        window.update(visual, |shell, w, cx| {
            assert!(locked(&shell.store).unwrap().sessions().unwrap().iter().any(|s| s.id == b && s.pinned));
            shell.run_session_menu(b, "pin", w, cx);
        }).unwrap();
        visual.run_until_parked();
        visual.executor().advance_clock(TIMEOUT);
        visual.run_until_parked();
        assert!(visual.debug_bounds("undo-toast").is_none());
    }
}
