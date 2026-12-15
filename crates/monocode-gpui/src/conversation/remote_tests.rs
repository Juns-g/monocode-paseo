//! UI invariants around the host-owned conversation and the next local draft.
use super::*;
use gpui::TestAppContext;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Mutex;

fn conversation(cx: &mut TestAppContext) -> Entity<Conversation> {
    let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
    let mut summary = store.create("codex", "/test-project").unwrap();
    summary.cwd = "remote://remote-ui-tests/home/me/project".into();
    cx.update(|cx| {
        cx.new(|cx| {
            let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
            view.loaded = true;
            view.remote_state.online = true;
            view.remote_state.capabilities =
                ["sessions.draft", "sessions.plan", "attachments.upload"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
            view.input.update(cx, |input, cx| {
                input.set_text("Keep this next message".into(), cx)
            });
            view
        })
    })
}

#[gpui::test]
fn offline_pending_and_busy_guards_preserve_typed_message(cx: &mut TestAppContext) {
    let view = conversation(cx);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            for (loaded, online, pending, busy, expected) in [
                (
                    false,
                    true,
                    false,
                    false,
                    "Wait for this remote conversation",
                ),
                (true, false, false, false, "machine is offline"),
                (true, true, true, false, "command needs confirmation"),
                (true, true, false, true, "remote turn to finish"),
            ] {
                view.loaded = loaded;
                view.remote_state.online = online;
                view.remote_state.pending = pending;
                view.busy = busy;
                view.send(cx);
                assert!(view.status.contains(expected), "{}", view.status);
                assert_eq!(view.input.read(cx).content, "Keep this next message");
                assert!(view.follow_ups.state.messages.is_empty());
                assert!(view.transcript.read(cx).source_rows().is_empty());
            }
            view.busy = false;
        })
    });
}

#[gpui::test]
fn remote_capability_and_command_guards_keep_composer_and_attachments(cx: &mut TestAppContext) {
    let view = conversation(cx);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.remote_state.capabilities.clear();
            view.attachments = vec![PathBuf::from("/home/me/design.png")];
            assert!(view.remote_send_guard(cx));
            assert!(view.status.contains("attachments"));
            assert_eq!(view.attachments.len(), 1);
            view.attachments.clear();
            view.settings.plan = true;
            assert!(view.remote_send_guard(cx));
            assert!(view.status.contains("Plan mode"));
            view.settings.plan = false;
            view.follow_ups.draft_selected = true;
            assert!(view.remote_send_guard(cx));
            assert!(view.status.contains("save drafts"));
            view.follow_ups.draft_selected = false;
            for command in [
                "/operator delegate this",
                "/orchestrate a task",
                "/add-to-folder name",
            ] {
                view.input
                    .update(cx, |input, cx| input.set_text(command.into(), cx));
                assert!(view.remote_send_guard(cx));
                assert_eq!(view.input.read(cx).content.as_ref(), command);
            }
        })
    });
}

#[gpui::test]
fn restoring_host_saved_draft_preserves_the_next_typed_message(cx: &mut TestAppContext) {
    let view = conversation(cx);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.install_remote_draft(&json!({"session": {"blocks": [
            {"id": "saved-remote-draft", "role": "user", "draft": true, "text": "Saved on the host"}
        ]}}), cx);
            let draft = view.follow_ups.state.draft.as_ref().unwrap();
            assert_eq!(draft.id, "saved-remote-draft");
            assert_eq!(draft.text, "Saved on the host");
            assert_eq!(view.input.read(cx).content, "Keep this next message");
            view.install_remote_draft(&json!({"session": {"blocks": []}}), cx);
            assert!(view.follow_ups.state.draft.is_none());
            assert_eq!(view.input.read(cx).content, "Keep this next message");
        })
    });
}

#[gpui::test]
fn dropping_remote_conversation_does_not_cancel_its_host_turn(cx: &mut TestAppContext) {
    let view = conversation(cx);
    let cancel = cx.update(|cx| view.read(cx).cancel.clone());
    cx.update(|_| drop(view));
    cx.run_until_parked();
    assert!(!cancel.load(Ordering::Relaxed));

    let local = conversation(cx);
    let local_cancel = cx.update(|cx| {
        local.update(cx, |view, _| {
            view.summary.cwd = "/local/project".into();
            view.cancel.clone()
        })
    });
    cx.update(|_| drop(local));
    cx.run_until_parked();
    assert!(local_cancel.load(Ordering::Relaxed));
}

struct HostFixture {
    client: Arc<monocode_core::remote::Connections>,
    store: Database,
    summary: monocode_core::store::Session,
    requests: Arc<Mutex<Vec<serde_json::Value>>>,
    stop: Arc<AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
    directory: PathBuf,
    view_barrier: Option<Arc<AtomicBool>>,
    sync_barrier: Option<Arc<AtomicBool>>,
    /// A running host turn goes idle after this many syncs.
    idle_after: Arc<std::sync::atomic::AtomicUsize>,
    /// From this sync on (0: never) the host reports a title it chose itself.
    rename_at: Arc<std::sync::atomic::AtomicUsize>,
    /// A `paseo.history-pages` host appends this many tail blocks to its window.
    tail: Arc<std::sync::atomic::AtomicUsize>,
}
impl HostFixture {
    fn new(running: bool, saved_draft: bool) -> Self {
        Self::with_view_barrier(running, saved_draft, None)
    }
    fn with_view_barrier(
        running: bool,
        saved_draft: bool,
        view_barrier: Option<Arc<AtomicBool>>,
    ) -> Self {
        Self::with_barriers(running, saved_draft, view_barrier, None)
    }
    /// A Paseo host whose `sessions.sync` blocks until `sync_barrier` is set.
    fn with_sync_barrier(sync_barrier: Arc<AtomicBool>) -> Self {
        Self::with_barriers(false, false, None, Some(sync_barrier))
    }
    /// A Paseo host with a bounded window of four blocks and one older page.
    fn paged() -> Self {
        Self::build(false, false, None, None, true)
    }
    fn with_barriers(
        running: bool,
        saved_draft: bool,
        view_barrier: Option<Arc<AtomicBool>>,
        sync_barrier: Option<Arc<AtomicBool>>,
    ) -> Self {
        Self::build(running, saved_draft, view_barrier, sync_barrier, false)
    }
    fn build(
        running: bool,
        saved_draft: bool,
        view_barrier: Option<Arc<AtomicBool>>,
        sync_barrier: Option<Arc<AtomicBool>>,
        paged: bool,
    ) -> Self {
        use std::io::{BufRead, Read, Write};
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let environment = format!("remote-ui-{}-{nonce}", std::process::id());
        let directory = std::env::temp_dir().join(&environment);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let mut descriptor = json!({"protocolVersion": 1, "environmentId": environment, "name": "UI test host", "providers": ["codex"], "capabilities": ["sessions.draft", "sessions.plan", "attachments.upload", "sessions.sync"]});
        if view_barrier.is_some() || sync_barrier.is_some() {
            descriptor["capabilities"]
                .as_array_mut()
                .unwrap()
                .push(json!("paseo.configure"));
        }
        if paged {
            descriptor["capabilities"]
                .as_array_mut()
                .unwrap()
                .extend(["paseo.history-pages", "paseo.preserve-prose"].map(|name| json!(name)));
        }
        let mut snapshot = json!({"projectId": "project", "revision": 1, "status": if running {"running"} else {"idle"}, "runId": if running {json!("host-run")} else {serde_json::Value::Null}, "updatedAt": 42,
            "session": {"id": "host-session", "title": "Conversation on host", "harness": "codex", "model": "codex:gpt-test", "runtimeMode": "supervised", "modelSettings": {}, "blocks": if saved_draft { json!([{ "id": "host-saved-draft", "role": "user", "draft": true, "text": "Saved host draft" }]) } else {json!([])} }
        });
        if paged {
            snapshot["session"]["blocks"] = json!([
                {"id": "w0", "role": "user", "text": "Window question"},
                {"id": "w1", "role": "assistant", "text": "Window answer"},
                {"id": "w2", "role": "user", "text": "Second window question"},
                {"id": "w3", "role": "assistant", "text": "Second window answer"},
            ]);
            snapshot["session"]["historyWindow"] = json!({"epoch": "epoch-1", "before": 40});
        }
        let initial = snapshot.clone();
        let tail = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tails = tail.clone();
        let requests = Arc::new(Mutex::new(vec![]));
        let received = requests.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let blocked_view = view_barrier.clone();
        let blocked_sync = sync_barrier.clone();
        let idle_after = Arc::new(std::sync::atomic::AtomicUsize::new(1));
        let idles = idle_after.clone();
        let rename_at = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let renames = rename_at.clone();
        let server = std::thread::spawn(move || {
            let mut snapshot = snapshot;
            let mut syncs = 0;
            while !done.load(Ordering::Relaxed) {
                let (mut stream, _) = match listener.accept() {
                    Ok(value) => value,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                        continue;
                    }
                    Err(error) => panic!("host accept: {error}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':')
                        && key.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
                received.lock().unwrap().push(request.clone());
                let result = match request["method"].as_str().unwrap() {
                    "environment.describe" => descriptor.clone(),
                    "sessions.sync" => {
                        if let Some(barrier) = &blocked_sync {
                            while !barrier.load(Ordering::Relaxed) && !done.load(Ordering::Relaxed)
                            {
                                std::thread::sleep(std::time::Duration::from_millis(1));
                            }
                        }
                        syncs += 1;
                        let renamed = renames.load(Ordering::Relaxed);
                        if renamed > 0 && syncs >= renamed {
                            snapshot["session"]["title"] = json!("Named by Paseo");
                        }
                        if running && syncs > idles.load(Ordering::Relaxed) {
                            snapshot["status"] = json!("idle");
                            snapshot["runId"] = serde_json::Value::Null;
                            snapshot["revision"] = json!(2);
                        }
                        let mut value = snapshot.clone();
                        let extra = tails.load(Ordering::Relaxed);
                        for index in 0..extra {
                            value["session"]["blocks"].as_array_mut().unwrap().push(json!({"id": format!("tail{index}"), "role": "user", "text": format!("Tail question {index}")}));
                        }
                        value["revision"] =
                            json!(value["revision"].as_u64().unwrap() + extra as u64);
                        json!({"kind": "snapshot", "value": value})
                    }
                    "sessions.historyBefore" => {
                        assert_eq!(request["params"]["epoch"], "epoch-1");
                        assert_eq!(request["params"]["before"], 40);
                        json!({"epoch": "epoch-1", "before": null, "blocks": [
                            {"id": "o0", "role": "user", "text": "Older question"},
                            {"id": "o1", "role": "assistant", "text": "Older answer"},
                        ]})
                    }
                    "commands.dispatch" => {
                        let command = &request["params"];
                        if command["type"] == "view"
                            && let Some(barrier) = &blocked_view
                        {
                            while !barrier.load(Ordering::Relaxed) && !done.load(Ordering::Relaxed)
                            {
                                std::thread::sleep(std::time::Duration::from_millis(1));
                            }
                        }
                        json!({"commandId": command["commandId"], "sessionId": "host-session", "revision": 2})
                    }
                    _ => json!({}),
                };
                let body = json!({"result": result}).to_string();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            }
        });
        let client = Arc::new(monocode_core::remote::Connections::new(&directory));
        client.connect(String::new(), url, "a".repeat(43)).unwrap();
        let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project(
                &environment,
                &json!({"id": "project", "cwd": "/home/me/project", "name": "project"}),
            )
            .unwrap();
        let summary = store.register_remote_summary(&project, &initial).unwrap();
        Self {
            client,
            store: Arc::new(Mutex::new(store)),
            summary,
            requests,
            stop,
            server: Some(server),
            directory,
            view_barrier,
            sync_barrier,
            idle_after,
            rename_at,
            tail,
        }
    }
    fn conversation(&self, cx: &mut TestAppContext) -> Entity<Conversation> {
        cx.update(|cx| {
            cx.new(|cx| {
                let mut view = Conversation::new(self.summary.clone(), self.store.clone(), cx);
                view.remote_state.client = Some(self.client.clone());
                view.input.update(cx, |input, cx| {
                    input.set_text("Keep this next message".into(), cx)
                });
                view.load_remote(cx);
                view
            })
        })
    }
    /// The same conversation in a window, so its transcript lays out and asks for older turns.
    fn window(&self, cx: &mut TestAppContext) -> gpui::WindowHandle<Conversation> {
        cx.update(|cx| {
            crate::input::bind(cx);
            cx.set_global(crate::settings::Preferences {
                composer_mascot: false,
                ..Default::default()
            });
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| {
                    let mut view = Conversation::new(self.summary.clone(), self.store.clone(), cx);
                    view.remote_state.client = Some(self.client.clone());
                    view.load_remote(cx);
                    view
                })
            })
            .unwrap()
        })
    }
    fn wait(&self, view: &Entity<Conversation>, cx: &mut TestAppContext, settled: bool) {
        for _ in 0..1000 {
            cx.run_until_parked();
            if cx.update(|cx| {
                let view = view.read(cx);
                view.loaded && (!settled || (!view.busy && !view.remote_state.refreshing))
            }) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        cx.update(|cx| {
            panic!(
                "remote conversation did not settle: {}",
                view.read(cx).status
            )
        });
    }
}
impl Drop for HostFixture {
    fn drop(&mut self) {
        if let Some(barrier) = &self.view_barrier {
            barrier.store(true, Ordering::Relaxed);
        }
        if let Some(barrier) = &self.sync_barrier {
            barrier.store(true, Ordering::Relaxed);
        }
        self.stop.store(true, Ordering::Relaxed);
        if let Some(server) = self.server.take() {
            let result = server.join();
            if !std::thread::panicking() {
                result.unwrap();
            }
        }
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

#[gpui::test]
fn snapshot_load_restores_host_draft_without_replacing_unsent_composer(cx: &mut TestAppContext) {
    let host = HostFixture::new(false, true);
    let view = host.conversation(cx);
    host.wait(&view, cx, true);
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.remote_state.online);
        assert_eq!(view.summary.title, "Conversation on host");
        assert_eq!(
            view.follow_ups.state.draft.as_ref().unwrap().text,
            "Saved host draft"
        );
        assert_eq!(view.input.read(cx).content, "Keep this next message");
    });
    assert!(
        !host
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r["method"] == "commands.dispatch")
    );
}

