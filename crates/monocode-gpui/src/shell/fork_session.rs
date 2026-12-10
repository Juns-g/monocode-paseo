use super::*;
use crate::{
    conversation::{ArchiveSubagentsRequest, ForkSessionRequest},
    i18n::t,
};
use monocode_core::{remote::parse_remote_path, store::Store};

use super::fan_out::Checkout;

impl Shell {
    pub(super) fn fork_session(&mut self, req: ForkSessionRequest, cx: &mut Context<Self>) {
        let ForkSessionRequest {
            source_session_id, cwd, source_workspace_id, provider, model, new_worktree, seed,
        } = req;
        // A fork request may carry the execution checkout as its cwd. Keep the
        // new session indexed under the original project's identity.
        let source = self.session_summaries.get(&source_session_id);
        let cwd = source.map_or(cwd, |source| source.cwd.clone());
        let defaults = self.event_session_defaults(Kind::from_id(&provider), model, &cwd, cx);
        let source_worktree = self.event_source_worktree(source_session_id, cx);
        let is_remote = parse_remote_path(&cwd).is_some();
        let title = source.filter(|_| !is_remote)
            .map(|_| self.session_metadata(source_session_id, cx).display_title()).filter(|title| {
            !title.trim().is_empty() && title != "New session"
        }).map(|title| t("Fork: {title}").replace("{title}", &title));
        let store = self.store.clone();
        let client = self.remote.clone();
        let revision = self.navigation_revision;
        let work = cx.background_executor().spawn(async move {
            let defaults = defaults?;
            let checkout = if new_worktree {
                Checkout::independent(&store, &client, source_session_id, &cwd, source_worktree.as_deref())?
            } else {
                Checkout::Existing { path: source_worktree, workspace: source_workspace_id.filter(|_| is_remote) }
            };
            let (mut summary, settings) = checkout.create_session(&store, defaults, &cwd)?;
            if let Some(title) = title {
                locked(&store)?.title(summary.id, &title)?;
                summary.title = title;
            }
            Ok::<_, String>((summary, settings))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((summary, settings)) => {
                    let id = summary.id;
                    let view = this.register_event_session(summary, settings, cx);
                    view.update(cx, |view, cx| view.apply_fork_context(seed, cx));
                    if this.navigation_revision == revision {
                        this.activate_session(id, window, cx);
                    } else {
                        this.invalidate_chrome(cx);
                        cx.notify();
                    }
                }
                Err(error) => {
                    this.error = Some(error);
                    cx.notify();
                }
            });
        }).detach();
    }

    pub(super) fn archive_subagents(
        &mut self,
        source: i64,
        req: ArchiveSubagentsRequest,
        cx: &mut Context<Self>,
    ) {
        if req.targets.is_empty() {
            return;
        }
        let Some(project) = self.session_summaries.get(&source).and_then(|s| parse_remote_path(&s.cwd)) else {
            return;
        };
        let store = self.store.clone();
        let work = cx.background_executor().spawn(async move {
            archive_session_ids(&*locked(&store)?, &project.environment_id, &req.targets.iter().map(|t| t.agent_id.clone()).collect::<Vec<_>>())
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(mut ids) => {
                    ids.retain(|&id| id != source);
                    this.archive_completed(ids, cx);
                }
                Err(error) => {
                    this.error = Some(error);
                    cx.notify();
                }
            });
        }).detach();
    }

    fn archive_completed(&mut self, mut ids: Vec<i64>, cx: &mut Context<Self>) {
        ids.retain(|id| {
            self.session_summaries.contains_key(id) && {
                let metadata = self.session_metadata(*id, cx);
                !metadata.summary.archived && !metadata.busy && !metadata.needs_approval()
            }
        });
        // Paseo cascades an archive to descendants. Only include branches
        // whose known unarchived descendants can be restored by this batch.
        let selected: HashSet<_> = ids.iter().copied().collect();
        let mut blocked = HashSet::new();
        for (&child, &parent) in &self.started_by {
            if selected.contains(&child)
                || self.session_summaries.get(&child).is_none_or(|s| s.archived)
            {
                continue;
            }
            let mut ancestor = parent;
            while blocked.insert(ancestor) {
                let Some(&parent) = self.started_by.get(&ancestor) else { break };
                ancestor = parent;
            }
        }
        ids.retain(|id| !blocked.contains(id));
        self.set_sessions_archived(ids, true, None, cx);
    }
}

