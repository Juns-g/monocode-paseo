use super::*;
use crate::i18n::t;
use crate::pickers::FanOutTarget;
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct State {
    pub(super) targets: Vec<FanOutTarget>,
    per_model_worktree: Option<bool>,
}

pub(super) struct Picker {
    pub(super) list: Entity<ModelList>,
    pub(super) conversation: gpui::WeakEntity<Conversation>,
}

impl gpui::Render for Picker {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let conversation = self.conversation.clone();
        div()
            .size_full()
            .min_h_0()
            .flex().flex_col()
            .child(div().flex_1().min_h_0().child(self.list.clone()))
            .child(
                div().flex().justify_end().border_t_1().border_color(content(0.07)).p_1()
                    .child(tool_pill("fan-out-models-done", "Done")
                        .debug_selector(|| "fan-out-models-done".into())
                        .child(t("Done"))
                        .on_click(move |_, window, cx| {
                            let _ = conversation.update(cx, |this, cx| this.close_menu(window, cx));
                        })),
            )
    }
}

impl Conversation {
    pub(super) fn can_select_fan_out(&self) -> bool {
        !self.summary.has_messages
            && !self.busy
            && self.settings.mono.is_none()
            && (!self.is_remote() || self.remote_state.unbound)
    }

    pub(super) fn has_fan_out(&self) -> bool {
        self.can_select_fan_out() && self.fan_out.targets.len() >= 2
    }

    fn fan_out_worktrees(&self) -> bool {
        self.fan_out.per_model_worktree.unwrap_or_else(|| {
            self.git.is_some()
                || self.remote_state.worktree_info.as_ref()
                    .is_some_and(|info| info["isGitRepo"] == true)
        })
    }

