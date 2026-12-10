use super::*;
use crate::{
    conversation::{ArchiveSubagentTarget, ArchiveSubagentsRequest, ForkSessionRequest},
    i18n::t,
};
use monocode_core::{remote::{Connections, parse_remote_path}, store::Store};
use serde_json::json;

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
            let (mut summary, settings, _) = checkout.create_session(&store, defaults, &cwd, &[], false)?;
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
        let environment = self.session_summaries.get(&source)
            .and_then(|s| parse_remote_path(&s.cwd)).map(|p| p.environment_id);
        let store = self.store.clone();
        let client = self.remote.clone();
        let lookup = cx.background_executor().spawn({
            let store = store.clone();
            async move { archive_session_ids(&*locked(&store)?, environment.as_deref(), req.targets) }
        });
        cx.spawn(async move |this, cx| {
            let (ids, unresolved) = match lookup.await {
                Ok(found) => found,
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(error);
                        cx.notify();
                    });
                    return;
                }
            };
            let Ok(ids) = this.update(cx, |this, cx| {
                let ids = ids.into_iter().filter(|id| {
                    *id != source && this.session_summaries.contains_key(id)
                        && !this.session_metadata(*id, cx).summary.archived
                        && this.archiving.insert(*id)
                }).collect::<Vec<_>>();
                if !ids.is_empty() {
                    this.close_preview(cx);
                }
                ids
            }) else { return };
            let mut changed = Vec::new();
            let mut skipped = unresolved;
            let mut errors = Vec::new();
            for &id in &ids {
                let task = {
                    let store = store.clone();
                    let client = client.clone();
                    cx.background_executor().spawn(async move { archive_if_idle(&store, &client, id, false) })
                };
                let result = match task.await {
                    Ok(ArchiveOutcome::Unsupported) => {
                        let Ok(idle) = this.update(cx, |this, cx| this.can_archive_legacy_subagent(id, cx))
                        else { return };
                        if idle {
                            let store = store.clone();
                            let client = client.clone();
                            cx.background_executor().spawn(async move {
                                archive_if_idle(&store, &client, id, true)
                            }).await
                        } else {
                            Ok(ArchiveOutcome::Active)
                        }
                    }
                    result => result,
                };
                match result {
                    Ok(ArchiveOutcome::Archived(cache_error)) => {
                        changed.push(id);
                        errors.extend(cache_error);
                    }
                    Ok(ArchiveOutcome::Active) => skipped += 1,
                    Ok(_) => {},
                    Err(error) => errors.push(error),
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                for id in ids {
                    this.archiving.remove(&id);
                }
                let title = changed.first().filter(|id| this.session_summaries.contains_key(id))
                    .map(|id| this.session_metadata(*id, cx).display_title());
                let reopen_id = this.archive_reopen_id(&changed);
                for &id in &changed {
                    this.apply_session_archive(id, true, false, window, cx);
                }
                if !changed.is_empty() {
                    this.show_archive_undo(changed, Vec::new(), reopen_id, false, title, cx);
                }
                if skipped > 0 {
                    errors.push(t("Skipped {count} active subagents").replace("{count}", &skipped.to_string()));
                }
                if !errors.is_empty() {
                    this.error = Some(errors.join("\n"));
                }
                this.invalidate_chrome(cx);
                cx.notify();
            });
        }).detach();
    }

    fn can_archive_legacy_subagent(&self, id: i64, cx: &App) -> bool {
        self.session_summaries.contains_key(&id) && {
            let session = self.session_metadata(id, cx);
            !session.summary.archived && !session.busy && !session.needs_approval()
                && !self.started_by.iter().any(|(&child, &parent)| {
                    parent == id && self.session_summaries.contains_key(&child)
                        && !self.session_metadata(child, cx).summary.archived
                })
        }
    }
}

fn archive_session_ids(
    store: &Store,
    environment: Option<&str>,
    targets: Vec<ArchiveSubagentTarget>,
) -> Result<(Vec<i64>, usize), String> {
    let mut ids = Vec::new();
    let mut unresolved = 0usize;
    for target in targets {
        let host = target.server_id.as_deref().or(environment);
        let id = if let Some(host) = host {
            store.find_remote_session_id(host, &target.agent_id)?
        } else if let Ok(id) = target.agent_id.parse::<i64>() {
            store.remote_session(id)?.is_none().then_some(id)
        } else {
            None
        };
        if let Some(id) = id {
            ids.push(id);
        } else {
            unresolved += 1;
        }
    }
    Ok((ids, unresolved))
}

enum ArchiveOutcome {
    Archived(Option<String>),
    Active,
    AlreadyArchived,
    Unsupported,
}

fn archive_if_idle(
    store: &Database,
    client: &Connections,
    id: i64,
    legacy: bool,
) -> Result<ArchiveOutcome, String> {
    let operation = Store::remote_mutation_lock(store, id);
    let guard = operation.lock().map_err(|_| "Remote session mutation lock poisoned")?;
    let remote = locked(store)?.remote_session(id)?;
    let Some((remote, agent)) = remote.as_ref().and_then(|r| r.session_id.as_ref().map(|id| (r, id))) else {
        drop(guard);
        return if legacy {
            Store::set_archived_shared(store, id, true).map(|()| ArchiveOutcome::Archived(None))
        } else {
            Ok(ArchiveOutcome::Unsupported)
        };
    };
    if remote.summary.archived {
        return Ok(ArchiveOutcome::AlreadyArchived);
    }
    let machine = remote.machine(client)?;
    if legacy {
        if remote.running || remote.needs_input {
            return Ok(ArchiveOutcome::Active);
        }
        client.request(&machine.id, "sessions.update", json!({
            "sessionId": agent, "projectId": remote.project.project_id, "archived": true
        }))?;
    } else {
        let response = client.request(&machine.id, "paseo.archiveIfIdle", json!({"sessionId": agent}));
        match response {
            Ok(value) if value["archived"] == true => {}
            Ok(value) if value["archived"] == false => {
                return Ok(if value["alreadyArchived"] == true {
                    ArchiveOutcome::AlreadyArchived
                } else {
                    ArchiveOutcome::Active
                });
            }
            Ok(value) if value == json!({}) => return Ok(ArchiveOutcome::Unsupported),
            Err(error) if unsupported_archive_if_idle(&error) => return Ok(ArchiveOutcome::Unsupported),
            Ok(_) => return Err("Invalid response to paseo.archiveIfIdle".into()),
            Err(error) => return Err(error),
        }
    }
    Ok(ArchiveOutcome::Archived(record_remote_archive(store, id).err()))
}

