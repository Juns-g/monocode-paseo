//! SessionFiltersMenu.tsx: persisted status, time and provider checkboxes.
use super::*;
use crate::paseo_host::StatusBucket;
use monocode_core::session_filters::{Status, TimeFilter};

impl Shell {
    pub(super) fn paseo_active_first(&self) -> bool {
        self.paseo_sidebar_flag("paseo_active_first", true)
    }

    pub(super) fn paseo_main_only(&self) -> bool {
        crate::paseo_host::project_ui(&self.workspace.preferences)
            && self.paseo_sidebar_flag("paseo_main_only", false)
    }

    pub(super) fn paseo_group_by_status(&self) -> bool {
        self.workspace.preferences.extra.get("paseo_group")
            .and_then(|v| v.as_str()) == Some("status")
    }

    fn paseo_sidebar_flag(&self, key: &str, default: bool) -> bool {
        self.workspace.preferences.extra.get(key)
            .and_then(|v| v.as_bool()).unwrap_or(default)
    }

    pub(super) fn paseo_group_collapsed(&self, bucket: Option<StatusBucket>) -> bool {
        self.paseo_sidebar_flag(paseo_group_key(bucket), false)
    }

    pub(super) fn set_paseo_group_collapsed(&mut self, bucket: Option<StatusBucket>, collapsed: bool) {
        self.workspace.preferences.extra.insert(paseo_group_key(bucket).into(), collapsed.into());
    }

    pub(super) fn paseo_subagents_collapsed_for(&self, has_main: bool) -> bool {
        !self.sidebar_search_reveals_groups()
            && self.paseo_sidebar_flag("paseo_subagents_collapsed", has_main)
    }

    pub(super) fn set_paseo_subagents_collapsed(&mut self, collapsed: bool) {
        self.workspace
            .preferences
            .extra
            .insert("paseo_subagents_collapsed".into(), collapsed.into());
    }

    pub(super) fn refresh_paseo_session_visibility(&mut self, cx: &mut Context<Self>) {
        self.close_preview(cx);
        self.invalidate_chrome(cx);
        self.refresh_sidebar_structure(cx);
        self.prune_hidden_selection(cx);
        self.persist(cx);
        cx.notify();
    }

    pub(super) fn filter_menu_items(&self, cx: &App) -> Vec<MenuItem> {
        let filters = &self.workspace.session_filters;
        let mut items = vec![
            MenuAction::new("archived", crate::i18n::t("Archived"))
                .checked(self.workspace.preferences.show_archived)
                .into(),
        ];
        if crate::paseo_host::project_ui(&self.workspace.preferences) {
            items.push(MenuItem::Header(crate::i18n::t("Group by").into()));
            for (id, label) in [("project", "Project"), ("status", "Status")] {
                items.push(
                    MenuAction::new(format!("paseo-group:{id}"), crate::i18n::t(label))
                        .checked(
                            self.workspace
                                .preferences
                                .extra
                                .get("paseo_group")
                                .and_then(|v| v.as_str())
                                .unwrap_or("project")
                                == id,
                        )
                        .into(),
                );
            }
            items.push(MenuItem::Header(crate::i18n::t("Sort").into()));
            for (id, label) in [("activity", "Last activity"), ("created", "Created")] {
                items.push(
                    MenuAction::new(format!("paseo-sort:{id}"), crate::i18n::t(label))
                        .checked(
                            self.workspace
                                .preferences
                                .extra
                                .get("paseo_sort")
                                .and_then(|v| v.as_str())
                                .unwrap_or("activity")
                                == id,
                        )
                        .into(),
                );
            }
            items.push(
                MenuAction::new(
                    "paseo-aggregate-hosts",
                    crate::i18n::t("Merge same repo across hosts"),
                )
                .checked(self.sidebar_aggregate_hosts_enabled())
                .into(),
            );
            let main_only = self.paseo_main_only();
            let main_label = if main_only {
                crate::i18n::t("Main conversations only ({count} hidden)")
                    .replace("{count}", &self.paseo_hidden_child_count(cx).to_string())
            } else {
                crate::i18n::t("Main conversations only")
            };
            items.extend([
                MenuAction::new("paseo-active-first", crate::i18n::t("Active first"))
                    .checked(self.paseo_active_first())
                    .keep_open()
                    .into(),
                MenuAction::new("paseo-main-only", main_label)
                    .checked(main_only)
                    .keep_open()
                    .into(),
                MenuAction::new("paseo-collapse-all", crate::i18n::t("Collapse all"))
                    .keep_open()
                    .into(),
                MenuAction::new("paseo-expand-all", crate::i18n::t("Expand all"))
                    .keep_open()
                    .into(),
            ]);
        }
        items.push(MenuItem::Header("Status".into()));
        for (id, label, checked) in [
            ("working", "Working", filters.status.working),
            ("approval", "Needs approval", filters.status.needs_approval),
            ("done", "Done", filters.status.done),
        ] {
            items.push(
                MenuAction::new(id, crate::i18n::t(label))
                    .checked(checked)
                    .keep_open()
                    .into(),
            );
        }
        items.push(MenuItem::Header("Time".into()));
        for (time, id, label) in TimeFilter::OPTIONS {
            items.push(
                MenuAction::new(format!("time:{id}"), label)
                    .checked(filters.time == time)
                    .keep_open()
                    .into(),
            );
        }
        let scope_projects = self.sidebar_scope_projects_for(&self.workspace.project);
        let providers: Vec<_> = Kind::ALL
            .into_iter()
            .filter(|kind| {
                self.order.iter().any(|id| {
                    let session = self.session_metadata(*id, cx);
                    scope_projects.iter().any(|p| p == &session.summary.cwd)
                        && session.summary.has_messages
                        && session.summary.provider == kind.id()
                        && self.in_sidebar_worktree_scope(*id, cx)
                })
            })
            .collect();
        if !providers.is_empty() {
            items.push(MenuItem::Header("Provider".into()));
            for kind in providers {
                items.push(
                    MenuAction::new(format!("provider:{}", kind.id()), kind.label())
                        .image(kind.id())
                        .checked(!filters.hidden_providers.iter().any(|id| id == kind.id()))
                        .keep_open()
                        .into(),
                );
            }
        }
        if filters.active(self.workspace.preferences.show_archived) {
            items.push(MenuItem::Separator);
            items.push(
                MenuAction::new("clear", crate::i18n::t("Clear filters"))
                    .keep_open()
                    .into(),
            );
        }
        items
    }