fn archive_session_ids(
    store: &Store,
    environment: &str,
    remote_ids: &[String],
) -> Result<Vec<i64>, String> {
    let mut ids = Vec::new();
    for remote_id in remote_ids {
        if let Some(id) = store.find_remote_session_id(environment, remote_id)? {
            ids.push(id);
        }
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::ForkContextSeed;
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::json;

    #[gpui::test]
    fn fork_session_keeps_the_source_running_and_opens_a_focused_draft(cx: &mut TestAppContext) {
        let (window, _, source) = super::super::tests::window(cx);
        let seed = ForkContextSeed {
            title: Some("Trip report".into()),
            text: "Research through the selected turn".into(),
            item_count: 3,
            source_provider: "claude".into(),
            is_remote_paseo: false,
        };
        window.update(cx, |shell, _, cx| {
            shell.sessions[&source].update(cx, |chat, cx| {
                chat.summary.title = "Trip report".into();
                chat.settings.worktree_cwd = Some("/work/monocode-copy".into());
                chat.busy = true;
                chat.apply_fork_context(seed.clone(), cx);
            });
        }).unwrap();
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        // Wave 1 has a no-op apply_fork_context. Compare with the direct call
        // so this also verifies the context chip once Wave 2 is integrated.
        let direct_chip = visual.debug_bounds("fork-context-chip").is_some();
        window.update(visual, |shell, _, cx| {
            shell.sessions[&source].update(cx, |_, cx| cx.emit(ForkSessionRequest {
                source_session_id: source,
                cwd: "/work/monocode-copy".into(),
                source_workspace_id: None,
                provider: "claude".into(),
                model: Some("fork-model".into()),
                new_worktree: false,
                seed,
            }));
        }).unwrap();
        visual.run_until_parked();
        assert_eq!(visual.debug_bounds("fork-context-chip").is_some(), direct_chip);
        window.update(visual, |shell, w, cx| {
            let id = shell.workspace.active.unwrap();
            assert_ne!(id, source);
            assert!(shell.workspace.open_sessions().contains(&source));
            let original = shell.sessions[&source].read(cx);
            assert!(original.busy);
            assert_eq!(original.summary.title, "Trip report");
            let fork = shell.sessions[&id].read(cx);
            assert_eq!(fork.summary.title, "Fork: Trip report");
            assert_eq!(fork.summary.cwd, "/work/monocode");
            assert_eq!(fork.settings.worktree_cwd.as_deref(), Some("/work/monocode-copy"));
            assert!(!fork.busy && !fork.summary.has_messages && fork.input.read(cx).content.is_empty());
            assert!(fork.input.focus_handle(cx).is_focused(w));
        }).unwrap();
    }

    #[test]
    fn archive_subagent_ids_are_resolved_on_the_source_host() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let mut mapped = Vec::new();
        for host in ["first", "second"] {
            let project = store.remember_remote_project(host, &json!({"id":"p","cwd":"/repo"})).unwrap();
            let sessions = store.sync_remote_summaries(&project, &[json!({"id":"child","harness":"codex"})]).unwrap();
            mapped.push(sessions[0].summary.id);
        }
        let ids = ["unknown".into(), "child".into()];
        assert_ne!(mapped[0], mapped[1]);
        assert_eq!(archive_session_ids(&store, "first", &ids).unwrap(), [mapped[0]]);
    }

    #[gpui::test]
    fn archive_completed_subagents_uses_one_reversible_batch(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (window, a, b) = super::super::tests::window(cx);
        let (parent, busy) = window.update(cx, |shell, _, cx| {
            let [parent, busy] = [0, 1].map(|_| {
                let summary = locked(&shell.store).unwrap().create("codex", "/work/monocode").unwrap();
                let id = summary.id;
                shell.add(summary, cx);
                id
            });
            shell.started_by.insert(busy, parent);
            shell.sessions[&busy].update(cx, |chat, _| chat.busy = true);
            shell.archive_completed(vec![a, parent, busy, b, b], cx);
            (parent, busy)
        }).unwrap();
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("undo-toast").is_some());
        window.update(visual, |shell, w, cx| {
            assert!(matches!(&shell.undo_toast, Some(undo_toast::Action::ArchiveSessions { ids, had_running: false, .. }) if ids == &[a, b]));
            assert!(shell.session_metadata(a, cx).summary.archived);
            assert!(shell.session_metadata(b, cx).summary.archived);
            assert!(!shell.session_metadata(parent, cx).summary.archived);
            assert!(!shell.session_metadata(busy, cx).summary.archived);
            w.focus(&shell.focus, cx);
        }).unwrap();
        let undo = if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" };
        visual.run_until_parked();
        visual.simulate_keystrokes(undo);
        visual.run_until_parked();
        assert!(visual.debug_bounds("undo-toast").is_none());
        window.update(visual, |shell, _, cx| {
            assert!(!shell.session_metadata(a, cx).summary.archived);
            assert!(!shell.session_metadata(b, cx).summary.archived);
        }).unwrap();
    }
}