/// The GPUI test executor runs the remote observer inline, so the host itself
/// scripts the turn: it renames the conversation on sync 3 and goes idle on 4.
#[gpui::test]
fn a_host_title_change_reaches_the_busy_view_without_a_rename_request(cx: &mut TestAppContext) {
    let host = HostFixture::new(true, false);
    host.idle_after.store(3, Ordering::Relaxed);
    host.rename_at.store(3, Ordering::Relaxed);
    let view = host.conversation(cx);
    let seen = Arc::new(Mutex::new(Vec::<(bool, String)>::new()));
    let log = seen.clone();
    let _changes = cx.update(|cx| {
        cx.subscribe(&view, move |view, _: &SessionChanged, cx| {
            let view = view.read(cx);
            log.lock()
                .unwrap()
                .push((view.busy, view.summary.title.to_string()));
        })
    });
    host.wait(&view, cx, true);
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.summary.title, "Named by Paseo");
        assert_eq!(view.display_title(), "Named by Paseo");
    });
    let seen = seen.lock().unwrap();
    assert!(
        seen.contains(&(true, "Named by Paseo".to_owned())),
        "chrome must be told while the turn is still running: {seen:?}"
    );
    let requests = host.requests.lock().unwrap();
    assert!(
        !requests.iter().any(|r| matches!(
            r["method"].as_str(),
            Some("sessions.update" | "commands.dispatch")
        )),
        "a title from the host must never be written back: {requests:?}"
    );
    drop(requests);
    assert_eq!(
        host.store
            .lock()
            .unwrap()
            .remote_session(host.summary.id)
            .unwrap()
            .unwrap()
            .summary
            .title,
        "Named by Paseo"
    );
}

#[gpui::test]
fn opening_running_host_reattaches_without_dispatching_another_turn(cx: &mut TestAppContext) {
    let host = HostFixture::new(true, false);
    let view = host.conversation(cx);
    host.wait(&view, cx, true);
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.remote_state.online);
        assert_eq!(view.input.read(cx).content, "Keep this next message");
        assert_eq!(
            view.remote_state.snapshot.as_ref().unwrap()["status"],
            "idle"
        );
        assert!(!view.cancel.load(Ordering::Relaxed));
    });
    let requests = host.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .filter(|r| r["method"] == "sessions.sync")
            .count()
            >= 2
    );
    assert!(!requests.iter().any(|r| r["method"] == "commands.dispatch"));
}

#[gpui::test]
fn nudging_observation_resyncs_only_loaded_idle_remote_views(cx: &mut TestAppContext) {
    let host = HostFixture::new(false, false);
    let syncs = || {
        host.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r["method"] == "sessions.sync")
            .count()
    };
    let refreshing = |view: &Entity<Conversation>, cx: &mut TestAppContext| {
        cx.update(|cx| view.read(cx).remote_state.refreshing)
    };
    // Unloaded views never start an initial load from a nudge.
    let unloaded = cx.update(|cx| {
        cx.new(|cx| {
            let mut view = Conversation::new(host.summary.clone(), host.store.clone(), cx);
            view.remote_state.client = Some(host.client.clone());
            view
        })
    });
    cx.update(|cx| unloaded.update(cx, |view, cx| view.nudge_remote_observation(cx)));
    assert!(!refreshing(&unloaded, cx));
    cx.run_until_parked();
    assert_eq!(syncs(), 0);

    let view = host.conversation(cx);
    host.wait(&view, cx, true);
    let settled = syncs();
    // Busy views have their own live sync loop.
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.busy = true;
            view.nudge_remote_observation(cx);
            assert!(!view.remote_state.refreshing);
            view.busy = false;
        })
    });
    cx.run_until_parked();
    assert_eq!(syncs(), settled);
    // A loaded idle view re-syncs immediately without dispatching a turn.
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.nudge_remote_observation(cx);
            assert!(view.remote_state.refreshing);
        })
    });
    host.wait(&view, cx, true);
    assert!(syncs() > settled);
    assert!(
        !host
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r["method"] == "commands.dispatch")
    );
}

#[gpui::test]
fn explicit_retry_reuses_pending_command_and_preserves_new_composer_and_attachment(
    cx: &mut TestAppContext,
) {
    let host = HostFixture::new(false, false);
    let view = host.conversation(cx);
    host.wait(&view, cx, true);
    {
        let store = host.store.lock().unwrap();
        let mut remote = store.remote_session(host.summary.id).unwrap().unwrap();
        remote.outbox.push(json!({"type": "send", "commandId": "original-accepted-command", "sessionId": "host-session", "text": "Earlier message"}));
        store.save_remote_session(&remote).unwrap();
    }
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.remote_state.pending = true;
            view.attachments = vec![PathBuf::from("/unsent/new-attachment.png")];
            view.retry_remote(cx);
            assert_eq!(view.input.read(cx).content, "Keep this next message");
            assert_eq!(
                view.attachments,
                [PathBuf::from("/unsent/new-attachment.png")]
            );
        })
    });
    host.wait(&view, cx, true);
    let requests = host.requests.lock().unwrap();
    let dispatched: Vec<_> = requests
        .iter()
        .filter(|r| r["method"] == "commands.dispatch")
        .collect();
    assert_eq!(dispatched.len(), 1);
    assert_eq!(
        dispatched[0]["params"]["commandId"],
        "original-accepted-command"
    );
    assert_eq!(dispatched[0]["params"]["text"], "Earlier message");
    assert!(!requests.iter().any(|r| r["method"] == "attachments.upload"));
    drop(requests);
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.input.read(cx).content, "Keep this next message");
        assert_eq!(view.attachments.len(), 1);
    });
}