    pub(super) fn change_session_filter(&mut self, action: &str, cx: &mut Context<Self>) {
        if crate::paseo_host::project_ui(&self.workspace.preferences) {
            let toggle = match action {
                "paseo-active-first" => Some(("paseo_active_first", !self.paseo_active_first())),
                "paseo-main-only" => Some(("paseo_main_only", !self.paseo_main_only())),
                "paseo-collapse-all" | "paseo-expand-all" => {
                    self.set_paseo_sidebar_collapsed(action == "paseo-collapse-all", cx);
                    return;
                }
                _ => None,
            };
            if let Some((key, value)) = toggle {
                self.workspace.preferences.extra.insert(key.into(), value.into());
                self.refresh_paseo_session_visibility(cx);
                return;
            }
            if action == "paseo-aggregate-hosts" {
                let next = !self.sidebar_aggregate_hosts_enabled();
                self.workspace.preferences.extra.insert(
                    host_routing::PASEO_AGGREGATE_REPO_HOSTS.into(),
                    serde_json::json!(next),
                );
                self.close_preview(cx);
                let visible = self.sidebar_session_ids(cx);
                self.selected_sessions.retain(|id| visible.contains(id));
                self.selection_anchor = self.selection_anchor.filter(|id| visible.contains(id));
                self.invalidate_chrome(cx);
                self.refresh_sidebar_structure(cx);
                self.persist(cx);
                cx.notify();
                return;
            }
            for (prefix, key, choices) in [
                ("paseo-group:", "paseo_group", ["project", "status"]),
                ("paseo-sort:", "paseo_sort", ["activity", "created"]),
            ] {
                if let Some(value) = action.strip_prefix(prefix).filter(|v| choices.contains(v)) {
                    self.workspace
                        .preferences
                        .extra
                        .insert(key.into(), serde_json::json!(value));
                    self.refresh_paseo_session_visibility(cx);
                    return;
                }
            }
        }
        let filters = &mut self.workspace.session_filters;
        match action {
            "archived" => {
                self.workspace.preferences.show_archived = !self.workspace.preferences.show_archived
            }
            "working" => filters.status.working = !filters.status.working,
            "approval" => filters.status.needs_approval = !filters.status.needs_approval,
            "done" => filters.status.done = !filters.status.done,
            "clear" => {
                *filters = Default::default();
                self.workspace.preferences.show_archived = false;
            }
            _ => {
                if let Some(provider) = action.strip_prefix("provider:") {
                    filters.toggle_provider(provider);
                } else if let Some(time) = action.strip_prefix("time:").and_then(|id| {
                    TimeFilter::OPTIONS
                        .iter()
                        .find(|(_, value, _)| *value == id)
                        .map(|(t, _, _)| *t)
                }) {
                    filters.time = time;
                } else {
                    return;
                }
            }
        }
        if crate::paseo_host::active() {
            let key = "paseo_visible_projects";
            if let Some(projects) = self
                .workspace
                .preferences
                .extra
                .get(key)
                .and_then(|v| v.as_array())
            {
                self.workspace.projects = projects
                    .iter()
                    .filter_map(|p| p.as_str().map(str::to_owned))
                    .collect();
            }
        }
        self.close_preview(cx);
        let visible = self.sidebar_session_ids(cx);
        self.selected_sessions.retain(|id| visible.contains(id));
        self.selection_anchor = self.selection_anchor.filter(|id| visible.contains(id));
        self.invalidate_chrome(cx);
        self.persist(cx);
        cx.notify();
    }

