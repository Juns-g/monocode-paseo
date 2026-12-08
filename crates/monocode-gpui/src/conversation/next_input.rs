//! Next-message suggestion from the Paseo next-input plugin.
//! The open idle session asks once per finished turn; a failure waits for a click.
use super::*;
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct State {
    /// Placeholder the sidecar reported for the idle session's latest turn.
    token: Option<String>,
    /// Token whose request is in flight; one request per token at a time.
    inflight: Option<String>,
    /// Token already requested on its own; it is never asked again automatically.
    auto: Option<String>,
    /// A suggestion held back because the composer already has text.
    ready: Option<String>,
    notice: Option<String>,
    /// This turn's suggestion already went into the composer.
    filled: bool,
    /// The plugin had nothing to suggest for this turn (or the turn moved on): the button stays hidden.
    empty: bool,
    /// Text a suggestion last put in the composer, kept across turns: while untouched it is not the user's draft.
    suggested: Option<String>,
}

impl State {
    pub(super) fn sync(&mut self, token: Option<String>) {
        if self.token != token {
            *self = Self {
                token,
                inflight: self.inflight.take(),
                suggested: self.suggested.take(),
                ..Self::default()
            };
        }
    }
}

impl Conversation {
    fn can_suggest_next_input(&self) -> bool {
        let state = &self.remote_state;
        self.paseo_controls()
            && state.capabilities.contains("paseo.nextInput")
            && state.next_input.token.is_some()
            && !state.next_input.filled
            && !state.next_input.empty
            && state.online
            && !state.pending
            && !state.unbound
            && !state.rewinding
            && !self.busy
            && !self.stopping
            && !self.needs_approval()
            && self.questions.is_empty()
    }