#[gpui::test]
fn rejected_message_restore_preserves_new_draft_then_restores_original_text_and_files(
    cx: &mut TestAppContext,
) {
    let view = conversation(cx);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
        view.remote_state.rejected = Some(json!({
            "error": "Host rejected request: permission denied",
            "commands": [
                {"type": "configure", "commandId": "configure-original"},
                {"type": "send", "commandId": "send-original", "text": "Original rejected message"}
            ],
            "uploads": [{"commandId": "send-original", "path": "/original/rejected.png"}]
        }));
        view.attachments = vec![PathBuf::from("/new/unsent.png")];
        view.restore_remote_message(cx);
        assert_eq!(view.input.read(cx).content, "Keep this next message");
        assert_eq!(view.attachments, [PathBuf::from("/new/unsent.png")]);
        assert!(view.status.contains("Clear the composer"));

        view.input.update(cx, |input, cx| input.set_text(String::new(), cx));
        view.attachments.clear();
        view.restore_remote_message(cx);
        assert_eq!(view.input.read(cx).content, "Original rejected message");
        assert_eq!(view.attachments, [PathBuf::from("/original/rejected.png")]);
    })
    });
}

#[gpui::test]
fn ambiguous_legacy_requests_block_send_retry_and_restore_without_consuming_draft(
    cx: &mut TestAppContext,
) {
    let view = conversation(cx);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.remote_state.rejected = Some(json!({
                "legacyRecovery": true,
                "error": "Open the original desktop to recover older pending requests.",
                "commands": [{"type": "send", "text": "Ambiguous original message"}]
            }));
            view.remote_state.pending = true;
            view.send(cx);
            view.retry_remote(cx);
            view.restore_remote_message(cx);
            assert_eq!(
                view.status,
                "Open the original desktop to recover older pending requests."
            );
            assert_eq!(view.input.read(cx).content, "Keep this next message");
            assert!(!view.busy);
            assert!(view.settings.remote_action.is_none());
            assert!(view.transcript.read(cx).source_rows().is_empty());
        })
    });
}

#[gpui::test]
fn sending_while_remote_turn_runs_shows_a_not_sent_notice_without_a_retry_command(
    cx: &mut TestAppContext,
) {
    for (busy, stopping) in [(true, false), (false, true), (true, true)] {
        let view = conversation(cx);
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, _| view.clone())
                .unwrap()
        });
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        window
            .update(visual, |view, _, cx| {
                view.busy = busy;
                view.stopping = stopping;
                view.attachments = vec![PathBuf::from("/home/me/design.png")];
                view.send(cx);

                assert_eq!(view.input.read(cx).content, "Keep this next message");
                assert_eq!(view.attachments, [PathBuf::from("/home/me/design.png")]);
                assert!(view.follow_ups.state.messages.is_empty());
                assert!(view.settings.remote_action.is_none());
                assert!(!view.cancel.load(Ordering::Relaxed));
                assert_eq!((view.busy, view.stopping), (busy, stopping));
                assert!(view.transcript.read(cx).source_rows().is_empty());
                assert!(!view.remote_state.pending);
                assert!(view.remote_state.error.is_none());
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(
            visual.debug_bounds("remote-send-notice").is_some(),
            "busy={busy} stopping={stopping}: the rejected send must stay visible while the turn runs"
        );
        assert!(
            visual.debug_bounds("remote-retry").is_none(),
            "busy={busy} stopping={stopping}: a busy rejection is not a retryable remote command"
        );
    }
}

#[gpui::test]
fn only_an_unbound_paseo_draft_offers_workspace_selection_without_local_git(
    cx: &mut TestAppContext,
) {
    for bound in [false, true] {
        let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project(
                "remote-ui-tests",
                &json!({"id":"paseo:/repo","cwd":"/repo"}),
            )
            .unwrap();
        let summary = store.create("codex", &project.key).unwrap();
        if bound {
            let mut binding = store.remote_session(summary.id).unwrap().unwrap();
            binding.session_id = Some("already-created-empty-agent".into());
            store.save_remote_session(&binding).unwrap();
        }
        let window = cx.open_window(Default::default(), |_, cx| {
            let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
            view.loaded = true;
            view.remote_state.online = true;
            view.remote_state.capabilities = ["paseo.configure", "paseo.workspaces"]
                .into_iter()
                .map(str::to_owned)
                .collect();
            view
        });
        window
            .update(cx, |view, window, cx| {
                assert!(view.git.is_none());
                assert!(!view.summary.has_messages);
                view.remote_state.workspace_choices = vec![json!({
                    "id":"chosen-workspace","title":"Existing task","cwd":"/repo"
                })];
                view.toggle_menu(ComposerMenu::Workspace, window, cx);
                if bound {
                    assert!(
                        view.menu.is_none(),
                        "an existing empty agent must not offer reparenting"
                    );
                    view.menu_choice("workspace:paseo:existing:chosen-workspace", cx);
                    assert!(view.settings.remote_workspace_id.is_none());
                } else {
                    let mut events = Vec::new();
                    let (_, items, _, _) =
                        view.menu_items(ComposerMenu::Workspace, &mut events, window, cx);
                    let actions: Vec<_> = items
                        .iter()
                        .filter_map(|item| match item {
                            MenuItem::Action(action) => Some(action.id.as_ref()),
                            _ => None,
                        })
                        .collect();
                    assert!(actions.contains(&"workspace:paseo:new"));
                    assert!(!actions.contains(&"workspace:new"));
                    assert!(!actions.contains(&"workspace:existing"));
                    assert!(actions.contains(&"workspace:paseo:existing:chosen-workspace"));
                    view.menu_choice("workspace:paseo:existing:chosen-workspace", cx);
                    assert_eq!(
                        view.settings.remote_workspace_id.as_deref(),
                        Some("chosen-workspace")
                    );
                    view.menu_choice("workspace:paseo:existing:missing", cx);
                    assert_eq!(
                        view.settings.remote_workspace_id.as_deref(),
                        Some("chosen-workspace")
                    );
                    view.menu_choice("workspace:paseo:new", cx);
                    assert!(view.settings.remote_workspace_id.is_none());
                    assert!(view.settings.remote_action.is_none());
                    assert!(view.follow_ups.state.messages.is_empty());
                    assert!(view.transcript.read(cx).source_rows().is_empty());
                }
            })
            .unwrap();
    }
}

#[gpui::test]
fn paseo_new_draft_loads_workspace_choices_over_real_transport_before_enabling_send(
    cx: &mut TestAppContext,
) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    let host = crate::runtime::remote::TestHost::with_capabilities(
        vec!["paseo.configure", "paseo.workspaces"],
        move |request| {
            recorded.lock().unwrap().push(request.clone());
            assert_eq!(request["method"], "paseo.workspaces");
            assert_eq!(request["params"]["projectId"], "paseo:/repo");
            Some(json!([{"id":"chosen-workspace","title":"Existing task","cwd":"/repo"}]))
        },
    );
    let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
    let project = store
        .remember_remote_project("env", &json!({"id":"paseo:/repo","cwd":"/repo"}))
        .unwrap();
    let summary = store.create("codex", &project.key).unwrap();
    let store = Arc::new(Mutex::new(store));
    let window = cx.open_window(Default::default(), |_, cx| {
        let mut view = Conversation::new(summary, store.clone(), cx);
        view.remote_state.client = Some(host.client.clone());
        view.seed_new_settings(
            Settings {
                model: Some("codex:fixture-model".into()),
                ..Default::default()
            },
            cx,
        );
        view.input
            .update(cx, |input, cx| input.set_text("Test; reply 111".into(), cx));
        view
    });
    window.update(cx, |view, _, cx| view.load(cx)).unwrap();
    cx.run_until_parked();
    window
        .update(cx, |view, window, cx| {
            assert!(view.loaded, "actual draft startup failed: {}", view.status);
            assert!(view.remote_state.online);
            assert!(view.remote_state.error.is_none());
            assert!(view.paseo_workspace_draft());
            assert_eq!(view.remote_state.workspace_choices.len(), 1);
            assert_eq!(view.input.read(cx).content, "Test; reply 111");
            assert!(!view.remote_send_guard(cx), "{}", view.status);
            assert!(!view.attaching && !view.busy && !view.stopping);
            view.toggle_menu(ComposerMenu::Workspace, window, cx);
            assert!(view.menu.is_some());
            let binding = locked(&store)
                .unwrap()
                .remote_session(view.summary.id)
                .unwrap()
                .unwrap();
            assert!(binding.session_id.is_none());
            assert!(binding.outbox.is_empty(), "loading must not create or send");
        })
        .unwrap();
    let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    assert!(visual.debug_bounds("paseo-workspace-selector").is_some());
    assert_eq!(requests.lock().unwrap().len(), 1);
}

#[gpui::test]
fn ordinary_remote_hosts_keep_the_existing_worktree_picker(cx: &mut TestAppContext) {
    for (remote, stopping) in [(true, false), (true, true), (false, true)] {
        let view = conversation(cx);
        cx.update(|cx| {
            view.update(cx, |view, _| {
                view.remote_state.capabilities =
                    ["git.worktrees"].into_iter().map(str::to_owned).collect();
                view.git = Some(monocode_core::git::Snapshot::default());
                view.summary.has_messages = false;
                view.stopping = stopping;
                if !remote {
                    view.summary.cwd = "/test-project".into();
                }
                assert_eq!(view.is_remote(), remote);
                assert!(!view.paseo_controls());
            })
        });
        let window = cx
            .update(|cx| cx.open_window(Default::default(), |_, _| view.clone()))
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        let point = window
            .update(visual, |view, _, _| {
                view.workspace_anchor.get().unwrap().center()
            })
            .unwrap();
        visual.simulate_click(point, Default::default());
        visual.run_until_parked();
        window.update(visual, |view, _, cx| {
            assert!(view.menu_is(ComposerMenu::Workspace),
                "remote={remote} stopping={stopping}: ordinary workspace control was blocked: {}", view.status);
            view.menu_choice("workspace:new", cx);
            assert!(view.settings.new_worktree);
            assert!(view.settings.remote_workspace_id.is_none());
        }).unwrap();
    }
}