fn unsupported_archive_if_idle(error: &str) -> bool {
    let message = error.strip_prefix("Host rejected request: ").unwrap_or(error);
    message == "此操作暂不支持，请在 Paseo 完成。"
        || message == "Unsupported remote operation"
        || message == "Method not found"
        || ["unknown method", "unsupported method", "unexpected remote method", "unexpected method"]
            .iter().any(|prefix| message.to_ascii_lowercase().starts_with(prefix))
}

pub(super) fn record_remote_archive(store: &Database, id: i64) -> Result<(), String> {
    let store = locked(store)?;
    if let Some(mut remote) = store.remote_session(id)? {
        remote.summary.archived = true;
        remote.running = false;
        remote.needs_input = false;
        store.save_remote_session(&remote)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::ForkContextSeed;
    use gpui::{TestAppContext, VisualTestContext};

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

    #[gpui::test]
    fn archive_finished_routes_exact_hosts_and_undo_tracks_only_confirmed_archives(cx: &mut TestAppContext) {
        use crate::paseo_host::tests::MockLoopbackHost;

        const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let directory = std::env::temp_dir().join(monocode_core::mono::new_id());
        let client = Arc::new(Connections::new(&directory));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let wrong_calls = calls.clone();
        let host_a = MockLoopbackHost::spawn("archive-a", TOKEN, vec![], move |method, params| {
            wrong_calls.lock().unwrap().push(("a", method.to_owned(), params.clone()));
            Err("unexpected request to host A".into())
        });
        let right_calls = calls.clone();
        let host_b = MockLoopbackHost::spawn("archive-b", TOKEN, vec![], move |method, params| {
            right_calls.lock().unwrap().push(("b", method.to_owned(), params.clone()));
            assert_eq!(method, "paseo.archiveIfIdle");
            Ok(match params["sessionId"].as_str().unwrap() {
                "same" => json!({"archived": true}),
                "restarted" => json!({"archived": false, "reason": "busy"}),
                id => panic!("unexpected agent {id}"),
            })
        });
        for host in [&host_a, &host_b] {
            client.connect(String::new(), host.endpoint.clone(), TOKEN.into()).unwrap();
        }
        let (window, _, _) = super::super::tests::window(cx);
        let [source, wrong, archived, restarted] = window.update(cx, |shell, _, cx| {
            shell.remote = client;
            let mut rows = Vec::new();
            for (host, ids) in [("archive-a", ["root", "same"]), ("archive-b", ["same", "restarted"])] {
                let store = locked(&shell.store).unwrap();
                let project = store.remember_remote_project(host, &json!({"id":"p","cwd":"/repo"})).unwrap();
                rows.extend(store.sync_remote_summaries(&project, &ids.map(|id| json!({
                    "id":id, "harness":"codex", "status":"idle"
                }))).unwrap().into_iter().map(|r| r.summary));
            }
            let ids: [i64; 4] = rows.iter().map(|row| row.id).collect::<Vec<_>>().try_into().unwrap();
            for summary in rows {
                shell.add(summary, cx);
            }
            shell.archive_subagents(ids[0], ArchiveSubagentsRequest {
                targets: ["same", "restarted"].map(|agent_id| ArchiveSubagentTarget {
                    server_id: Some("archive-b".into()), agent_id: agent_id.into()
                }).to_vec(),
            }, cx);
            ids
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |shell, _, cx| {
            assert!(!shell.session_metadata(source, cx).summary.archived);
            assert!(!shell.session_metadata(wrong, cx).summary.archived);
            assert!(!shell.session_metadata(restarted, cx).summary.archived);
            assert!(shell.session_metadata(archived, cx).summary.archived);
            assert!(matches!(&shell.undo_toast,
                Some(undo_toast::Action::ArchiveSessions { ids, cascaded_ids, .. })
                    if ids == &[archived] && cascaded_ids.is_empty()));
            assert_eq!(shell.error.as_deref(), Some("Skipped 1 active subagents"));
            let store = locked(&shell.store).unwrap();
            assert!(store.remote_session(archived).unwrap().unwrap().summary.archived);
            assert!(!store.remote_session(restarted).unwrap().unwrap().summary.archived);
        }).unwrap();
        assert_eq!(*calls.lock().unwrap(), [
            ("b", "paseo.archiveIfIdle".to_owned(), json!({"sessionId":"same"})),
            ("b", "paseo.archiveIfIdle".to_owned(), json!({"sessionId":"restarted"})),
        ]);
        let _ = std::fs::remove_dir_all(directory);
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
            shell.archive_subagents(0, ArchiveSubagentsRequest {
                targets: [a, parent, busy, b, b].map(|id| ArchiveSubagentTarget {
                    server_id: None, agent_id: id.to_string(),
                }).to_vec(),
            }, cx);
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