    pub(super) fn filter_session(&self, id: i64, start: u64, cx: &App) -> bool {
        let session = self.session_metadata(id, cx);
        self.workspace.session_filters.matches(
            session.summary,
            Status {
                working: session.busy,
                needs_approval: session.needs_approval(),
                done: self.unseen_finished.contains(&id),
            },
            start,
            self.workspace.preferences.show_archived,
        )
    }
}

fn paseo_group_key(bucket: Option<StatusBucket>) -> &'static str {
    match bucket {
        None => "paseo_active_collapsed",
        Some(StatusBucket::NeedsInput) => "paseo_needs_input_collapsed",
        Some(StatusBucket::Failed) => "paseo_failed_collapsed",
        Some(StatusBucket::Attention) => "paseo_attention_collapsed",
        Some(StatusBucket::Working) => "paseo_working_collapsed",
        Some(StatusBucket::Done) => "paseo_done_collapsed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn paseo_folder_collapse_expand_and_main_only_filter_are_independent(cx: &mut TestAppContext) {
        use serde_json::json;
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let project = store.remember_remote_project("test-host", &json!({"id":"p","cwd":"/test"})).unwrap();
        let registered = store.sync_remote_summaries(&project, &[
            json!({"id":"root","title":"Root","harness":"codex"}),
            json!({"id":"kid","title":"Child","harness":"codex","paseoParentAgentId":"root"}),
            json!({"id":"loose","title":"Loose","harness":"codex"}),
            json!({"id":"orphan-label","title":"Orphan label","harness":"codex"}),
            json!({"id":"orphan-field","title":"Orphan field","harness":"codex"}),
            json!({"id":"orphan-flag","title":"Orphan flag","harness":"codex"}),
            json!({"id":"orphan-launch","title":"Orphan launch","harness":"codex"}),
        ]).unwrap();
        let ids = [0, 1, 2, 3, 4, 5, 6].map(|ix| registered[ix].summary.id);
        let [root, kid, loose, label, field, flag, launch] = ids;
        let summaries = store.sessions().unwrap();
        let mut state = Workspace::default();
        state.add_project(&project.key);
        state.open(root);
        state.preferences.extra.insert(crate::paseo_host::PROJECT_SELECTION.into(), json!({}));
        state.preferences.extra.insert("paseo_group".into(), json!("status"));
        let saved = serde_json::to_string(&state).unwrap();
        let window = cx.add_window(move |_, cx| {
            Shell::new(Arc::new(Mutex::new(store)), summaries, project.key, Some(saved), cx)
        });
        window.update(cx, |shell, _, cx| {
            shell.remote_details.insert(label, json!({"paseo.parent-agent-id":"elsewhere"}));
            shell.remote_details.insert(field, json!({"parentAgentId":"elsewhere"}));
            shell.remote_details.insert(flag, json!({"isSubagent":true}));
            shell.started_by.insert(launch, -1);
            shell.update_groups(cx, |groups| { groups.create_folder(&[root], "work".into()); });
            shell.refresh_sidebar_structure(cx);
            assert_eq!(shell.rails.started.get(&root), Some(&vec![kid]));
            assert!(!shell.paseo_main_only());
            shell.change_session_filter("paseo-expand-all", cx);
            assert_eq!(shell.rails.paseo_disclosures[&root], true);
            assert!(ids.iter().all(|id| shell.sidebar_navigation_ids(cx).contains(id)));
            shell.selected_sessions.extend(ids);
            shell.change_session_filter("paseo-collapse-all", cx);
            assert!(shell.project_groups().folders[0].collapsed);
            assert!(StatusBucket::ALL.into_iter().all(|b| shell.paseo_group_collapsed(Some(b))));
            assert_eq!(shell.rails.paseo_disclosures[&root], false);
            assert!(shell.sidebar_navigation_ids(cx).is_empty());
            assert!(shell.selected_sessions.is_empty());
            shell.change_session_filter("paseo-expand-all", cx);
            shell.change_session_filter("paseo-main-only", cx);
            assert_eq!(shell.sidebar_navigation_ids(cx), [root, loose]);
            assert_eq!(shell.paseo_hidden_child_count(cx), 5);
            assert!(shell.filter_menu_items(cx).iter().any(|item| {
                matches!(item, MenuItem::Action(action) if action.id == "paseo-main-only" && action.checked && action.label.contains('5'))
            }));
            let saved: Workspace = serde_json::from_str(&shell.latest_state.lock().unwrap()).unwrap();
            assert_eq!(saved.preferences.extra["paseo_main_only"], true);
            assert_eq!(shell.workspace.active, Some(root));
            shell.change_session_filter("paseo-main-only", cx);
            assert!(shell.sidebar_navigation_ids(cx).contains(&kid));
        }).unwrap();
    }

    #[gpui::test]
    fn filters_persist_and_update_without_closing_the_menu_or_active_chat(cx: &mut TestAppContext) {
        cx.update(|cx| {
            super::super::bind_keys(cx);
            crate::popover::bind(cx);
        });
        let (window, a, b) = super::super::tests::window(cx);
        window
            .update(cx, |shell, w, cx| {
                let project = shell.workspace.project.clone();
                for id in [a, b] {
                    shell.sessions[&id].update(cx, |s, _| {
                        s.summary.cwd = project.clone();
                        s.summary.has_messages = true;
                        s.summary.updated_at = monocode_core::time::now_ms();
                    });
                }
                shell.sessions[&a].update(cx, |s, _| {
                    s.summary.provider = "codex".into();
                    s.busy = true;
                });
                shell.sessions[&b].update(cx, |s, _| s.summary.provider = "claude".into());
                shell.selected_sessions.insert(b);
                shell.open_menu(
                    MenuTarget::SessionFilter,
                    Anchor::Point(gpui::point(px(220.), px(180.))),
                    w,
                    cx,
                );
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        let row = visual.debug_bounds("menu-action-working").unwrap();
        visual.simulate_click(row.center(), Default::default());
        visual.run_until_parked();
        window
            .update(visual, |shell, _, cx| {
                assert!(shell.menu.is_some(), "status checkboxes keep the menu open");
                assert_eq!(shell.sidebar_session_ids(cx), [a]);
                assert_eq!(shell.workspace.active, Some(b));
                assert!(shell.sessions[&a].read(cx).busy);
                assert!(!shell.selected_sessions.contains(&b));
                let state: Workspace =
                    serde_json::from_str(&shell.latest_state.lock().unwrap()).unwrap();
                assert!(state.session_filters.status.working);
            })
            .unwrap();
        let row = visual.debug_bounds("menu-action-clear").unwrap();
        visual.simulate_click(row.center(), Default::default());
        visual.run_until_parked();
        window
            .update(visual, |shell, _, cx| {
                assert_eq!(shell.sidebar_session_ids(cx).len(), 2);
                shell.sessions[&a].update(cx, |s, _| s.busy = false);
                shell.unseen_finished.insert(a);
                shell.change_session_filter("done", cx);
                assert_eq!(shell.sidebar_session_ids(cx), [a]);
                shell.sessions[&b].update(cx, |s, _| s.busy = true);
                shell.change_session_filter("working", cx);
                assert_eq!(shell.sidebar_session_ids(cx).len(), 2);
                shell.change_session_filter("provider:claude", cx);
                assert_eq!(shell.sidebar_session_ids(cx), [a]);
                shell.change_session_filter("time:today", cx);
                assert_eq!(shell.sidebar_session_ids(cx), [a]);
                shell.sessions[&a].update(cx, |s, _| s.summary.updated_at = 1);
                assert!(shell.sidebar_session_ids(cx).is_empty());
            })
            .unwrap();
    }
}