#[gpui::test]
fn paseo_busy_send_uses_the_native_queue_and_steer_controls(cx: &mut TestAppContext) {
    for prefer_steer in [false, true] {
        let view = conversation(cx);
        let (controls, receiver) = std::sync::mpsc::channel();
        cx.update(|cx| {
            cx.set_global(crate::settings::Preferences {
                follow_up: if prefer_steer { "steer" } else { "queue" }.into(),
                ..Default::default()
            });
            view.update(cx, |view, cx| {
                view.remote_state
                    .capabilities
                    .extend(["paseo.configure".into(), "paseo.steer".into()]);
                view.busy = true;
                view.follow_ups.ready = true;
                view.controls = Some(controls);
                view.send(cx);
                assert!(view.input.read(cx).content.is_empty());
                assert_eq!(view.follow_ups.state.messages.len(), 1);
                assert_eq!(
                    view.follow_ups.state.messages[0].text,
                    "Keep this next message"
                );
                assert_eq!(view.follow_ups.state.messages[0].steer, prefer_steer);
                assert!(!view.remote_state.send_blocked_notice);
                assert!(view.remote_state.rejected.is_none());
                assert!(view.transcript.read(cx).source_rows().is_empty());
            });
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.pump_follow_ups(cx);
            if prefer_steer {
                let c = receiver.try_recv().expect("native steer control");
                assert!(matches!(c.decision, Decision::Steer(_)));
                view.follow_up_delivered(&c.id, cx);
                assert!(view.follow_ups.state.messages.is_empty());
            } else {
                assert!(receiver.try_recv().is_err());
                assert!(view.follow_ups.sending.is_none());
            }
        });
    }
}

/// Synthetic 1000-row Paseo window through the real Conversation/Transcript.
/// Timings are diagnostic, not thresholds tied to this machine's load.
#[gpui::test]
fn paseo_switch_install_timing(cx: &mut TestAppContext) {
    use std::time::Instant;
    let view = conversation(cx);
    let window = cx.update(|cx| {
        cx.open_window(Default::default(), |_, _| view.clone())
            .unwrap()
    });
    let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
    let mut samples = Vec::new();
    for iteration in 0..3 {
        let rows = switch_fixture_rows(iteration);
        let bytes: usize = rows.iter().map(|row| row.text.len()).sum();
        let begin = Instant::now();
        let prepared = crate::transcript::PreparedHistory::new(rows, false);
        let prepare_ms = begin.elapsed().as_secs_f64() * 1000.;
        let begin = Instant::now();
        window
            .update(visual, |view, _, cx| {
                view.summary.has_messages = true;
                view.transcript.update(cx, |transcript, cx| {
                    transcript.paseo_mode();
                    transcript.install_prepared_history(prepared, cx);
                    assert_eq!(transcript.source_rows().len(), 1000);
                    assert!(
                        transcript.source_rows()[999]
                            .text
                            .contains(&format!("{iteration} / 999"))
                    );
                });
            })
            .unwrap();
        let install_ms = begin.elapsed().as_secs_f64() * 1000.;
        let begin = Instant::now();
        visual
            .update_window(window.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .unwrap();
        let layout_ms = begin.elapsed().as_secs_f64() * 1000.;
        samples.push(json!({"iteration":iteration,"rows":1000,"bytes":bytes,"prepareMs":prepare_ms,"installMs":install_ms,"testLayoutMs":layout_ms}));
    }
    println!(
        "paseo-switch-install {}",
        json!({"synthetic":true,"gpu":false,"samples":samples})
    );
}

fn switch_fixture_rows(iteration: usize) -> Vec<monocode_core::transcript::Row> {
    (0..1000)
        .map(|i| {
            let role = match i % 10 {
                0 => "user",
                1 => "reasoning",
                2..=7 => "tool",
                _ => "assistant",
            };
            let text = if role == "tool" {
                let mut tool = monocode_core::tool::ToolCall::new(&format!("tool-{i}"), "read");
                tool.input = json!({"filePath":"src/example.rs"}).to_string();
                tool.output = "Synthetic output\n".repeat(24);
                tool.state = monocode_core::tool::ToolState::Completed;
                serde_json::to_string(&tool).unwrap()
            } else {
                format!(
                    "## Synthetic {iteration} / {i}\n\n{}\n```rust\nfn example() {{}}\n```",
                    "Native Markdown **content**. ".repeat(12)
                )
            };
            monocode_core::transcript::Row {
                role: role.into(),
                text,
                first: true,
                sent_at: None,
            }
        })
        .collect()
}

#[gpui::test]
fn paseo_history_installs_before_view_acknowledgement(cx: &mut TestAppContext) {
    let barrier = Arc::new(AtomicBool::new(false));
    let host = HostFixture::with_view_barrier(false, true, Some(barrier.clone()));
    let view = host.conversation(cx);
    host.wait(&view, cx, true);
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.loaded && !view.loading && view.remote_state.online);
        assert_eq!(
            view.follow_ups.state.draft.as_ref().unwrap().text,
            "Saved host draft"
        );
    });
    for _ in 0..1000 {
        cx.run_until_parked();
        if host
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r["params"]["type"] == "view")
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(!barrier.load(Ordering::Relaxed));
    assert_eq!(
        host.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r["params"]["type"] == "view")
            .count(),
        1
    );
    barrier.store(true, Ordering::Relaxed);
}

#[gpui::test]
fn marking_a_loaded_paseo_view_acknowledges_it_once(cx: &mut TestAppContext) {
    // The view barrier fixture advertises Paseo; a released barrier never blocks.
    let host = HostFixture::with_view_barrier(false, false, Some(Arc::new(AtomicBool::new(true))));
    let views = || {
        host.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r["params"]["type"] == "view")
            .count()
    };
    // Unloaded views never acknowledge.
    let unloaded = cx.update(|cx| {
        cx.new(|cx| {
            let mut view = Conversation::new(host.summary.clone(), host.store.clone(), cx);
            view.remote_state.client = Some(host.client.clone());
            view.remote_state
                .capabilities
                .insert("paseo.configure".into());
            view
        })
    });
    assert!(!cx.update(|cx| unloaded.update(cx, |view, cx| view.mark_remote_viewed(cx))));
    cx.run_until_parked();
    assert_eq!(views(), 0);

    let view = host.conversation(cx);
    host.wait(&view, cx, true);
    // The initial open acknowledged once; wait for that request to land.
    for _ in 0..1000 {
        cx.run_until_parked();
        if views() == 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(views(), 1);
    // A repeat right after the initial acknowledgement is throttled.
    assert!(!cx.update(|cx| view.update(cx, |view, cx| view.mark_remote_viewed(cx))));
    cx.update(|cx| view.update(cx, |view, _| view.remote_state.viewed_at = None));
    // One request in flight at a time.
    let (first, second) = cx.update(|cx| {
        view.update(cx, |view, cx| {
            (view.mark_remote_viewed(cx), view.mark_remote_viewed(cx))
        })
    });
    assert!(first && !second);
    for _ in 0..1000 {
        cx.run_until_parked();
        if views() == 2 && !cx.update(|cx| view.read(cx).remote_state.viewing) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(views(), 2);
    assert!(!cx.update(|cx| view.read(cx).remote_state.viewing));
    assert!(
        !host
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r["params"]["type"] == "send")
    );
}

#[test]
#[cfg(target_os = "macos")]
#[ignore = "Requires Metal; same real Conversation, synthetic history, no daemon or OS window"]
fn render_paseo_switch_timing_fixture() {
    use std::time::Instant;
    let mut cx = gpui::HeadlessAppContext::with_platform(
        Arc::new(gpui_apple::AppleTextSystem::new()),
        Arc::new(crate::assets::Assets),
        || {
            Ok(Some(Box::new(
                gpui_apple::metal_renderer::MetalHeadlessRenderer::new(),
            )))
        },
    );
    let window = cx
        .open_window(gpui::size(px(1180.), px(800.)), |_, cx| {
            let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
            let mut summary = store.create("codex", "/synthetic").unwrap();
            summary.cwd = "remote://fixture/synthetic".into();
            summary.has_messages = true;
            cx.new(|cx| {
                let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
                view.loaded = true;
                view
            })
        })
        .unwrap();
    let mut samples = Vec::new();
    for i in 0..3 {
        let begin = Instant::now();
        let prepared = crate::transcript::PreparedHistory::new(switch_fixture_rows(i), false);
        let prepare_ms = begin.elapsed().as_secs_f64() * 1000.;
        let begin = Instant::now();
        cx.update_window(window.into(), |view, _, cx| {
            view.downcast::<Conversation>()
                .unwrap()
                .update(cx, |view, cx| {
                    view.transcript.update(cx, |v, cx| {
                        v.paseo_mode();
                        v.install_prepared_history(prepared, cx);
                    });
                });
        })
        .unwrap();
        let install_ms = begin.elapsed().as_secs_f64() * 1000.;
        let begin = Instant::now();
        cx.update_window(window.into(), |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
        cx.run_until_parked();
        let draw_ms = begin.elapsed().as_secs_f64() * 1000.;
        samples.push(json!({"iteration":i,"prepareMs":prepare_ms,"installMs":install_ms,"metalDrawMs":draw_ms}));
    }
    if let Some(directory) = std::env::var_os("PASEO_SWITCH_RENDER_DIR") {
        std::fs::create_dir_all(&directory).unwrap();
        cx.capture_screenshot(window.into())
            .unwrap()
            .save(PathBuf::from(directory).join("r14-switch.png"))
            .unwrap();
    }
    println!(
        "paseo-switch-metal {}",
        json!({"synthetic":true,"rows":1000,"samples":samples})
    );
}

#[gpui::test]
fn paseo_cold_open_shows_loading_until_first_snapshot_lands(cx: &mut TestAppContext) {
    let barrier = Arc::new(AtomicBool::new(false));
    let host = HostFixture::with_sync_barrier(barrier.clone());
    cx.update(|cx| {
        let mut preferences = crate::settings::Preferences::default();
        preferences
            .extra
            .insert(crate::paseo_host::PROJECT_SELECTION.into(), json!({}));
        cx.set_global(preferences);
    });
    // The sidebar index lists a never-loaded conversation as having content.
    let mut summary = host.summary.clone();
    summary.has_messages = true;
    let window = cx.update(|cx| {
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| {
                let mut view = Conversation::new(summary, host.store.clone(), cx);
                view.remote_state.client = Some(host.client.clone());
                view.load_remote(cx);
                view
            })
        })
        .unwrap()
    });
    let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
    visual.refresh().unwrap();
    window
        .update(visual, |view, _, _| assert!(view.loading && !view.loaded))
        .unwrap();
    assert!(visual.debug_bounds("paseo-cold-open-loading").is_some());
    barrier.store(true, Ordering::Relaxed);
    for _ in 0..1000 {
        visual.run_until_parked();
        if window.update(visual, |view, _, _| view.loaded).unwrap() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    visual.refresh().unwrap();
    window
        .update(visual, |view, _, _| assert!(view.loaded && !view.loading))
        .unwrap();
    assert!(visual.debug_bounds("paseo-cold-open-loading").is_none());
}