    fn request_next_input(&mut self, cx: &mut Context<Self>) {
        if !self.can_suggest_next_input() {
            return;
        }
        let Some(token) = self.remote_state.next_input.token.clone() else {
            return;
        };
        if self.remote_state.next_input.inflight.as_deref() == Some(&token) {
            return;
        }
        if self.remote_state.client.is_none() {
            self.remote_state.client = monocode_core::remote::default_connections().ok();
        }
        let Some(client) = self.remote_state.client.clone() else {
            return;
        };
        let state = &mut self.remote_state.next_input;
        // A click over a failure is a retry: without it the plugin answers this token with its cached failure.
        let retry = state.notice.take().is_some();
        state.inflight = Some(token.clone());
        state.ready = None;
        cx.notify();
        let store = self.store.clone();
        let id = self.summary.id;
        let sent = token.clone();
        let generation = self.submission_generation;
        let work = cx.background_executor().spawn(async move {
            let remote = locked(&store)?
                .remote_session(id)?
                .ok_or("Remote session no longer exists")?;
            let session_id = remote.session_id.clone().ok_or("Unbound remote draft")?;
            let machine = remote.machine(&client)?;
            let mut params = json!({"sessionId": session_id, "token": sent});
            if retry {
                params["retry"] = json!(true);
            }
            client.request(&machine.id, "paseo.nextInput", params)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.finish_next_input(token, generation, result, cx)
            });
        })
        .detach();
    }

    fn finish_next_input(
        &mut self,
        token: String,
        generation: u64,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.remote_state.next_input;
        if state.inflight.as_deref() == Some(&token) {
            state.inflight = None;
        }
        // A send, rewind or new snapshot replaced the turn meanwhile: drop the result.
        if state.token.as_deref() != Some(&token)
            || self.submission_generation != generation
            || self.remote_state.rewinding
        {
            cx.notify();
            return;
        }
        let text = match result {
            Ok(value) => match (value["status"].as_str(), value["text"].as_str()) {
                (Some("ready"), Some(text)) if !text.trim().is_empty() => {
                    Ok(text.trim().to_owned())
                }
                // Nothing to suggest is not a failure: hide the button instead of offering a retry.
                (Some("expired" | "empty" | "ready"), _) => {
                    self.remote_state.next_input.empty = true;
                    cx.notify();
                    return;
                }
                (Some("unavailable"), _) => {
                    Err("Suggestion unavailable: Claude or Codex CLI not found.")
                }
                _ => Err("Suggestion failed. Click to retry."),
            },
            Err(_) => Err("Suggestion failed or timed out. Click to retry."),
        };
        match text {
            Ok(text) if self.input.read(cx).content.trim().is_empty() => {
                self.input
                    .update(cx, |input, cx| input.set_text(text.clone(), cx));
                self.remote_state.next_input.filled = true;
                self.remote_state.next_input.suggested = Some(text);
            }
            Ok(text) => self.remote_state.next_input.ready = Some(text),
            Err(notice) => self.remote_state.next_input.notice = Some(crate::i18n::t(notice)),
        }
        cx.notify();
    }

    fn apply_next_input(&mut self, cx: &mut Context<Self>) {
        let Some(text) = self.remote_state.next_input.ready.take() else {
            return;
        };
        self.input
            .update(cx, |input, cx| input.set_text(text.clone(), cx));
        self.remote_state.next_input.filled = true;
        self.remote_state.next_input.suggested = Some(text);
        cx.notify();
    }

    /// The suggestion still sitting untouched in the composer; unlike a typed draft it may be replaced.
    pub(super) fn untouched_next_input(&self, cx: &gpui::App) -> Option<String> {
        let suggested = self.remote_state.next_input.suggested.as_deref()?;
        (self.input.read(cx).content.trim() == suggested).then(|| suggested.to_owned())
    }

    fn auto_request_next_input(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.remote_state.next_input;
        if state.auto.is_some() || state.token.is_none() {
            return;
        }
        state.auto = state.token.clone();
        self.request_next_input(cx);
    }

    /// The suggestion button beside Send. It lives inside the composer so the
    /// shelf cards above keep resting on the composer's edge; a failed request
    /// becomes a retry whose reason shows on hover.
    pub(super) fn next_input_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.can_suggest_next_input() {
            return None;
        }
        let state = &self.remote_state.next_input;
        // Only a rendered (open) conversation asks by itself; background tabs never render.
        if state.auto.is_none() && state.inflight.is_none() {
            let this = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = this.update(cx, |this, cx| this.auto_request_next_input(cx));
            });
        }
        let busy = state.inflight == state.token;
        let notice = state
            .notice
            .clone()
            .filter(|_| !busy && state.ready.is_none());
        let (id, label, glyph) = if busy {
            ("next-input-busy", "Generating suggestion…", "sparkles")
        } else if state.ready.is_some() {
            (
                "next-input-replace",
                "Replace input with suggestion",
                "sparkles",
            )
        } else if notice.is_some() {
            ("next-input-request", "Retry suggestion", "refresh-cw")
        } else {
            ("next-input-request", "Suggest next message", "sparkles")
        };
        let pill = tool_pill(id, label)
            // Rests beside Send; when the row runs short its label shrinks ten times faster than the model picker,
            // down to an icon as wide as the + button.
            .ml_auto()
            .flex_shrink(10.)
            .min_w(px(26.))
            .text_size(px(12.))
            .text_color(content(if busy { 0.5 } else { 0.8 }))
            .child(
                icon(glyph, 13.)
                    .flex_shrink_0()
                    .text_color(if notice.is_some() {
                        tint(AMBER_400, 0.9)
                    } else {
                        content(0.5)
                    }),
            )
            .child(div().min_w_0().truncate().child(crate::i18n::t(label)))
            .when_some(notice, |d, notice| {
                d.aria_description(notice.clone())
                    .tooltip(move |_, cx| cx.new(|_| NoticeTooltip(notice.clone())).into())
            });
        let pill = if busy {
            pill.cursor_default()
        } else if state.ready.is_some() {
            pill.on_click(cx.listener(|this, _, window, cx| {
                this.apply_next_input(cx);
                window.focus(&this.input.focus_handle(cx), cx);
            }))
        } else {
            pill.on_click(cx.listener(|this, _, _, cx| this.request_next_input(cx)))
        };
        Some(pill.into_any_element())
    }
}

