use super::*;
use crate::{i18n::t, modal, transcript::PaseoForkBoundary};
use serde::Deserialize;
use serde_json::json;

pub(super) struct Confirmation {
    excerpt: String,
    boundary: Option<PaseoForkBoundary>,
    row_end: usize,
    local_seed: Option<ForkContextSeed>,
    focus: gpui::FocusHandle,
}

pub(super) struct PendingContext {
    pub(super) seed: ForkContextSeed,
    pub(super) prompt: String,
    pub(super) attachments: Vec<std::path::PathBuf>,
}

const MISSING_BOUNDARY: &str = "Selected turn has no Paseo fork boundary.";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteContext {
    title: Option<String>,
    text: String,
    item_count: usize,
}

impl Conversation {
    pub(super) fn can_fork(&self, cx: &Context<Self>) -> bool {
        self.history_ready()
            && self.settings.mono.is_none()
            && if self.is_remote() {
                !self.summary.archived
                    && self.remote_state.online
                    && !self.remote_state.unbound
                    && self.remote_state.capabilities.contains("paseo.fork")
            } else {
                !self.transcript.read(cx).source_rows().is_empty()
            }
    }

    pub(super) fn confirm_fork(
        &mut self,
        turn: usize,
        row_end: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.forking || !self.can_fork(cx) {
            return;
        }
        let transcript = self.transcript.read(cx);
        let rows = transcript.history_rows();
        let Some((through, prompt)) = rows.get(..=row_end).zip(rows.get(turn)) else {
            return;
        };
        let boundary = self.is_remote().then(|| transcript.paseo_fork_boundary(turn, row_end)).flatten();
        if self.is_remote() && boundary.is_none() && through.len() < rows.len() {
            self.status = t(MISSING_BOUNDARY);
            cx.notify();
            return;
        }
        let trimmed = prompt.text.trim();
        let mut chars = trimmed.chars();
        let mut excerpt: String = chars.by_ref().take(160).collect();
        if chars.next().is_some() {
            excerpt.push('…');
        }
        let focus = cx.focus_handle();
        self.fork_confirmation = Some(Confirmation {
            excerpt,
            boundary,
            row_end,
            local_seed: (!self.is_remote()).then(|| ForkContextSeed {
                title: Some(self.summary.title.clone()),
                text: monocode_core::response::handoff(through),
                item_count: through
                    .iter()
                    .filter(|row| row.first && matches!(row.role.as_str(), "user" | "assistant"))
                    .count(),
                source_provider: self.summary.provider.clone(),
                is_remote_paseo: false,
            }),
            focus: focus.clone(),
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(super) fn close_fork(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.fork_confirmation.take().is_none() {
            return false;
        }
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
        true
    }

    fn fork_session(&mut self, new_worktree: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(confirmation) = self.fork_confirmation.take() else {
            return;
        };
        window.focus(&self.input.focus_handle(cx), cx);
        let source_session_id = self.summary.id;
        let cwd = self.execution_cwd().to_owned();
        let provider = self.summary.provider.clone();
        let model = self.model.clone();
        let emit = move |seed, source_workspace_id, cx: &mut Context<Self>| {
            cx.emit(ForkSessionRequest {
                source_session_id,
                cwd,
                source_workspace_id,
                provider,
                model,
                new_worktree,
                seed,
            });
        };
        cx.notify();
        if let Some(seed) = confirmation.local_seed {
            emit(seed, None, cx);
            return;
        }
        if confirmation.boundary.is_none()
            && confirmation.row_end + 1 != self.transcript.read(cx).history_rows().len()
        {
            self.status = t(MISSING_BOUNDARY);
            cx.notify();
            return;
        }
        let Some(client) = self.remote_state.client.clone() else {
            return;
        };
        self.forking = true;
        let store = self.store.clone();
        let source_provider = self.summary.provider.clone();
        let source_workspace_id = self.remote_state.workspace_id.clone();
        let work = cx.background_executor().spawn(async move {
            let remote = locked(&store)?
                .remote_session(source_session_id)?
                .ok_or("Missing remote session")?;
            let machine = remote.machine(&client)?;
            let session_id = remote.session_id.ok_or("Missing remote session")?;
            let mut params = json!({"sessionId": session_id});
            match confirmation.boundary {
                Some(PaseoForkBoundary::Cursor(epoch, seq)) => {
                    params["boundaryCursor"] = json!({"epoch":epoch,"seq":seq});
                }
                Some(PaseoForkBoundary::AssistantMessage(id)) => {
                    params["boundaryMessageId"] = json!(id);
                }
                None => {}
            }
            let result = client.request(&machine.id, "paseo.forkContext", params)?;
            let source_workspace_id = if source_workspace_id.is_none() && !new_worktree {
                let sessions = client.request(&machine.id, "sessions.list", json!({
                    "projectId": remote.project.project_id,
                }))?;
                sessions.as_array().into_iter().flatten()
                    .find(|entry| entry["id"] == session_id)
                    .and_then(|entry| entry["paseoWorkspaceId"].as_str())
                    .map(str::to_owned)
            } else {
                source_workspace_id
            };
            let context: RemoteContext = serde_json::from_value(result).map_err(|e| e.to_string())?;
            let seed = ForkContextSeed {
                title: context.title,
                text: context.text,
                item_count: context.item_count,
                source_provider,
                is_remote_paseo: true,
            };
            Ok::<_, String>((seed, source_workspace_id))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.forking = false;
                match result {
                    Ok((seed, workspace)) => emit(seed, workspace, cx),
                    Err(error) => {
                        this.status = t("Could not fork conversation: {error}").replace("{error}", &error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn fork_modal(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let confirmation = self.fork_confirmation.as_ref()?;
        let title = t("Fork from here");
        let card = modal::card()
            .id("fork-dialog")
            .debug_selector(|| "fork-dialog".into())
            .role(Role::Dialog)
            .aria_label(title.clone())
            .w(px(460.))
            .max_w_full()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                modal::card_body()
                    .child(modal::title(title))
                    .child(div().mt_2().text_size(px(13.)).text_color(content(0.65))
                        .child(confirmation.excerpt.clone()))
                    .child(div().mt_4().flex().flex_wrap().gap_2()
                        .child(modal::primary_button("fork-current-workspace", t("Fork in current workspace"))
                            .debug_selector(|| "fork-current-workspace".into())
                            .on_click(cx.listener(|this, _, window, cx| this.fork_session(false, window, cx))))
                        .child(modal::ghost_button("fork-new-worktree", t("Fork in new worktree"))
                            .debug_selector(|| "fork-new-worktree".into())
                            .on_click(cx.listener(|this, _, window, cx| this.fork_session(true, window, cx))))
                        .child(modal::ghost_button("fork-cancel", t("Cancel"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_fork(window, cx);
                            })))),
            );
        let overlay = div()
            .id("fork-overlay")
            .track_focus(&confirmation.focus)
            .absolute().inset_0().occlude()
            .flex().items_center().justify_center()
            .child(modal::scrim("fork-scrim"))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                this.close_fork(window, cx);
            }))
            .child(modal::enter("fork-enter", card));
        Some(modal::window_overlay(window, overlay).into_any_element())
    }

    pub(crate) fn apply_fork_context(&mut self, seed: ForkContextSeed, cx: &mut Context<Self>) {
        self.fork_context = Some(seed);
        cx.notify();
    }

    pub(super) fn fork_context_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let seed = self.fork_context.as_ref()?;
        Some(
            paseo_capsule("fork-context-chip")
                .debug_selector(|| "fork-context-chip".into())
                .ml(px(4.))
                .mb(px(4.))
                .child(icon("git-branch", 13.))
                .child(t("Forked context · {count} messages").replace("{count}", &seed.item_count.to_string()))
                .child(
                    tool_pill("remove-fork-context", "Remove forked context")
                        .aria_label(t("Remove forked context"))
                        .child(icon("x", 12.))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.fork_context = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    pub(super) fn prepare_fork_attachment(&self) -> Result<Option<std::path::PathBuf>, String> {
        let Some(seed) = self.fork_context.as_ref() else {
            return Ok(None);
        };
        if !seed.is_remote_paseo {
            return Ok(None);
        }
        if !self.paseo_allows_text_attachments()
            || !self.remote_state.capabilities.contains("attachments.upload")
        {
            return Err(t("This Paseo host cannot send forked context as a text attachment."));
        }
        let dir = locked(&self.store)?
            .thread_attachments_dir(self.summary.id)?
            .unwrap_or_else(|| std::env::temp_dir().join("monocode-attachments"));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join(format!("paseo-fork-context-{}.txt", monocode_core::mono::new_id()));
        std::fs::write(&path, &seed.text).map_err(|e| e.to_string())?;
        let mut attachments = self.attachments.clone();
        attachments.push(path.clone());
        if let Err(error) = monocode_core::composer::validate_attachments(&attachments) {
            let _ = std::fs::remove_file(path);
            return Err(error);
        }
        Ok(Some(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext, size};
    use std::sync::Mutex;

    #[gpui::test]
    fn fork_while_running_keeps_source_rows_and_sends_only_the_selected_turn(cx: &mut TestAppContext) {
        let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
        let summary = store.create("codex", "/repo").unwrap();
        let requests = Arc::new(Mutex::new(Vec::<ForkSessionRequest>::new()));
        let seen = requests.clone();
        let window = cx.open_window(size(px(900.), px(680.)), |_, cx| {
            let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
            view.loaded = true;
            view.busy = true;
            view.summary.has_messages = true;
            view.transcript.update(cx, |transcript, cx| {
                let mut history = monocode_core::transcript::Transcript::default();
                for (role, text) in [
                    ("user", "Original question"), ("assistant", "Original answer"),
                    ("user", "Later prompt"), ("assistant", "Later answer"),
                ] {
                    let row = history.begin(role);
                    history.rows[row].text = text.into();
                }
                transcript.patch(0, history.rows, cx);
                transcript.streaming(true, cx);
                transcript.set_hovered_prompt_for_test(Some(0), cx);
            });
            view.sync_transcript_actions(cx);
            cx.subscribe(&cx.entity(), move |_, _, event: &ForkSessionRequest, _| {
                seen.lock().unwrap().push(event.clone());
            }).detach();
            view
        });
        cx.update(|cx| cx.set_reduce_motion(true));
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        let button = visual.debug_bounds("fork-from-turn").unwrap();
        visual.simulate_click(button.center(), Default::default());
        visual.refresh().unwrap();
        let button = visual.debug_bounds("fork-new-worktree").unwrap();
        visual.simulate_click(button.center(), Default::default());
        visual.run_until_parked();
        let requests = requests.lock().unwrap();
        let [request] = requests.as_slice() else { panic!("expected one request: {requests:?}") };
        assert!(request.new_worktree);
        assert_eq!(request.seed.item_count, 2);
        assert!(request.seed.text.contains("Original answer"));
        assert!(!request.seed.text.contains("Later"));
        window.update(visual, |view, _, cx| {
            assert!(view.busy);
            assert_eq!(view.transcript.read(cx).history_rows()[3].text, "Later answer");
            assert!(view.settings.handoff.is_none());
            view.apply_fork_context(request.seed.clone(), cx);
            assert!(view.prepare_fork_attachment().unwrap().is_none());
            assert_eq!(view.fork_context.as_ref().unwrap().text, request.seed.text);
        }).unwrap();
    }

    #[gpui::test]
    fn local_fork_keeps_context_after_provider_startup_failure(cx: &mut TestAppContext) {
        let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
        let missing_cwd = std::env::temp_dir().join(monocode_core::mono::new_id());
        let summary = store.create("codex", missing_cwd.to_str().unwrap()).unwrap();
        let window = cx.open_window(size(px(900.), px(680.)), |_, cx| {
            let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
            view.loaded = true;
            view.apply_fork_context(ForkContextSeed {
                title: None, text: "Earlier conversation".into(), item_count: 2,
                source_provider: "codex".into(), is_remote_paseo: false,
            }, cx);
            view
        });
        window.update(cx, |view, _, cx| {
            view.input.update(cx, |input, cx| input.set_text("Continue".into(), cx));
            view.send(cx);
            assert!(view.busy);
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |view, _, _| {
            assert!(!view.busy);
            assert_ne!(view.status, "Ready");
            assert_eq!(view.fork_context.as_ref().unwrap().text, "Earlier conversation");
        }).unwrap();
    }

    #[gpui::test]
    fn paseo_fork_uses_boundary_and_exact_source_workspace(cx: &mut TestAppContext) {
        let snapshot = json!({
            "projectId":"paseo:/repo", "revision":1, "status":"idle", "updatedAt":100,
            "session":{"id":"parent", "harness":"codex", "title":"Source", "blocks":[
                {"id":"epoch:1","role":"user","text":"Original prompt","paseoMessageId":"user-only"},
                {"id":"epoch:2","role":"assistant","text":"Original reply","paseoMessageId":"assistant-id","paseoCursor":{"epoch":"epoch","seq":3}},
                {"id":"epoch:4","role":"user","text":"Later prompt","paseoMessageId":"later-user"},
                {"id":"epoch:5","role":"assistant","text":"Later reply","paseoMessageId":"crossed-boundary","paseoCursor":{"epoch":"epoch","seq":7}},
                {"id":"epoch:6","role":"user","text":"Fallback prompt"},
                {"id":"epoch:7","role":"assistant","text":"Fallback reply","paseoMessageId":"fallback-assistant"},
                {"id":"epoch:8","role":"user","text":"Latest prompt"}
            ]}
        });
        let hosted = snapshot.clone();
        let fork_calls = Arc::new(Mutex::new(Vec::new()));
        let seen = fork_calls.clone();
        let host = crate::runtime::remote::TestHost::with_capabilities(
            vec!["paseo.configure", "paseo.fork", "sessions.sync"],
            move |request| match request["method"].as_str().unwrap() {
                "sessions.sync" => Some(json!({"kind":"snapshot","value":hosted})),
                "paseo.forkContext" => {
                    seen.lock().unwrap().push(request["params"].clone());
                    Some(json!({"title":"Fork title","text":"Host-built context","itemCount":2}))
                }
                "sessions.list" => Some(json!([
                    {"id":"other","paseoWorkspaceId":"wrong"},
                    {"id":"parent","paseoWorkspaceId":"source-workspace"}
                ])),
                "commands.dispatch" => Some(serde_json::Value::Null),
                "models.list" => Some(json!({"models":{},"errors":{}})),
                _ => None,
            },
        );
        let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
        let project = store.remember_remote_project("env", &json!({"id":"paseo:/repo","cwd":"/repo"})).unwrap();
        let summary = store.register_remote_summary(&project, &snapshot).unwrap();
        let source_id = summary.id;
        let events = Arc::new(Mutex::new(Vec::<ForkSessionRequest>::new()));
        let seen = events.clone();
        let window = cx.open_window(size(px(900.), px(680.)), |_, cx| {
            let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
            view.remote_state.client = Some(host.client.clone());
            cx.subscribe(&cx.entity(), move |_, _, event: &ForkSessionRequest, _| {
                seen.lock().unwrap().push(event.clone());
            }).detach();
            view.load(cx);
            view
        });
        cx.run_until_parked();
        let (fallback, latest) = window.update(cx, |view, window, cx| {
            view.busy = true;
            assert!(view.can_fork(cx));
            let prompts: Vec<_> = view.transcript.read(cx).history_rows().iter().enumerate()
                .filter_map(|(index, row)| (row.first && row.is_prompt()).then_some(index))
                .collect();
            let [first, later, fallback, latest] = prompts.try_into().unwrap();
            view.confirm_fork(later, fallback - 1, window, cx);
            assert!(view.fork_confirmation.is_none());
            assert_eq!(view.status, MISSING_BOUNDARY);
            view.fork_session(false, window, cx);
            view.confirm_fork(first, later - 1, window, cx);
            view.fork_session(false, window, cx);
            (fallback, latest)
        }).unwrap();
        cx.run_until_parked();
        window.update(cx, |view, window, cx| {
            view.confirm_fork(fallback, latest - 1, window, cx);
            view.fork_session(false, window, cx);
        }).unwrap();
        cx.run_until_parked();
        assert_eq!(*fork_calls.lock().unwrap(), [
            json!({"sessionId":"parent","boundaryCursor":{"epoch":"epoch","seq":3}}),
            json!({"sessionId":"parent","boundaryMessageId":"fallback-assistant"}),
        ]);
        let events = events.lock().unwrap();
        let [request, fallback] = events.as_slice() else { panic!("expected two forks: {events:?}") };
        assert_eq!(fallback.source_workspace_id, request.source_workspace_id);
        assert_eq!(request.source_session_id, source_id);
        assert_eq!(request.source_workspace_id.as_deref(), Some("source-workspace"));
        assert_eq!(request.seed.title.as_deref(), Some("Fork title"));
        assert_eq!(request.seed.text, "Host-built context");
        assert_eq!(request.seed.item_count, 2);
        assert!(request.seed.is_remote_paseo);
        assert!(!request.new_worktree);
    }

    #[gpui::test]
    fn paseo_fork_context_attachment_preparation_keeps_seed_until_submission(cx: &mut TestAppContext) {
        let directory = std::env::temp_dir().join(monocode_core::mono::new_id());
        std::fs::create_dir_all(&directory).unwrap();
        let store = monocode_core::store::Store::open(&directory.join("native.db")).unwrap();
        let project = store.remember_remote_project("env", &json!({"id":"paseo:/repo","cwd":"/repo"})).unwrap();
        let summary = store.create("codex", &project.key).unwrap();
        let attachment_dir = store.thread_attachments_dir(summary.id).unwrap().unwrap();
        cx.update(|cx| {
            cx.new(|cx| {
                let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
                view.loaded = true;
                view.remote_state.online = true;
                view.remote_state.capabilities.extend(["paseo.configure", "attachments.upload"].map(str::to_owned));
                view.apply_fork_context(ForkContextSeed {
                    title: None, text: "Original chat history".into(), item_count: 2,
                    source_provider: "codex".into(), is_remote_paseo: true,
                }, cx);
                assert!(view.prepare_fork_attachment().is_err());
                assert!(view.fork_context.is_some());
                view.remote_state.capabilities.insert("paseo.text-attachments".into());
                let path = view.prepare_fork_attachment().unwrap().unwrap();
                assert!(view.fork_context.is_some());
                assert!(view.attachments.is_empty());
                assert_eq!(path.parent(), Some(attachment_dir.as_path()));
                assert!(path.file_name().unwrap().to_str().unwrap().starts_with("paseo-fork-context-"));
                assert_eq!(std::fs::read_to_string(&path).unwrap(), "Original chat history");
                view.attachments.push(path);
                assert!(!view.remote_send_guard(cx));
                view.remote_state.capabilities.remove("paseo.text-attachments");
                assert!(view.remote_send_guard(cx));
                view
            });
        });
        std::fs::remove_dir_all(directory).unwrap();
    }
}