#[gpui::test]
fn cold_open_loading_line_is_paseo_only_and_never_hides_an_error(cx: &mut TestAppContext) {
    let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
    let mut summary = store.create("codex", "/test-project").unwrap();
    summary.cwd = "remote://remote-ui-tests/home/me/project".into();
    summary.has_messages = true;
    cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
    let window = cx.update(|cx| {
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| {
                let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
                view.loading = true;
                view
            })
        })
        .unwrap()
    });
    let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
    visual.refresh().unwrap();
    // An ordinary remote host (no Paseo prototype) renders as before.
    assert!(visual.debug_bounds("paseo-cold-open-loading").is_none());
    visual.update(|_, cx| {
        let mut preferences = crate::settings::Preferences::default();
        preferences
            .extra
            .insert(crate::paseo_host::PROJECT_SELECTION.into(), json!({}));
        cx.set_global(preferences);
    });
    window.update(visual, |_, _, cx| cx.notify()).unwrap();
    visual.refresh().unwrap();
    assert!(visual.debug_bounds("paseo-cold-open-loading").is_some());
    // A failed load keeps the error path, not a perpetual loading line.
    window
        .update(visual, |view, _, cx| {
            view.remote_state.error = Some("offline".into());
            cx.notify();
        })
        .unwrap();
    visual.refresh().unwrap();
    assert!(visual.debug_bounds("paseo-cold-open-loading").is_none());
}

fn history_texts(view: &Entity<Conversation>, cx: &mut TestAppContext) -> Vec<String> {
    cx.update(|cx| {
        view.read(cx)
            .transcript
            .read(cx)
            .history_rows()
            .iter()
            .map(|row| row.text.clone())
            .collect()
    })
}

#[gpui::test]
fn paged_paseo_window_keeps_an_older_page_through_the_next_idle_sync(cx: &mut TestAppContext) {
    let host = HostFixture::paged();
    let window = host.window(cx);
    let view = window.root(cx).unwrap();
    host.wait(&view, cx, true);
    let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
    let window_rows = history_texts(&view, visual);
    assert!(
        window_rows.iter().any(|text| text == "Window question"),
        "{window_rows:?}"
    );
    visual.update(|_, cx| {
        let transcript = view.read(cx).transcript.read(cx);
        assert_eq!(transcript.older_history_cursor(), Some(40));
    });

    // The short window's top is on screen: laying it out reads the page above it.
    let mut paged = false;
    for _ in 0..1000 {
        visual.refresh().unwrap();
        visual.run_until_parked();
        paged = history_texts(&view, visual)
            .iter()
            .any(|text| text == "Older question");
        if paged {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(paged, "the older page never arrived");
    let with_page = history_texts(&view, visual);
    let older = with_page
        .iter()
        .position(|text| text == "Older question")
        .unwrap();
    let first = with_page
        .iter()
        .position(|text| text == "Window question")
        .unwrap();
    assert!(older < first, "{with_page:?}");
    let page_requests = |host: &HostFixture| {
        host.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r["method"] == "sessions.historyBefore")
            .cloned()
            .collect::<Vec<_>>()
    };
    let requests = page_requests(&host);
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0]["params"]["sessionId"], "host-session");
    assert_eq!(requests[0]["params"]["limit"], 100);
    visual.update(|_, cx| {
        let transcript = view.read(cx).transcript.read(cx);
        assert!(transcript.history_complete(), "the host had no older block");
        assert_eq!(transcript.older_history_cursor(), Some(40));
    });

    // The next idle sync: the host window gained a tail block.
    host.tail.store(1, Ordering::Relaxed);
    visual.update(|_, cx| view.update(cx, |view, cx| view.refresh_remote_snapshot(cx)));
    host.wait(&view, visual, true);
    visual.refresh().unwrap();
    visual.run_until_parked();
    let synced = history_texts(&view, visual);
    let mut expected = with_page.clone();
    // A user block projects to its text and an (empty) attachment row.
    expected.extend(["Tail question 0".to_owned(), "[]".to_owned()]);
    assert_eq!(
        synced, expected,
        "every row once, the page kept above the window"
    );
    assert_eq!(
        page_requests(&host).len(),
        1,
        "the sync does not re-read the page"
    );
    visual.update(|_, cx| {
        let transcript = view.read(cx).transcript.read(cx);
        assert_eq!(
            transcript.source_rows().len(),
            expected.len() - (with_page.len() - 6)
        );
    });
}

#[gpui::test]
fn unpaged_host_installs_the_snapshot_without_a_window_or_pager(cx: &mut TestAppContext) {
    let host = HostFixture::new(false, true);
    let view = host.conversation(cx);
    host.wait(&view, cx, true);
    cx.update(|cx| {
        let transcript = view.read(cx).transcript.read(cx);
        assert!(transcript.history_complete());
        assert_eq!(transcript.older_history_cursor(), None);
    });
}

fn menu_action_ids(
    view: &mut Conversation,
    kind: ComposerMenu,
    window: &mut Window,
    cx: &mut Context<Conversation>,
) -> Vec<String> {
    let mut events = Vec::new();
    let (_, items, _, _) = view.menu_items(kind, &mut events, window, cx);
    items
        .iter()
        .filter_map(|item| match item {
            MenuItem::Action(action) => Some(action.id.to_string()),
            _ => None,
        })
        .collect()
}

fn paseo_image_conversation(
    cx: &mut TestAppContext,
    capabilities: &[&str],
) -> gpui::WindowHandle<Conversation> {
    let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
    let mut summary = store.create("codex", "/test-project").unwrap();
    summary.cwd = "remote://remote-ui-tests/home/me/project".into();
    let capabilities: Vec<String> = capabilities.iter().map(|c| c.to_string()).collect();
    cx.open_window(Default::default(), |_, cx| {
        let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
        view.loaded = true;
        view.remote_state.online = true;
        view.remote_state.capabilities = capabilities.into_iter().collect();
        view
    })
}

#[gpui::test]
fn paseo_composer_add_menu_allows_image_upload_and_keeps_access_plan_draft_blocked(
    cx: &mut TestAppContext,
) {
    let window = paseo_image_conversation(cx, &["paseo.configure", "attachments.upload"]);
    window
        .update(cx, |view, window, cx| {
            assert!(view.paseo_controls());
            view.toggle_menu(ComposerMenu::Add, window, cx);
            assert!(view.menu_is(ComposerMenu::Add), "{}", view.status);
            let actions = menu_action_ids(view, ComposerMenu::Add, window, cx);
            assert_eq!(actions, ["upload"]);
            view.menu = None;
            view.toggle_menu(ComposerMenu::Access, window, cx);
            assert!(view.menu.is_none());
            assert!(view.status.contains("Paseo"));
        })
        .unwrap();
    // A bridge without upload support keeps the plus menu closed and says why.
    let window = paseo_image_conversation(cx, &["paseo.configure"]);
    window
        .update(cx, |view, window, cx| {
            view.toggle_menu(ComposerMenu::Add, window, cx);
            assert!(view.menu.is_none());
            assert!(view.status.contains("图片附件"), "{}", view.status);
        })
        .unwrap();
    // Ordinary remote hosts keep the full menu.
    let window = paseo_image_conversation(cx, &["attachments.upload", "sessions.plan"]);
    window
        .update(cx, |view, window, cx| {
            assert!(!view.paseo_controls());
            let actions = menu_action_ids(view, ComposerMenu::Add, window, cx);
            assert!(actions.contains(&"plan".to_owned()) && actions.contains(&"draft".to_owned()));
        })
        .unwrap();
}