/// Why the last request failed, in the app's tooltip style.
struct NoticeTooltip(String);
impl gpui::Render for NoticeTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(pane_fill())
            .border_1()
            .border_color(content(0.15))
            .text_size(px(12.))
            .text_color(content(1.))
            .child(self.0.clone())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use gpui::{Bounds, TestAppContext, WindowBounds, WindowOptions, point, size};
    use std::sync::Mutex;

    #[gpui::test]
    fn open_idle_session_asks_once_per_turn_never_overwrites_and_never_retries(
        cx: &mut TestAppContext,
    ) {
        let preferences = crate::settings::Preferences::default();
        crate::theme::configure(&preferences, false);
        cx.update(|cx| {
            cx.set_global(preferences);
            cx.set_reduce_motion(true);
        });
        let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let host = crate::runtime::remote::TestHost::with_capabilities(
            vec!["paseo.configure", "paseo.nextInput", "sessions.sync"],
            move |request| match request["method"].as_str().unwrap() {
                "sessions.sync" => Some(json!({"kind": "snapshot", "value": {
                    "projectId": "paseo:/repo", "revision": 1, "status": "idle", "runId": null, "updatedAt": 100,
                    "session": {"id": "paseo-session", "title": "Suggest", "harness": "claude",
                        "model": "claude:sonnet", "runtimeMode": "full-access", "modelSettings": {},
                        "paseoNextInput": {"token": "t1"},
                        "blocks": [{"id": "e:1", "role": "user", "text": "hi", "sentAt": 1000, "startedAt": 1000}]}}})),
                "paseo.nextInput" => {
                    let mut seen = seen.lock().unwrap();
                    seen.push(request["params"].clone());
                    // The first call answers; later ones are lost like a timeout.
                    (seen.len() == 1)
                        .then(|| json!({"status": "ready", "text": " Continue please "}))
                }
                "commands.dispatch" if request["params"]["type"] == "view" => Some(
                    json!({"commandId": request["params"]["commandId"], "sessionId": "paseo-session", "revision": 1}),
                ),
                "models.list" => Some(json!({"models": {}, "errors": {}})),
                "git.branches" | "git.worktrees" | "git.index" | "git.diff" => None,
                other => panic!("unexpected method: {other}"),
            },
        );
        let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project("env", &json!({"id": "paseo:/repo", "cwd": "/repo"}))
            .unwrap();
        let summary = store
            .register_remote_summary(
                &project,
                &json!({"projectId": "paseo:/repo", "revision": 1, "status": "idle", "updatedAt": 100,
                    "session": {"id": "paseo-session", "title": "Suggest", "harness": "claude",
                        "model": "claude:sonnet", "runtimeMode": "full-access", "modelSettings": {}, "blocks": []}}),
            )
            .unwrap();
        let store = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(1000.), px(720.)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut view = Conversation::new(summary, store.clone(), cx);
                        view.remote_state.client = Some(host.client.clone());
                        // Typed before the turn's suggestion arrives; it must survive.
                        view.input
                            .update(cx, |input, cx| input.set_text("my draft".into(), cx));
                        view.load_remote(cx);
                        view
                    })
                },
            )
            .unwrap()
        });
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        let settle = |visual: &mut gpui::VisualTestContext,
                      done: &dyn Fn(&Conversation) -> bool| {
            for _ in 0..500 {
                visual.run_until_parked();
                if window.update(visual, |view, _, _| done(view)).unwrap() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            visual.refresh().unwrap();
        };
        settle(visual, &|view| {
            view.loaded && !view.remote_state.refreshing && view.summary.has_messages
        });

        // Rendering the open idle session asks once by itself; typed text is kept until the user replaces it.
        visual.refresh().unwrap();
        settle(visual, &|view| view.remote_state.next_input.ready.is_some());
        for _ in 0..3 {
            visual.refresh().unwrap();
        }
        visual.run_until_parked();
        assert_eq!(
            requests.lock().unwrap().as_slice(),
            [json!({"sessionId": "paseo-session", "token": "t1"})]
        );
        window
            .update(visual, |view, _, cx| {
                assert_eq!(view.input.read(cx).content.as_ref(), "my draft");
            })
            .unwrap();
        assert!(visual.debug_bounds("next-input-replace").is_some());
        // The button sits inside the composer: no row may split the shelf cards from the composer's edge.
        let pill = visual.debug_bounds("next-input-replace").unwrap();
        let composer = visual.debug_bounds("composer-box").unwrap();
        assert!(
            pill.origin.y >= composer.origin.y
                && pill.bottom_right().y <= composer.bottom_right().y,
            "suggestion button {pill:?} must sit inside the composer {composer:?}"
        );
        // A narrow pane squeezes the suggestion before the model picker, and never pushes Send out.
        visual.simulate_resize(size(px(240.), px(720.)));
        visual.refresh().unwrap();
        let send = visual.debug_bounds("send-or-stop").unwrap();
        let pill = visual.debug_bounds("next-input-replace").unwrap();
        let model = visual.debug_bounds("composer-model").unwrap();
        let composer = visual.debug_bounds("composer-box").unwrap();
        assert!(
            send.origin.x >= composer.origin.x
                && send.bottom_right().x <= composer.bottom_right().x
                && pill.bottom_right().x <= send.origin.x,
            "Send {send:?} must stay inside the composer {composer:?}, clear of {pill:?}"
        );
        assert!(
            model.size.width > pill.size.width,
            "the model picker {model:?} keeps more room than the suggestion {pill:?}"
        );
        // Narrower still, the suggestion keeps a clickable icon instead of shrinking to a sliver.
        visual.simulate_resize(size(px(200.), px(720.)));
        visual.refresh().unwrap();
        let send = visual.debug_bounds("send-or-stop").unwrap();
        let pill = visual.debug_bounds("next-input-replace").unwrap();
        assert!(
            pill.size.width >= px(26.) && pill.bottom_right().x <= send.origin.x,
            "the suggestion {pill:?} stays an icon-sized button clear of Send {send:?}"
        );
        visual.simulate_resize(size(px(1000.), px(720.)));
        visual.refresh().unwrap();
        window
            .update(visual, |view, _, cx| view.apply_next_input(cx))
            .unwrap();
        window
            .update(visual, |view, _, cx| {
                assert_eq!(view.input.read(cx).content.as_ref(), "Continue please");
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("next-input-request").is_none());

        // The next turn asks by itself too; a lost reply shows a notice, keeps the button and is not retried.
        window
            .update(visual, |view, _, cx| {
                view.remote_state.next_input.sync(Some("t2".into()));
                view.input
                    .update(cx, |input, cx| input.set_text(String::new(), cx));
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        settle(visual, &|view| {
            view.remote_state.next_input.notice.is_some()
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        for _ in 0..3 {
            visual.refresh().unwrap();
        }
        visual.run_until_parked();
        assert_eq!(requests.lock().unwrap().len(), 2);
        assert!(visual.debug_bounds("next-input-request").is_some());
        window
            .update(visual, |view, _, _| {
                let state = &view.remote_state.next_input;
                assert!(state.inflight.is_none() && state.ready.is_none() && !state.filled);
            })
            .unwrap();
        // Clicking the retry asks the plugin to run the request again instead of replaying its cached failure.
        let retry = visual.debug_bounds("next-input-request").unwrap();
        visual.simulate_click(retry.center(), Default::default());
        settle(visual, &|view| {
            view.remote_state.next_input.notice.is_some()
        });
        let seen = requests.lock().unwrap().clone();
        assert_eq!(
            seen[1..],
            [
                json!({"sessionId": "paseo-session", "token": "t2"}),
                json!({"sessionId": "paseo-session", "token": "t2", "retry": true}),
            ]
        );

        // A send while the automatic request is in flight: the late reply must not fill the cleared composer.
        window
            .update(visual, |view, _, cx| {
                view.remote_state.next_input.sync(Some("t3".into()));
                view.remote_state.next_input.auto = Some("t3".into());
                view.remote_state.next_input.inflight = Some("t3".into());
                let generation = view.submission_generation;
                view.submission_generation += 1;
                view.finish_next_input(
                    "t3".into(),
                    generation,
                    Ok(json!({"status": "ready", "text": "stale"})),
                    cx,
                );
                let state = &view.remote_state.next_input;
                assert!(state.inflight.is_none() && state.ready.is_none() && !state.filled);
                assert!(view.input.read(cx).content.is_empty());
            })
            .unwrap();

        // Nothing to suggest is not a failure: no retry button and no notice for the rest of the turn.
        window
            .update(visual, |view, _, cx| {
                view.remote_state.next_input.sync(Some("t4".into()));
                view.remote_state.next_input.auto = Some("t4".into());
                view.remote_state.next_input.inflight = Some("t4".into());
                let generation = view.submission_generation;
                view.finish_next_input(
                    "t4".into(),
                    generation,
                    Ok(json!({"status": "empty", "text": ""})),
                    cx,
                );
                assert!(view.remote_state.next_input.notice.is_none());
                assert!(view.input.read(cx).content.is_empty());
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("next-input-request").is_none());

        // A new turn (no placeholder) drops the stale button and notice.
        window
            .update(visual, |view, _, cx| {
                view.remote_state.next_input.sync(None);
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("next-input-request").is_none());
        assert_eq!(requests.lock().unwrap().len(), 3);
    }

    #[gpui::test]
    fn rewind_replaces_an_untouched_suggestion_but_keeps_an_edited_one(cx: &mut TestAppContext) {
        let preferences = crate::settings::Preferences::default();
        crate::theme::configure(&preferences, false);
        cx.update(|cx| cx.set_global(preferences));
        let host = crate::runtime::remote::TestHost::with_capabilities(
            vec![
                "paseo.configure",
                "paseo.nextInput",
                "paseo.rewind",
                "sessions.sync",
            ],
            move |request| match request["method"].as_str().unwrap() {
                "sessions.sync" => Some(json!({"kind": "snapshot", "value": {
                    "projectId": "paseo:/repo", "revision": 1, "status": "idle", "runId": null, "updatedAt": 100,
                    "session": {"id": "paseo-session", "title": "Rewind", "harness": "claude",
                        "model": "claude:sonnet", "runtimeMode": "full-access", "modelSettings": {},
                        "paseoNextInput": {"token": "t1"}, "paseoRewindModes": ["conversation"],
                        "blocks": [{"id": "e:1", "role": "user", "text": "Prompt to rewind", "sentAt": 1000,
                            "startedAt": 1000, "paseoMessageId": "pm-1"}]}}})),
                "paseo.rewind" => Some(
                    json!({"ok": true, "commandId": request["params"]["commandId"],
                    "sessionId": "paseo-session", "messageId": "pm-1", "mode": "conversation", "revision": 2}),
                ),
                "commands.dispatch" if request["params"]["type"] == "view" => Some(
                    json!({"commandId": request["params"]["commandId"], "sessionId": "paseo-session", "revision": 1}),
                ),
                "models.list" => Some(json!({"models": {}, "errors": {}})),
                "git.branches" | "git.worktrees" | "git.index" | "git.diff" => None,
                other => panic!("unexpected method: {other}"),
            },
        );
        let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project("env", &json!({"id": "paseo:/repo", "cwd": "/repo"}))
            .unwrap();
        let summary = store
            .register_remote_summary(
                &project,
                &json!({"projectId": "paseo:/repo", "revision": 1, "status": "idle", "updatedAt": 100,
                    "session": {"id": "paseo-session", "title": "Rewind", "harness": "claude",
                        "model": "claude:sonnet", "runtimeMode": "full-access", "modelSettings": {}, "blocks": []}}),
            )
            .unwrap();
        let store = Arc::new(Mutex::new(store));
        let view = cx.update(|cx| {
            cx.new(|cx| {
                let mut view = Conversation::new(summary, store.clone(), cx);
                view.remote_state.client = Some(host.client.clone());
                view.load_remote(cx);
                view
            })
        });
        let settle = |cx: &mut TestAppContext| {
            for _ in 0..1000 {
                cx.run_until_parked();
                if cx.update(|cx| {
                    let v = view.read(cx);
                    v.loaded && !v.remote_state.refreshing && !v.remote_state.rewinding
                }) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            panic!("conversation did not settle");
        };
        settle(cx);
        // Each round: the turn's suggestion fills the empty composer, the user maybe edits it, another client
        // may finish a turn (a new token), then the user rewinds.
        for (edit, retoken, kept) in [
            (None, false, "Prompt to rewind"),
            (None, true, "Prompt to rewind"),
            (
                Some("Suggested reply, edited"),
                false,
                "Suggested reply, edited",
            ),
        ] {
            cx.update(|cx| {
                view.update(cx, |view, cx| {
                    assert_eq!(view.remote_state.next_input.token.as_deref(), Some("t1"));
                    view.input
                        .update(cx, |input, cx| input.set_text(String::new(), cx));
                    let generation = view.submission_generation;
                    view.finish_next_input(
                        "t1".into(),
                        generation,
                        Ok(json!({"status": "ready", "text": "Suggested reply"})),
                        cx,
                    );
                    assert_eq!(view.input.read(cx).content.as_ref(), "Suggested reply");
                    if let Some(edit) = edit {
                        view.input
                            .update(cx, |input, cx| input.set_text(edit.into(), cx));
                    }
                    if retoken {
                        view.remote_state.next_input.sync(Some("t2".into()));
                    }
                    view.open_paseo_rewind_confirm(
                        "pm-1".into(),
                        "Prompt to rewind".into(),
                        true,
                        None,
                        cx,
                    );
                    view.execute_paseo_rewind("conversation", cx);
                    assert!(view.remote_state.rewinding);
                });
            });
            settle(cx);
            cx.update(|cx| assert_eq!(view.read(cx).input.read(cx).content.as_ref(), kept));
        }
    }

    /// Paints a view on the app's chrome so a headless capture reads like the window.
    pub(in crate::conversation) struct Backdrop(pub(in crate::conversation) Vec<gpui::AnyView>);
    impl gpui::Render for Backdrop {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .items_center()
                .gap_4()
                .px_3()
                .bg(shell_fill())
                .text_color(content(1.))
                .children(self.0.clone())
        }
    }

    /// Look at the composer and the footer chips as they render, without the
    /// running app: `MONOCODE_POLISH_SHOTS=/tmp/shots cargo test … polish_shots -- --ignored`.
    #[test]
    #[cfg(target_os = "macos")]
    #[ignore = "Requires Metal; writes PNGs to MONOCODE_POLISH_SHOTS"]
    fn polish_shots() {
        let Some(directory) = std::env::var_os("MONOCODE_POLISH_SHOTS") else {
            return;
        };
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).unwrap();
        for theme in ["dark", "light"] {
            shoot(&directory, theme);
        }
    }

    /// The running-work dialog the resource chip opens, in a frame like the app's modal.
    #[cfg(target_os = "macos")]
    struct DialogShot(Entity<crate::resource_pressure::ResourceMonitor>);
    #[cfg(target_os = "macos")]
    impl gpui::Render for DialogShot {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let dialog = self.0.update(cx, |monitor, cx| {
                monitor.dialog(&Default::default(), window, cx)
            });
            div().size_full().p_4().bg(shell_fill()).child(
                div()
                    .w(px(420.))
                    .rounded(px(14.))
                    .border_1()
                    .border_color(content(0.1))
                    .bg(pane_fill())
                    .child(dialog),
            )
        }
    }

    #[cfg(target_os = "macos")]
    pub(in crate::conversation) fn headless(theme: &str) -> gpui::HeadlessAppContext {
        let mut preferences = crate::settings::Preferences {
            native_locale: Some("zh-CN".into()),
            theme: theme.into(),
            ..Default::default()
        };
        preferences
            .extra
            .insert(crate::paseo_host::PROJECT_SELECTION.into(), json!({}));
        crate::i18n::configure(&preferences);
        crate::theme::configure(&preferences, false);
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
            cx.set_global(preferences);
            cx.set_reduce_motion(true);
        });
        cx
    }

    #[cfg(target_os = "macos")]
    fn shoot(directory: &Path, theme: &str) {
        let mut cx = headless(theme);
        let draw = |cx: &mut gpui::HeadlessAppContext, window: gpui::AnyWindowHandle| {
            for _ in 0..40 {
                cx.run_until_parked();
                cx.update_window(window, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };

        // The composer from the report: six archived children and a failed suggestion.
        let host = crate::runtime::remote::TestHost::with_capabilities(
            vec!["paseo.configure", "paseo.nextInput", "sessions.sync"],
            |request| match request["method"].as_str().unwrap() {
                "sessions.sync" => Some(json!({"kind": "snapshot", "value": {
                    "projectId": "paseo:/repo", "revision": 1, "status": "idle", "runId": null, "updatedAt": 100,
                    "session": {"id": "paseo-session", "title": "Polish", "harness": "claude",
                        "model": "claude:sonnet", "runtimeMode": "full-access", "modelSettings": {},
                        "paseoNextInput": {"token": "t1"},
                        "blocks": [{"id": "e:1", "role": "user", "text": "细节再打磨一下", "sentAt": 1000, "startedAt": 1000}]}}})),
                "paseo.nextInput" => Some(json!({"status": "failed"})),
                "commands.dispatch" if request["params"]["type"] == "view" => Some(
                    json!({"commandId": request["params"]["commandId"], "sessionId": "paseo-session", "revision": 1}),
                ),
                "models.list" => Some(json!({"models": {}, "errors": {}})),
                _ => None,
            },
        );
        let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
        let project = store
            .remember_remote_project("env", &json!({"id": "paseo:/repo", "cwd": "/repo"}))
            .unwrap();
        let summary = store
            .register_remote_summary(
                &project,
                &json!({"projectId": "paseo:/repo", "revision": 1, "status": "idle", "updatedAt": 100,
                    "session": {"id": "paseo-session", "title": "Polish", "harness": "claude",
                        "model": "claude:sonnet", "runtimeMode": "full-access", "modelSettings": {}, "blocks": []}}),
            )
            .unwrap();
        let store = Arc::new(Mutex::new(store));
        let mut conversation = None;
        let window = cx
            .open_window(size(px(1000.), px(420.)), |_, cx| {
                let view = cx.new(|cx| {
                    let mut view = Conversation::new(summary, store.clone(), cx);
                    view.remote_state.client = Some(host.client.clone());
                    view.load_remote(cx);
                    view
                });
                conversation = Some(view.clone());
                cx.new(|_| Backdrop(vec![view.into()]))
            })
            .unwrap();
        let conversation = conversation.unwrap();
        draw(&mut cx, window.into());
        cx.update(|cx| {
            conversation.update(cx, |view, cx| {
                let children: Vec<Value> = (1..=6)
                    .map(|i| {
                        json!({"serverId": "mac", "agentId": format!("a{i}"),
                        "title": format!("调研子任务 {i}"), "status": "done", "archived": true})
                    })
                    .collect();
                view.remote_state.descendants.tree = Some(
                    crate::conversation::paseo_descendants::parse_tree(json!({
                        "children": children,
                        "counts": {"total": 6, "active": 0, "running": 0, "attention": 0,
                            "error": 0, "done": 0, "archived": 6}
                    }))
                    .unwrap(),
                );
                cx.notify();
            })
        });
        draw(&mut cx, window.into());
        assert!(cx.update(|cx| {
            conversation
                .read(cx)
                .remote_state
                .next_input
                .notice
                .is_some()
        }));
        cx.capture_screenshot(window.into())
            .unwrap()
            .save(directory.join(format!("composer-{theme}.png")))
            .unwrap();
        // A narrow pane: the suggestion's label gives way first and Send stays in the composer.
        cx.update_window(window.into(), |_, window, cx| {
            window.resize(size(px(300.), px(420.)));
            window.bounds_changed(cx);
        })
        .unwrap();
        draw(&mut cx, window.into());
        cx.capture_screenshot(window.into())
            .unwrap()
            .save(directory.join(format!("composer-narrow-{theme}.png")))
            .unwrap();

        // The footer's quota chip (87 % left, resets in 2d22h) beside the resource chip.
        let reset = monocode_core::time::now_ms() + ((2 * 24 + 22) * 60 + 30) * 60_000;
        let usage = crate::runtime::remote::TestHost::with_capabilities(
            vec!["paseo.usage"],
            move |_| {
                Some(
                    json!({"fetchedAt": 1, "sources": [{"id": "cx", "sourceId": "codex",
                    "sourceLabel": "Codex", "status": "available", "observedAt": 1,
                    "windows": [{"id": "weekly", "label": "Weekly", "shortLabel": "7d", "summary": true,
                        "usedPct": 13.0, "remainingPct": 87.0, "resetsAt": reset,
                        "durationSeconds": 604800}]}]}),
                )
            },
        );
        let machine = usage.client.list().unwrap().remove(0).id;
        let client = usage.client.clone();
        cx.update(crate::usage_footer::bind);
        let mut monitor = None;
        let footer = cx
            .open_window(size(px(520.), px(36.)), |_, cx| {
                let quota = cx.new(|cx| {
                    let mut footer = crate::usage_footer::UsageFooter::new(Kind::Codex, cx);
                    footer.set_remaining(true, cx);
                    footer.enable_paseo_for_test(client, machine, cx);
                    footer
                });
                let pressure = cx.new(|cx| {
                    let mut monitor = crate::resource_pressure::ResourceMonitor::new(cx);
                    monitor.saturate(cx);
                    monitor
                });
                monitor = Some(pressure.clone());
                cx.new(|_| Backdrop(vec![pressure.into(), quota.into()]))
            })
            .unwrap();
        draw(&mut cx, footer.into());
        cx.capture_screenshot(footer.into())
            .unwrap()
            .save(directory.join(format!("footer-{theme}.png")))
            .unwrap();
        let monitor = monitor.unwrap();
        let dialog = cx
            .open_window(size(px(452.), px(300.)), |_, cx| {
                cx.new(|_| DialogShot(monitor))
            })
            .unwrap();
        draw(&mut cx, dialog.into());
        cx.capture_screenshot(dialog.into())
            .unwrap()
            .save(directory.join(format!("dialog-{theme}.png")))
            .unwrap();
    }
}