    pub(super) fn fan_out_trigger(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("fan-out-pill")
            .debug_selector(|| "fan-out-pill".into())
            .flex().items_center().min_w_0()
            .rounded_full().bg(content(0.07))
            .child(
                tool_pill("fan-out-models", "Model")
                    .min_w_0()
                    .rounded_full()
                    .bg(content(0.))
                    .aria_expanded(self.menu_is(ComposerMenu::Model))
                    .child(self.model_anchor.probe())
                    .child(icon("window-restore", 14.))
                    .child(pill_label(t("{count} models").replace("{count}", &self.fan_out.targets.len().to_string())))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_menu(ComposerMenu::Model, window, cx);
                    })),
            )
            .child(
                tool_pill("clear-fan-out", "Clear model comparison")
                    .rounded_full()
                    .bg(content(0.))
                    .aria_label(t("Clear model comparison"))
                    .child(icon("x", 12.))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.fan_out.targets.clear();
                        this.close_menu(window, cx);
                    })),
            )
            .into_any_element()
    }

    pub(super) fn fan_out_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.fan_out_worktrees();
        let label = t("Separate worktrees");
        tool_pill("fan-out-worktree-toggle", "Separate worktrees")
            .debug_selector(|| "fan-out-worktree-toggle".into())
            .role(Role::Switch)
            .aria_label(label.clone())
            .aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False })
            .min_w_0()
            .child(
                div().relative().w(px(22.)).h(px(12.)).flex_shrink_0().rounded_full()
                    .bg(if on { accent_color() } else { content(0.2) })
                    .child(div().absolute().top(px(2.)).left(px(if on { 12. } else { 2. }))
                        .size(px(8.)).rounded_full().bg(gpui::white())),
            )
            .child(pill_label(label))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.fan_out.per_model_worktree = Some(!on);
                cx.notify();
            }))
            .into_any_element()
    }

    pub(super) fn fan_out_prompt(
        &mut self,
        prompt: &str,
        cx: &mut Context<Self>,
    ) -> Result<Option<FanOutPrompt>, ()> {
        if !self.has_fan_out() {
            return Ok(None);
        }
        let first = &self.fan_out.targets[0];
        let picked = ModelPicked(first.kind, first.model.clone());
        if !self.apply_model_pick(&picked, cx) {
            return Err(());
        }
        Ok(Some(FanOutPrompt {
            source_session_id: self.summary.id,
            cwd: self.summary.cwd.clone(),
            prompt: prompt.to_owned(),
            attachments: self.attachments.clone(),
            targets: self.fan_out.targets[1..].to_vec(),
            per_model_worktree: self.fan_out_worktrees(),
        }))
    }

    pub(crate) fn submit_fan_out_prompt(
        &mut self,
        prompt: String,
        attachments: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.pending_fan_out_send = Some((prompt, attachments));
        if self.loaded {
            self.flush_fan_out_send(cx);
        } else {
            self.load(cx);
        }
    }

    pub(super) fn flush_fan_out_send(&mut self, cx: &mut Context<Self>) {
        let Some((prompt, attachments)) = self.pending_fan_out_send.take() else {
            return;
        };
        self.input.update(cx, |i, cx| i.set_text(prompt, cx));
        if attachments.is_empty() {
            self.send(cx);
        } else {
            self.add_attachments(attachments.clone(), cx);
            if self.attaching {
                self.fan_out_waiting_for_attachments = Some(attachments);
            } else if attachments.iter().all(|path| self.attachments.contains(path)) {
                self.send(cx);
            }
        }
    }

    pub(super) fn finish_fan_out_attachments(&mut self, cx: &mut Context<Self>) {
        if !self.attaching
            && let Some(files) = self.fan_out_waiting_for_attachments.take()
            && files.iter().all(|path| self.attachments.contains(path))
        {
            self.send(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext, size};
    use serde_json::{Value, json};
    use std::sync::Mutex;

    #[gpui::test]
    fn fan_out_auto_sends_after_load_and_attachment_validation(cx: &mut TestAppContext) {
        let file = std::env::temp_dir().join(format!("fan-out-{}.txt", monocode_core::mono::new_id()));
        std::fs::write(&file, "attachment").unwrap();
        let store = monocode_core::store::Store::open(Path::new(":memory:")).unwrap();
        let project = store.remember_remote_project("env", &json!({"id":"paseo:/repo","cwd":"/repo"})).unwrap();
        let summary = store.create("codex", &project.key).unwrap();
        let summary_id = summary.id;
        let commands = Arc::new(Mutex::new(Vec::<Value>::new()));
        let seen = commands.clone();
        let host = crate::runtime::remote::TestHost::with_capabilities(
            vec!["paseo.configure", "sessions.sync", "attachments.upload", "paseo.text-attachments"],
            move |request| {
                let params = &request["params"];
                match request["method"].as_str().unwrap() {
                    "commands.dispatch" => {
                        seen.lock().unwrap().push(params.clone());
                        Some(json!({"sessionId":"agent","commandId":params["commandId"],"revision":3}))
                    }
                    "attachments.upload" => Some(json!({"offset":params["size"]})),
                    "sessions.sync" => Some(json!({"kind":"snapshot","value":{
                        "projectId":"paseo:/repo", "revision":3, "status":"idle", "updatedAt":100,
                        "session":{"id":"agent", "harness":"codex", "model":"codex:gpt-6.1-sol",
                            "title":"Compare", "blocks":[{"id":"m","role":"user","text":"Compare this"}]}
                    }})),
                    "models.list" => Some(json!({"models":{},"errors":{}})),
                    _ => None,
                }
            }
        );
        let events = Arc::new(Mutex::new(Vec::<FanOutPrompt>::new()));
        let seen = events.clone();
        cx.update(|cx| cx.set_reduce_motion(true));
        let window = cx.open_window(size(px(900.), px(680.)), |_, cx| {
            let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
            view.remote_state.client = Some(host.client.clone());
            view.fan_out.targets = vec![
                FanOutTarget { kind: Kind::from_id("codex"), model: Some("gpt-6.1-sol".into()) },
                FanOutTarget { kind: Kind::from_id("claude"), model: Some("sonnet".into()) },
                FanOutTarget { kind: Kind::from_id("codex"), model: Some("gpt-6.1-luna".into()) },
            ];
            view.git = Some(Default::default());
            cx.subscribe(&cx.entity(), move |_, _, event: &FanOutPrompt, _| {
                seen.lock().unwrap().push(event.clone());
            }).detach();
            view
        });
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("fan-out-pill").is_some());
        assert!(visual.debug_bounds("fan-out-worktree-toggle").is_some());
        window.update(visual, |view, _, cx| {
            assert!(!view.loaded);
            assert!(view.fan_out_worktrees());
            // Explicit choice is retained when the async Git result arrives.
            view.fan_out.per_model_worktree = Some(true);
            view.submit_fan_out_prompt("Compare this".into(), vec![file.clone()], cx);
            assert!(view.pending_fan_out_send.is_some());
        }).unwrap();
        visual.run_until_parked();
        let commands = commands.lock().unwrap();
        let sent: Vec<_> = commands.iter().filter(|cmd| cmd["type"] == "send").collect();
        assert_eq!(sent.len(), 1, "{commands:?}");
        let create = commands.iter().find(|cmd| cmd["type"] == "create").unwrap();
        assert_eq!(create["model"], "codex:gpt-6.1-sol");
        assert_eq!(sent[0]["text"], "Compare this");
        assert_eq!(sent[0]["attachments"][0]["kind"], "text");
        assert_eq!(sent[0]["attachments"][0]["name"], file.file_name().unwrap().to_str().unwrap());
        let events = events.lock().unwrap();
        let [event] = events.as_slice() else { panic!("expected a single fan-out event: {events:?}") };
        assert_eq!(event.source_session_id, summary_id);
        assert_eq!(event.cwd, project.key);
        assert_eq!(event.targets.len(), 2);
        assert_eq!(event.targets[0].kind, Kind::from_id("claude"));
        assert_eq!(event.prompt, "Compare this");
        assert_eq!(event.attachments, [file.clone()]);
        assert!(event.per_model_worktree);
        window.update(visual, |view, _, _| {
            assert!(view.fan_out.targets.is_empty());
            assert!(view.pending_fan_out_send.is_none());
            assert!(view.fan_out_waiting_for_attachments.is_none());
        }).unwrap();
        std::fs::remove_file(file).unwrap();
    }
}