#[gpui::test]
fn paseo_rejects_non_image_attachments_on_add_and_send(cx: &mut TestAppContext) {
    let dir =
        std::env::temp_dir().join(format!("paseo-attach-ui-{}", monocode_core::mono::new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (png, pdf, txt) = (dir.join("a.png"), dir.join("b.pdf"), dir.join("c.txt"));
    for path in [&png, &pdf, &txt] {
        std::fs::write(path, b"x").unwrap();
    }
    let window = paseo_image_conversation(cx, &["paseo.configure", "attachments.upload"]);
    window
        .update(cx, |view, _, cx| {
            view.add_attachments(vec![pdf.clone()], cx);
            assert!(view.attachments.is_empty() && view.pending_attachments.is_empty());
            assert!(view.attachment_error.as_deref().unwrap().contains("图片"));
            // One unsupported file rejects the whole batch atomically.
            view.attachment_error = None;
            view.add_attachments(vec![png.clone(), txt.clone()], cx);
            assert!(view.attachments.is_empty() && view.pending_attachments.is_empty());
            assert!(!view.attaching);
            assert!(view.attachment_error.is_some());
            view.add_attachments(vec![png.clone()], cx);
            assert!(view.attaching);
            // Defense in depth: a non-image that slipped in still cannot be sent.
            view.attachments = vec![pdf.clone()];
            assert!(view.remote_send_guard(cx));
            assert!(view.status.contains("图片附件"), "{}", view.status);
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |view, _, _| {
            assert_eq!(view.attachments, [pdf.clone(), png.clone()]);
            assert!(view.attachment_error.is_none());
        })
        .unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
fn paseo_sends_image_attachment_over_real_transport_including_image_only(cx: &mut TestAppContext) {
    use base64::Engine;
    let png_bytes = b"\x89PNG\r\n\x1a\nfake-png".to_vec();
    let dir =
        std::env::temp_dir().join(format!("paseo-send-img-{}", monocode_core::mono::new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("shot.png");
    std::fs::write(&png, &png_bytes).unwrap();

    let uploaded: Arc<Mutex<Vec<(String, Vec<u8>)>>> = Arc::new(Mutex::new(Vec::new()));
    let sends: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let drop_second_send_once = Arc::new(AtomicBool::new(false));
    let uploaded_ref = uploaded.clone();
    let sends_ref = sends.clone();
    let drop_ref = drop_second_send_once.clone();
    let expected_bytes = png_bytes.clone();
    let revision = Arc::new(std::sync::atomic::AtomicU64::new(1));
    let rev_ref = revision.clone();

    let host = crate::runtime::remote::TestHost::with_capabilities(
        vec![
            "paseo.configure",
            "paseo.steer",
            "attachments.upload",
            "attachments.read",
            "sessions.sync",
        ],
        move |request| match request["method"].as_str().unwrap() {
            "sessions.sync" => {
                let rev = rev_ref.load(Ordering::Relaxed);
                Some(json!({
                    "kind": "snapshot",
                    "value": {
                        "projectId": "paseo:/repo",
                        "revision": rev,
                        "status": "idle",
                        "runId": null,
                        "updatedAt": 100 + rev,
                        "session": {
                            "id": "paseo-session",
                            "title": "Paseo image chat",
                            "harness": "codex",
                            "model": "codex:gpt-test",
                            "runtimeMode": "full-access",
                            "modelSettings": {},
                            "blocks": []
                        }
                    }
                }))
            }
            "attachments.upload" => {
                let params = &request["params"];
                let id = params["id"].as_str().unwrap().to_owned();
                assert_eq!(params["offset"], 0);
                assert_eq!(params["size"], expected_bytes.len());
                let chunk = base64::engine::general_purpose::STANDARD
                    .decode(params["data"].as_str().unwrap())
                    .unwrap();
                assert_eq!(chunk, expected_bytes);
                uploaded_ref.lock().unwrap().push((id, chunk.clone()));
                Some(json!({"offset": chunk.len()}))
            }
            "commands.dispatch" => {
                let command = &request["params"];
                if command["type"] == "send" {
                    sends_ref.lock().unwrap().push(command.clone());
                    if drop_ref.swap(false, Ordering::Relaxed) {
                        return None;
                    }
                }
                let rev = rev_ref.fetch_add(1, Ordering::Relaxed) + 1;
                Some(json!({
                    "commandId": command["commandId"],
                    "sessionId": "paseo-session",
                    "revision": rev
                }))
            }
            other => panic!("unexpected method: {other}"),
        },
    );

    let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
    let project = store
        .remember_remote_project("env", &json!({"id": "paseo:/repo", "cwd": "/repo"}))
        .unwrap();
    let initial = json!({
        "projectId": "paseo:/repo",
        "revision": 1,
        "status": "idle",
        "updatedAt": 100,
        "session": {
            "id": "paseo-session",
            "title": "Paseo image chat",
            "harness": "codex",
            "model": "codex:gpt-test",
            "runtimeMode": "full-access",
            "modelSettings": {},
            "blocks": []
        }
    });
    let summary = store.register_remote_summary(&project, &initial).unwrap();
    let store = Arc::new(Mutex::new(store));
    let view = cx.update(|cx| {
        cx.new(|cx| {
            let mut view = Conversation::new(summary, store.clone(), cx);
            view.remote_state.client = Some(host.client.clone());
            view.load_remote(cx);
            view
        })
    });
    let wait_settled = |cx: &mut TestAppContext| {
        for _ in 0..1000 {
            cx.run_until_parked();
            if cx.update(|cx| {
                let view = view.read(cx);
                view.loaded && !view.busy && !view.remote_state.refreshing && !view.attaching
            }) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        cx.update(|cx| panic!("conversation did not settle: {}", view.read(cx).status));
    };
    wait_settled(cx);

    // 1. Image-only send (empty text + PNG attachment).
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            assert!(view.paseo_controls());
            view.input
                .update(cx, |input, cx| input.set_text(String::new(), cx));
            view.add_attachments(vec![png.clone()], cx);
        })
    });
    wait_settled(cx);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            assert_eq!(view.attachments, [png.clone()]);
            view.send(cx);
            assert!(view.attachments.is_empty());
        })
    });
    wait_settled(cx);

    assert_eq!(uploaded.lock().unwrap().len(), 1);
    {
        let dispatches = sends.lock().unwrap();
        assert_eq!(dispatches.len(), 1);
        assert_eq!(dispatches[0]["text"], "");
        let att = &dispatches[0]["attachments"][0];
        assert_eq!(att["id"], uploaded.lock().unwrap()[0].0);
        assert_eq!(att["name"], "shot.png");
        assert_eq!(att["mimeType"], "image/png");
        assert_eq!(att["kind"], "image");
        assert_eq!(att["size"], png_bytes.len());
    }

    // 2. Text + image send with a lost HTTP response followed by idempotent retry.
    drop_second_send_once.store(true, Ordering::Relaxed);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.input.update(cx, |input, cx| {
                input.set_text("Inspect screenshot".into(), cx)
            });
            view.add_attachments(vec![png.clone()], cx);
        })
    });
    wait_settled(cx);
    cx.update(|cx| view.update(cx, |view, cx| view.send(cx)));
    wait_settled(cx);

    // Upload completed once; the dropped send reply leaves the command pending.
    assert_eq!(uploaded.lock().unwrap().len(), 2);
    assert_eq!(sends.lock().unwrap().len(), 2);
    cx.update(|cx| assert!(view.read(cx).remote_state.pending));

    cx.update(|cx| view.update(cx, |view, cx| view.retry_remote(cx)));
    wait_settled(cx);

    // Retry reuses the exact commandId and does not re-upload the attachment.
    assert_eq!(uploaded.lock().unwrap().len(), 2);
    {
        let dispatches = sends.lock().unwrap();
        assert_eq!(dispatches.len(), 3);
        assert_eq!(dispatches[1]["commandId"], dispatches[2]["commandId"]);
        assert_eq!(dispatches[2]["text"], "Inspect screenshot");
        assert_eq!(
            dispatches[2]["attachments"][0]["id"],
            uploaded.lock().unwrap()[1].0
        );
    }
    cx.update(|cx| assert!(!view.read(cx).remote_state.pending));
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
fn paseo_draft_worktree_menu_flyout_pill_and_send_guard_never_invoke_local_prepare_worktree(
    cx: &mut TestAppContext,
) {
    let worktree_requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let wt_counter = worktree_requests.clone();
    let host = crate::runtime::remote::TestHost::with_capabilities(
        vec!["paseo.configure", "paseo.workspaces", "paseo.worktrees"],
        move |request| match request["method"].as_str().unwrap() {
            "paseo.workspaces" => {
                Some(json!([{"id":"ws-1","title":"Existing task","cwd":"/repo"}]))
            }
            "paseo.worktrees" => {
                wt_counter.fetch_add(1, Ordering::Relaxed);
                assert_eq!(request["params"]["projectId"], "paseo:/repo");
                Some(json!({
                    "projectId": "paseo:/repo",
                    "isGitRepo": true,
                    "currentBranch": "main",
                    "branches": ["main", "develop"],
                    "worktrees": [
                        {
                            "path": "/repo",
                            "branchName": "main",
                            "containsCwd": true,
                            "isPaseoOwned": false,
                            "workspaceId": "ws-1"
                        },
                        {
                            "path": "/repo-wt/feat-existing",
                            "branchName": "feat/existing",
                            "containsCwd": false,
                            "isPaseoOwned": true,
                            "workspaceId": null
                        }
                    ],
                    "workspaces": [
                        {"id":"ws-1","title":"Existing task","cwd":"/repo","branch":"main","isWorktree":false}
                    ]
                }))
            }
            other => panic!("unexpected method: {other}"),
        },
    );

    let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
    let project = store
        .remember_remote_project("env", &json!({"id":"paseo:/repo","cwd":"/repo"}))
        .unwrap();
    let summary = store.create("codex", &project.key).unwrap();
    let store = Arc::new(Mutex::new(store));
    let window = cx.open_window(Default::default(), |_, cx| {
        let mut view = Conversation::new(summary, store.clone(), cx);
        view.remote_state.client = Some(host.client.clone());
        view.input
            .update(cx, |input, cx| input.set_text("Build F6".into(), cx));
        view
    });
    window.update(cx, |view, _, cx| view.load(cx)).unwrap();
    cx.run_until_parked();

    // 1. Verify remote_send_guard never invokes local prepare_worktree in Paseo mode even if new_worktree is true.
    window
        .update(cx, |view, _, cx| {
            assert!(view.loaded);
            assert!(view.paseo_workspace_draft());
            view.settings.new_worktree = true;
            view.settings.worktree_cwd = None;
            assert!(!view.remote_send_guard(cx));
            assert!(!view.preparing_worktree);
            view.settings.new_worktree = false;
            assert_eq!(view.paseo_workspace_pill_label().as_ref(), "新建独立工作区");
        })
        .unwrap();

    // 2. Opening ComposerMenu::Workspace lazily fetches paseo.worktrees once (and caches within 10s).
    window
        .update(cx, |view, window, cx| {
            view.toggle_menu(ComposerMenu::Workspace, window, cx);
        })
        .unwrap();
    for _ in 0..200 {
        cx.run_until_parked();
        if cx.update(|cx| {
            window
                .read(cx)
                .unwrap()
                .remote_state
                .worktree_info
                .is_some()
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(worktree_requests.load(Ordering::Relaxed), 1);

    // Re-open menu so items include the loaded worktrees & branches; cached info avoids a second RPC.
    window
        .update(cx, |view, window, cx| {
            view.close_menu(window, cx);
            view.toggle_menu(ComposerMenu::Workspace, window, cx);
            let actions = menu_action_ids(view, ComposerMenu::Workspace, window, cx);
            assert!(actions.contains(&"workspace:paseo:new".to_owned()));
            assert!(actions.contains(&"workspace:paseo:new-worktree".to_owned()));
            assert!(
                actions
                    .contains(&"workspace:paseo:worktree-path:/repo-wt/feat-existing".to_owned())
            );
            assert!(actions.contains(&"workspace:paseo:existing:ws-1".to_owned()));

            // 3. Interact with the PaseoWorktreeForm flyout.
            let menu = view.menu.as_ref().unwrap().menu.clone();
            let flyout = menu.read(cx).test_flyout("workspace:paseo:new-worktree");
            let form: Entity<super::PaseoWorktreeForm> = flyout.downcast().unwrap();
            form.update(cx, |form, cx| {
                assert_eq!(form.base_branch.as_deref(), Some("main"));
                assert_eq!(form.branches, vec!["main", "develop"]);
                // Invalid branch name is rejected in the form without closing.
                form.branch_input
                    .update(cx, |input, cx| input.set_text("../bad".into(), cx));
                assert!(!form.confirm(cx));
                assert!(form.error.is_some());

                // Valid branch name + base branch confirms and updates settings + pill label.
                form.branch_input
                    .update(cx, |input, cx| input.set_text("feat/f6-branch".into(), cx));
                form.base_branch = Some("develop".into());
                assert!(form.confirm(cx));
            });
        })
        .unwrap();
    cx.run_until_parked();

    window
        .update(cx, |view, _, cx| {
            assert_eq!(
                view.settings.remote_worktree,
                Some(monocode_core::agent::RemoteWorktreeSpec {
                    action: "branch-off".into(),
                    branch_name: Some("feat/f6-branch".into()),
                    base_branch: Some("develop".into()),
                    ref_name: Some("develop".into()),
                })
            );
            assert!(view.settings.remote_workspace_id.is_none());
            assert!(view.settings.worktree_cwd.is_none());
            assert_eq!(
                view.paseo_workspace_pill_label().as_ref(),
                "新 Worktree：feat/f6-branch"
            );

            // 4. Direct quick-action with empty branch name uses auto-naming pill label.
            view.menu_choice("workspace:paseo:new-worktree", cx);
            assert_eq!(
                view.paseo_workspace_pill_label().as_ref(),
                "新 Worktree：自动命名"
            );

            // 5. Selecting an existing Git worktree path sets worktree_cwd and clears remote_worktree.
            view.menu_choice("workspace:paseo:worktree-path:/repo-wt/feat-existing", cx);
            assert!(view.settings.remote_worktree.is_none());
            assert!(view.settings.remote_workspace_id.is_none());
            assert_eq!(
                view.settings.worktree_cwd.as_deref(),
                Some("remote://env/repo-wt/feat-existing")
            );
            assert_eq!(
                view.paseo_workspace_pill_label().as_ref(),
                "Worktree：feat/existing"
            );

            // 6. Switching back to "新建独立工作区" resets all worktree/workspace fields cleanly.
            view.menu_choice("workspace:paseo:new", cx);
            assert!(view.settings.remote_worktree.is_none());
            assert!(view.settings.remote_workspace_id.is_none());
            assert!(view.settings.worktree_cwd.is_none());
            assert_eq!(view.paseo_workspace_pill_label().as_ref(), "新建独立工作区");
        })
        .unwrap();
    assert_eq!(worktree_requests.load(Ordering::Relaxed), 1);
}

#[gpui::test]
fn rejected_notice_wraps_inside_the_window_and_offers_no_dead_restore_button(
    cx: &mut TestAppContext,
) {
    use gpui::{Bounds, WindowBounds, WindowOptions, point, size};
    let error = "Host rejected request: Couldn't confirm model \"claude-opus-5-5\" with the API, so the model was not changed. Try again, or run /model to see available models.";
    // A settings-only rejection has nothing to put back; a rejected send does.
    for (commands, restorable) in [
        (
            json!([{"type": "configure", "model": "claude:claude-opus-5-5"}]),
            false,
        ),
        (
            json!([{"type": "configure"}, {"type": "send", "text": "hello"}]),
            true,
        ),
    ] {
        let view = conversation(cx);
        cx.update(|cx| {
            view.update(cx, |view, _| {
                view.remote_state.error = Some(error.into());
                view.remote_state.rejected =
                    Some(json!({"error": error, "commands": commands, "uploads": []}));
            })
        });
        let width = px(600.);
        let window = cx
            .update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(width, px(560.)),
                        ))),
                        ..Default::default()
                    },
                    |_, _| view.clone(),
                )
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        visual.refresh().unwrap();
        let text = visual
            .debug_bounds("remote-notice-text")
            .expect("rejected notice");
        assert!(
            text.right() <= width,
            "notice text runs off the window: {text:?}"
        );
        assert!(
            text.size.height > px(20.),
            "a long notice wraps instead of clipping: {text:?}"
        );
        let button = visual.debug_bounds("remote-retry");
        assert_eq!(
            button.is_some(),
            restorable,
            "restore button for {commands}"
        );
        if let Some(button) = button {
            assert!(
                button.right() <= width,
                "restore button pushed off the window: {button:?}"
            );
        }
    }
}

