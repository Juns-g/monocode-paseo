use super::*;
use crate::{conversation::ComposerNavigation, i18n::t, paseo_host::StatusBucket};
use monocode_core::agent::Settings;
use std::time::Duration;

impl Shell {
    pub(super) fn composer_navigation(
        &mut self,
        source_id: i64,
        event: &ComposerNavigation,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.active != Some(source_id) || self.mono_active(cx) {
            return;
        }
        match event {
            ComposerNavigation::JumpNextPending { exclude } => {
                let snap = self.global_agents_snapshot(cx);
                let next = snap
                    .main_entries
                    .iter()
                    .chain(snap.sub_entries.iter())
                    .find(|entry| entry.id != *exclude && entry.bucket == StatusBucket::NeedsInput)
                    .or_else(|| {
                        snap.main_entries.iter().find(|entry| {
                            entry.id != *exclude && entry.bucket != StatusBucket::Working
                        })
                    })
                    .map(|entry| entry.id);
                if let Some(id) = next {
                    let shell = cx.weak_entity();
                    cx.defer(move |cx| {
                        let _ = shell.update_in(cx, |this, window, cx| {
                            this.global_agents_open = false;
                            this.selected_sessions.clear();
                            this.selection_anchor = Some(id);
                            this.open(id, window, cx);
                        });
                    });
                } else {
                    self.no_pending_conversations(cx);
                }
            }
            ComposerNavigation::SpawnBackgroundNewChat { cwd, worktree_cwd, provider, model } => {
                let cwd = cwd.clone();
                let worktree_cwd = worktree_cwd.clone();
                let defaults = self.event_session_defaults(Kind::from_id(provider), model.clone(), &cwd, cx);
                let store = self.store.clone();
                let revision = self.navigation_revision;
                let work = cx.background_executor().spawn(async move {
                    defaults?.create(&*locked(&store)?, &cwd, worktree_cwd)
                });
                cx.spawn(async move |this, cx| {
                    let result = work.await;
                    let _ = this.update_in(cx, |this, window, cx| match result {
                        Ok((summary, settings)) => {
                            let id = summary.id;
                            this.register_event_session(summary, settings, cx);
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
        }
    }

    fn no_pending_conversations(&mut self, cx: &mut Context<Self>) {
        let message = t("No other pending conversations");
        if self.error.as_ref() == Some(&message) {
            return;
        }
        let previous = self.error.replace(message.clone());
        let timer = cx.background_executor().timer(Duration::from_secs(2));
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                if this.error.as_ref() == Some(&message) {
                    this.error = previous;
                    cx.notify();
                }
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn event_session_defaults(
        &self,
        kind: Kind,
        model: Option<String>,
        cwd: &str,
        cx: &App,
    ) -> Result<session_loading::NewSessionDefaults, String> {
        // Validate before NewSessionDefaults creates the persisted draft.
        if let Some(preset) = self.workspace.preferences.new_chat_preset(kind.id(), model.as_deref()) {
            preset.settings()?;
        }
        let choice = new_chat_choice::NewChatChoice { kind, model, verify_catalog: false };
        Ok(session_loading::NewSessionDefaults::read(choice, cwd, &self.workspace.preferences, cx))
    }

    pub(super) fn event_source_worktree(&self, source: i64, cx: &App) -> Option<String> {
        self.sessions.get(&source).map_or_else(
            || self.session_worktrees.get(&source).cloned().flatten(),
            |view| view.read(cx).settings.worktree_cwd.clone(),
        )
    }

    pub(super) fn register_event_session(
        &mut self,
        summary: Session,
        settings: Settings,
        cx: &mut Context<Self>,
    ) -> Entity<Conversation> {
        let id = summary.id;
        self.session_worktrees.insert(id, settings.worktree_cwd.clone());
        self.add(summary, cx);
        let view = self.sessions[&id].clone();
        view.update(cx, |view, cx| view.seed_new_settings(settings, cx));
        self.order.retain(|session| *session != id);
        self.order.insert(0, id);
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::json;

    #[gpui::test]
    fn send_and_next_uses_pending_priority_then_recency_across_projects(cx: &mut TestAppContext) {
        let (window, newest, source) = super::super::tests::window(cx);
        window.update(cx, |shell, _, cx| {
            let chat = shell.sessions[&source].clone();
            let store = shell.store.clone();
            for (rank, bucket) in ["needs_input", "failed", "attention", "running"].into_iter().enumerate() {
                let mut summary = locked(&store).unwrap().create("codex", "/work/monocode").unwrap();
                summary.updated_at = rank as u64 + 1;
                shell.remote_details.insert(summary.id, json!({"bucket": bucket}));
                shell.add(summary, cx);
            }
            shell.sessions[&newest].update(cx, |chat, _| chat.summary.updated_at = 2);
            for id in [newest, source] {
                shell.remote_details.insert(id, json!({"bucket": "needs_input"}));
            }
            chat.update(cx, |_, cx| cx.emit(ComposerNavigation::JumpNextPending { exclude: source }));
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |shell, w, cx| {
            assert_eq!(shell.workspace.active, Some(newest));
            assert_eq!(shell.workspace.project, "/work/another-project");
            assert!(shell.sessions[&newest].read(cx).input.focus_handle(cx).is_focused(w));
        }).unwrap();
    }

    #[gpui::test]
    fn send_and_next_keeps_current_tab_and_expires_the_empty_queue_notice(cx: &mut TestAppContext) {
        let (window, other, source) = super::super::tests::window(cx);
        window.update(cx, |shell, _, cx| {
            shell.remote_details.insert(other, json!({"bucket": "running"}));
            shell.sessions[&source].update(cx, |_, cx| {
                cx.emit(ComposerNavigation::JumpNextPending { exclude: source });
            });
        }).unwrap();
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("app-error").is_some());
        window.update(visual, |shell, _, _| {
            assert_eq!(shell.workspace.active, Some(source));
            assert_eq!(shell.error.as_deref(), Some("No other pending conversations"));
        }).unwrap();
        visual.executor().advance_clock(Duration::from_secs(2));
        visual.run_until_parked();
        assert!(visual.debug_bounds("app-error").is_none());
    }

    #[gpui::test]
    fn send_and_next_opens_a_focused_blank_while_the_original_stays_busy(cx: &mut TestAppContext) {
        let (window, _, source) = super::super::tests::window(cx);
        window.update(cx, |shell, _, cx| {
            shell.sessions[&source].update(cx, |chat, cx| {
                chat.busy = true;
                cx.emit(ComposerNavigation::SpawnBackgroundNewChat {
                    cwd: chat.summary.cwd.clone(),
                    worktree_cwd: Some("/work/monocode-copy".into()),
                    provider: "claude".into(),
                    model: Some("claude-fixture".into()),
                });
            });
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |shell, w, cx| {
            let id = shell.workspace.active.unwrap();
            assert_ne!(id, source);
            assert!(shell.workspace.open_sessions().contains(&source));
            assert!(shell.sessions[&source].read(cx).busy);
            let chat = shell.sessions[&id].read(cx);
            assert_eq!(chat.summary.cwd, "/work/monocode");
            assert_eq!(chat.summary.provider, "claude");
            assert_eq!(chat.settings.model.as_deref(), Some("claude-fixture"));
            assert_eq!(chat.settings.worktree_cwd.as_deref(), Some("/work/monocode-copy"));
            assert!(!chat.summary.has_messages && chat.input.read(cx).content.is_empty());
            assert!(chat.input.focus_handle(cx).is_focused(w));
        }).unwrap();
    }

    #[gpui::test]
    fn send_and_next_skips_attention_subagents_but_jumps_to_needs_input_subagents(
        cx: &mut TestAppContext,
    ) {
        let (window, subagent, source) = super::super::tests::window(cx);
        let main_other = window.update(cx, |shell, _, cx| {
            let main_other = locked(&shell.store).unwrap().create("codex", "/work/monocode").unwrap();
            let id = main_other.id;
            shell.session_summaries.insert(id, main_other);
            shell.order.push(id);
            shell.started_by.insert(subagent, source);
            shell.remote_details.insert(subagent, json!({"bucket": "attention"}));
            shell.remote_details.insert(id, json!({"bucket": "attention"}));
            shell.sessions[&source].update(cx, |_, cx| {
                cx.emit(ComposerNavigation::JumpNextPending { exclude: source });
            });
            id
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |shell, _, cx| {
            assert_eq!(shell.workspace.active, Some(main_other));
            shell.remote_details.insert(subagent, json!({"bucket": "needs_input"}));
            shell.sessions[&main_other].update(cx, |_, cx| {
                cx.emit(ComposerNavigation::JumpNextPending { exclude: main_other });
            });
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |shell, _, _| {
            assert_eq!(shell.workspace.active, Some(subagent));
        }).unwrap();
    }
}