#[gpui::test]
fn paseo_steer_of_a_queued_image_says_text_only_and_keeps_it_queued(cx: &mut TestAppContext) {
    let view = conversation(cx);
    let (controls, receiver) = std::sync::mpsc::channel();
    cx.update(|cx| {
        cx.set_global(crate::settings::Preferences {
            follow_up: "queue".into(),
            ..Default::default()
        });
        view.update(cx, |view, cx| {
            view.remote_state
                .capabilities
                .extend(["paseo.configure".into(), "paseo.steer".into()]);
            view.busy = true;
            view.follow_ups.ready = true;
            view.controls = Some(controls);
            view.send(cx);
            assert_eq!(view.follow_ups.state.messages.len(), 1);
            let id = view.follow_ups.state.messages[0].id.clone();
            view.follow_ups.state.messages[0]
                .attachments
                .push(PathBuf::from("/tmp/screenshot.png"));
            view.steer_queued(&id, cx);
            let message = &view.follow_ups.state.messages[0];
            assert_eq!(
                message.error.as_deref(),
                Some("Paseo steering supports text only.")
            );
            assert!(!message.steer);
            assert!(view.follow_ups.requested.is_none());
        });
    });
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        view.pump_follow_ups(cx);
        assert!(
            receiver.try_recv().is_err(),
            "an image is never steered into a Paseo turn"
        );
        assert_eq!(
            view.follow_ups.state.messages.len(),
            1,
            "it waits for the next turn"
        );
        // Without the image the same button steers as before.
        let id = view.follow_ups.state.messages[0].id.clone();
        view.follow_ups.state.messages[0].attachments.clear();
        view.steer_queued(&id, cx);
        assert!(view.follow_ups.state.messages[0].error.is_none());
    });
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        view.pump_follow_ups(cx);
        let control = receiver.try_recv().expect("text-only steer control");
        assert!(matches!(control.decision, Decision::Steer(_)));
    });
}

fn commands_fixture(
    modes: bool,
) -> (
    crate::runtime::remote::TestHost,
    impl FnOnce(&mut Window, &mut gpui::App) -> Entity<Conversation>,
    Arc<Mutex<Vec<serde_json::Value>>>,
) {
    let snapshot = json!({"projectId":"paseo:/repo","revision":1,"status":"idle","updatedAt":100,
        "session":{"id":"agent","title":"Workspace","harness":"codex","model":"codex:gpt-test",
            "runtimeMode":"supervised","modelSettings":{},"paseoSessionMetrics":[{"label":"Session cost","value":"$0.08"}],"blocks":[
                {"id":"q","role":"user","text":"Review the changes","startedAt":100,"sentAt":100,"durationMs":3000},
                {"id":"a","role":"assistant","text":"The checks passed.","sentAt":3100,"paseoTurnMetrics":[{"label":"Output tokens","value":"51","tone":"ok"}]}]}
    });
    let initial = snapshot.clone();
    let sends = Arc::new(Mutex::new(Vec::new()));
    let received = sends.clone();
    let host = crate::runtime::remote::TestHost::with_capabilities(
        vec![
            "attachments.upload",
            "paseo.configure",
            "paseo.commands",
            "paseo.steer",
            "sessions.sync",
        ],
        move |r| match r["method"].as_str()? {
            "sessions.sync" => Some(json!({"kind":"snapshot","value":snapshot})),
            "paseo.commands" => {
                assert_eq!(r["params"], json!({"sessionId":"agent"}));
                let mut commands = vec![
                    json!({"name":"review","description":"Review changes","argumentHint":"[path]"}),
                ];
                if modes {
                    commands.extend([
                        json!({"name":"compact","description":"Compact context","argumentHint":""}),
                        json!({"name":"plan","description":"Plan work","argumentHint":"[task]"}),
                    ]);
                }
                Some(json!({"commands":commands}))
            }
            "commands.dispatch" => {
                if r["params"]["type"] == "send" {
                    received.lock().unwrap().push(r["params"].clone());
                }
                Some(json!({"sessionId":"agent","commandId":r["params"]["commandId"],"revision":1}))
            }
            "models.list" => Some(json!({"models":{},"errors":{}})),
            _ => None,
        },
    );
    let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
    let project = store
        .remember_remote_project("env", &json!({"id":"paseo:/repo","cwd":"/repo"}))
        .unwrap();
    let summary = store.register_remote_summary(&project, &initial).unwrap();
    let client = host.client.clone();
    let open = move |_: &mut Window, cx: &mut gpui::App| {
        cx.new(|cx| {
            let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
            view.remote_state.client = Some(client);
            view.load_remote(cx);
            view
        })
    };
    (host, open, sends)
}

#[gpui::test]
fn paseo_slash_commands_match_the_agent_and_dispatch_verbatim(cx: &mut TestAppContext) {
    for prompt in ["/review   src/A.rs\n  keep spacing  ", "/plan", "/compact"] {
        let modes = !prompt.starts_with("/review");
        let (_host, open, sends) = commands_fixture(modes);
        let window = cx.update(|cx| {
            cx.set_reduce_motion(true);
            cx.set_global(crate::settings::Preferences::default());
            cx.open_window(Default::default(), open).unwrap()
        });
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        window
            .update(visual, |v, w, cx| {
                w.focus(&v.input.focus_handle(cx), cx);
                v.input.update(cx, |i, cx| i.set_text("/".into(), cx));
            })
            .unwrap();
        for _ in 0..400 {
            visual.run_until_parked();
            if visual.debug_bounds("paseo-command-review").is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(
            visual.debug_bounds("paseo-command-review").is_some(),
            "agent command missing"
        );
        for selector in ["paseo-command-plan", "paseo-command-compact"] {
            assert_eq!(visual.debug_bounds(selector).is_some(), modes);
        }
        let option = visual.debug_bounds("paseo-command-review").unwrap();
        visual.simulate_click(option.center(), Default::default());
        visual.run_until_parked();
        window
            .update(visual, |v, _, cx| {
                assert_eq!(v.input.read(cx).content.as_ref(), "/review ");
                let unknown = if modes { "/operator" } else { "/compact" };
                v.input.update(cx, |i, cx| i.set_text(unknown.into(), cx));
                v.send(cx);
                assert_eq!(
                    v.status,
                    crate::i18n::t("This command is not supported in this Paseo session.")
                );
                assert_eq!(v.input.read(cx).content.as_ref(), unknown);
                v.input.update(cx, |i, cx| i.set_text(prompt.into(), cx));
                v.attachments.push("/tmp/image.png".into());
                v.send(cx);
                assert_eq!(
                    v.status,
                    crate::i18n::t("Remove the attachments to run this command.")
                );
                assert_eq!(v.input.read(cx).content.as_ref(), prompt);
                assert_eq!(v.attachments.len(), 1);
                v.attachments.clear();
                v.send(cx);
            })
            .unwrap();
        for _ in 0..500 {
            visual.run_until_parked();
            if !sends.lock().unwrap().is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let sent = sends.lock().unwrap();
        assert_eq!(sent.len(), 1, "{prompt}");
        assert_eq!(sent[0]["text"], prompt);
        assert!(sent[0].get("intent").is_none());
    }
}

#[gpui::test]
fn paseo_dispatches_slash_prefixed_prose_and_paths_while_blocking_local_only_commands(
    cx: &mut TestAppContext,
) {
    let (_host, open, sends) = commands_fixture(false);
    let window = cx.update(|cx| {
        cx.set_reduce_motion(true);
        cx.set_global(crate::settings::Preferences::default());
        cx.open_window(Default::default(), open).unwrap()
    });
    let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
    for _ in 0..400 {
        visual.run_until_parked();
        if visual.debug_bounds("paseo-command-review").is_some()
            || !window.read_with(visual, |v, _| !v.loaded).unwrap_or(true)
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    window
        .update(visual, |v, w, cx| {
            w.focus(&v.input.focus_handle(cx), cx);
            v.input.update(cx, |i, cx| i.set_text("/".into(), cx));
        })
        .unwrap();
    for _ in 0..400 {
        visual.run_until_parked();
        if visual.debug_bounds("paseo-command-review").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }

    window
        .update(visual, |v, _, cx| {
            for blocked in [
                "/operator delegate",
                "/orchestrator run",
                "/orchestrate task",
                "/mcp",
                "/stage",
                "/commit",
                "/visualize flow",
                "/add-to-folder demo",
                "/plan step",
                "/compact",
            ] {
                v.input.update(cx, |i, cx| i.set_text(blocked.into(), cx));
                v.send(cx);
                assert_eq!(
                    v.status,
                    crate::i18n::t("This command is not supported in this Paseo session."),
                    "blocked command: {blocked}"
                );
                assert_eq!(v.input.read(cx).content.as_ref(), blocked);
                assert!(!v.settings.plan && !v.settings.operator && !v.settings.orchestrator);
            }
            v.input
                .update(cx, |i, cx| i.set_text("/draft save".into(), cx));
            v.send(cx);
            assert!(v.status.contains("save drafts"), "{}", v.status);
            assert_eq!(v.input.read(cx).content.as_ref(), "/draft save");
        })
        .unwrap();
    visual.run_until_parked();
    assert!(sends.lock().unwrap().is_empty());

    let prompts = [
        "/ai 为啥要评测，直接用什么 bjev? 还是啥\n然后评测没必要吧",
        "/Users/demo/src/lib.rs 帮我看下",
    ];
    for (idx, prompt) in prompts.iter().enumerate() {
        window
            .update(visual, |v, _, cx| {
                v.status = "Ready".into();
                v.input
                    .update(cx, |i, cx| i.set_text((*prompt).into(), cx));
                v.send(cx);
                assert_eq!(v.input.read(cx).content.as_ref(), "");
                assert!(!v.settings.plan && !v.settings.operator && !v.settings.orchestrator);
            })
            .unwrap();
        for _ in 0..500 {
            visual.run_until_parked();
            if sends.lock().unwrap().len() > idx {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        window
            .update(visual, |v, _, _| {
                v.busy = false;
            })
            .unwrap();
    }
    let sent = sends.lock().unwrap();
    assert_eq!(sent.len(), prompts.len());
    for (idx, prompt) in prompts.iter().enumerate() {
        assert_eq!(sent[idx]["text"], *prompt);
    }
}

#[gpui::test]
fn paseo_metrics_show_reported_values_in_turn_and_session_details(cx: &mut TestAppContext) {
    let (_host, open, _) = commands_fixture(true);
    let window = cx.update(|cx| {
        cx.set_reduce_motion(true);
        cx.set_global(crate::settings::Preferences::default());
        cx.open_window(Default::default(), open).unwrap()
    });
    let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
    for _ in 0..500 {
        visual.run_until_parked();
        if window.update(visual, |v, _, _| v.loaded).unwrap() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    for (trigger, value) in [
        ("turn-metrics-1", "metric-Output tokens-51"),
        ("context-meter", "metric-Session cost-$0.08"),
    ] {
        visual.refresh().unwrap();
        let bounds = visual.debug_bounds(trigger).expect(trigger);
        visual.simulate_mouse_move(bounds.center(), None, Default::default());
        visual.run_until_parked();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds(value).is_some(), "{value}");
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "Requires Metal; writes PNGs to MONOCODE_GAPS_SHOTS"]
fn paseo_command_and_metric_shots() {
    let out = PathBuf::from(std::env::var_os("MONOCODE_GAPS_SHOTS").unwrap());
    struct Backdrop(Entity<Conversation>);
    impl gpui::Render for Backdrop {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(shell_fill())
                .text_color(content(1.))
                .child(self.0.clone())
        }
    }
    for theme in ["dark", "light"] {
        let (_host, open, _) = commands_fixture(true);
        let prefs = crate::settings::Preferences {
            theme: theme.into(),
            composer_mascot: false,
            ..Default::default()
        };
        crate::theme::configure(&prefs, false);
        let mut cx = gpui::HeadlessAppContext::with_platform(
            Arc::new(gpui_apple::AppleTextSystem::new()),
            Arc::new(crate::assets::Assets),
            || {
                Ok(Some(Box::new(
                    gpui_apple::metal_renderer::MetalHeadlessRenderer::new(),
                )))
            },
        );
        cx.allow_parking();
        cx.update(|cx| {
            cx.set_global(prefs);
            cx.set_reduce_motion(true);
        });
        let mut conversation = None;
        let window = cx
            .open_window(gpui::size(px(920.), px(520.)), |w, cx| {
                let view = open(w, cx);
                conversation = Some(view.clone());
                cx.new(|_| Backdrop(view))
            })
            .unwrap();
        let view = conversation.unwrap();
        let draw = |cx: &mut gpui::HeadlessAppContext| {
            cx.run_until_parked();
            cx.update_window(window.into(), |_, w, cx| {
                w.refresh();
                w.draw(cx).clear(cx);
            })
            .unwrap();
        };
        for _ in 0..120 {
            draw(&mut cx);
            if cx.update(|cx| view.read(cx).completion.read(cx).paseo_command("/review")) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        cx.update_window(window.into(), |_, w, cx| {
            w.resize(gpui::size(px(720.), px(500.)));
            w.bounds_changed(cx);
            view.update(cx, |v, cx| {
                w.focus(&v.input.focus_handle(cx), cx);
                v.input.update(cx, |i, cx| i.set_text("/".into(), cx));
            });
        })
        .unwrap();
        for _ in 0..4 {
            draw(&mut cx);
        }
        cx.capture_screenshot(window.into())
            .unwrap()
            .save(out.join(format!("C-{theme}.png")))
            .unwrap();
        cx.update(|cx| {
            view.update(cx, |v, cx| {
                v.input.update(cx, |i, cx| i.set_text(String::new(), cx));
                v.context_hovered = theme == "dark";
                cx.notify();
            })
        });
        for _ in 0..4 {
            draw(&mut cx);
        }
        if theme == "light" {
            cx.update_window(window.into(), |_, w, cx| {
                w.dispatch_event(
                    gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                        position: gpui::point(px(137.), px(163.)),
                        ..Default::default()
                    }),
                    cx,
                );
            })
            .unwrap();
            draw(&mut cx);
        }
        cx.capture_screenshot(window.into())
            .unwrap()
            .save(out.join(format!("B-{theme}.png")))
            .unwrap();
    }
}
