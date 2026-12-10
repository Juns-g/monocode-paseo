use super::*;
use crate::{i18n::t, right_panel::stroke};
use gpui::{KeyBinding, actions, rgb};

actions!(conversation_find, [Next, Previous, Dismiss]);

pub(crate) fn bind_find_keys(cx: &mut gpui::App, modifier: &str) {
    let context = Some("ConversationFind > Composer");
    cx.bind_keys([
        KeyBinding::new("enter", Next, context),
        KeyBinding::new("shift-enter", Previous, context),
        KeyBinding::new(&format!("{modifier}-g"), Next, context),
        KeyBinding::new(&format!("{modifier}-shift-g"), Previous, context),
        KeyBinding::new("escape", Dismiss, context),
    ]);
}

pub(crate) struct OpenGlobalSearch(pub(crate) String);
impl EventEmitter<OpenGlobalSearch> for Conversation {}

pub(super) struct Find {
    input: Entity<input::Input>,
    _changed: Subscription,
    _transcript: Subscription,
    fingerprint: (usize, usize, usize),
    rows: Vec<usize>,
    index: usize,
    exact: bool,
}

impl Conversation {
    pub(crate) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let input = cx.new(|cx| {
                let label = t("Find in conversation");
                input::Input::field(label.clone(), label, content(0.45), cx)
            });
            let changed = cx.subscribe(&input, |this, _, _: &input::Changed, cx| {
                this.refresh_find(cx);
            });
            let transcript = cx.observe(&self.transcript, |this, _, cx| {
                this.sync_find_if_changed(cx);
            });
            let fingerprint = self.transcript.read(cx).find_fingerprint();
            self.find = Some(Find {
                input,
                _changed: changed,
                _transcript: transcript,
                fingerprint,
                rows: Vec::new(),
                index: 0,
                exact: false,
            });
        }
        let input = &self.find.as_ref().unwrap().input;
        input.update(cx, |input, cx| input.select_range(0..input.content.len(), cx));
        window.focus(&input.focus_handle(cx), cx);
        cx.notify();
    }

    fn sync_find_if_changed(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        let next_fp = self.transcript.read(cx).find_fingerprint();
        if find.fingerprint == next_fp {
            return;
        }
        let prev_len = find.fingerprint.1;
        let prev_row = find.rows.get(find.index).copied();
        let shift = next_fp.1.saturating_sub(prev_len);
        find.fingerprint = next_fp;
        let query = find.input.read(cx).content.clone();
        let rows = self
            .transcript
            .read(cx)
            .find_matching_rows(&query, find.exact);
        find.index = if rows.is_empty() {
            0
        } else if let Some(prev) = prev_row {
            // Preserve the current message across streaming appends or older-history prepends.
            rows.iter()
                .position(|&r| r == prev)
                .or_else(|| (shift > 0).then(|| rows.iter().position(|&r| r == prev + shift)).flatten())
                .unwrap_or_else(|| find.index.min(rows.len() - 1))
        } else {
            0
        };
        find.rows = rows;
        self.reveal_find(cx);
    }

    fn refresh_find(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        let query = &find.input.read(cx).content;
        find.fingerprint = self.transcript.read(cx).find_fingerprint();
        find.rows = self.transcript.read(cx).find_matching_rows(query, find.exact);
        find.index = 0;
        self.reveal_find(cx);
    }

    fn reveal_find(&self, cx: &mut Context<Self>) {
        let find = self.find.as_ref().unwrap();
        let query = find.input.read(cx).content.clone();
        self.transcript.update(cx, |transcript, cx| {
            if let Some(&row) = find.rows.get(find.index) {
                transcript.focus_search_match(row, &query, find.exact, cx);
            } else {
                transcript.clear_search_match(cx);
            }
        });
        cx.notify();
    }

    fn step_find(&mut self, previous: bool, cx: &mut Context<Self>) {
        self.sync_find_if_changed(cx);
        let find = self.find.as_mut().unwrap();
        let count = find.rows.len();
        if count > 0 {
            find.index = (find.index + if previous { count - 1 } else { 1 }) % count;
            self.reveal_find(cx);
        }
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.transcript.update(cx, TranscriptView::clear_search_match);
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn find_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let find = self.find.as_ref()?;
        let hits = find.rows.len();
        let count = (!find.input.read(cx).content.is_empty()).then(|| {
            format!("{}/{hits}", if hits == 0 { 0 } else { find.index + 1 })
        });
        let button = |id: &'static str, label: String, icon| {
            icon_button(id, "", icon)
                .debug_selector(move || id.into())
                .aria_label(label)
        };
        Some(div()
            .id("conversation-find-bar")
            .debug_selector(|| "conversation-find-bar".into())
            .key_context("ConversationFind")
            .block_mouse_except_scroll()
            .absolute().top(px(8.)).right(px(8.))
            .w(px(326.)).max_w(gpui::relative(0.95)).h(px(34.))
            .flex().items_center().gap_1().px_1()
            .border_1().border_color(stroke()).rounded_lg()
            .bg(background_base()).shadow_md()
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step_find(false, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step_find(true, cx)))
            .on_action(cx.listener(|this, _: &Dismiss, w, cx| this.close_find(w, cx)))
            .child(div().min_w_0().flex_1().pl_1().child(find.input.clone()))
            .children(count.map(|count| {
                div().font_family(crate::fonts::mono()).text_size(px(11.))
                    .text_color(if hits == 0 { rgb(0xf87171).into() } else { content(0.55) })
                    .child(count)
            }))
            .child(button("conversation-find-previous", t("Previous Match"), "chevron-up")
                .on_click(cx.listener(|this, _, _, cx| this.step_find(true, cx))))
            .child(button("conversation-find-next", t("Next Match"), "chevron-down")
                .on_click(cx.listener(|this, _, _, cx| this.step_find(false, cx))))
            .child(div()
                .id("conversation-find-case").debug_selector(|| "conversation-find-case".into())
                .role(Role::Button).aria_label(t("Match Case"))
                .aria_toggled(if find.exact { gpui::Toggled::True } else { gpui::Toggled::False })
                .size(px(24.)).flex_shrink_0().flex().items_center().justify_center()
                .rounded_md().text_size(px(11.)).text_color(content(0.65))
                .when(find.exact, |d| d.bg(accent_color().opacity(0.25)))
                .hover(|s| s.bg(content(0.1))).cursor_pointer().child(t("Aa"))
                .on_click(cx.listener(|this, _, _, cx| {
                    let find = this.find.as_mut().unwrap();
                    find.exact = !find.exact;
                    this.refresh_find(cx);
                })))
            .child(button("conversation-find-global", t("Global search"), "search")
                .on_click(cx.listener(|this, _, w, cx| {
                    let query = this.find.as_ref().unwrap().input.read(cx).content.to_string();
                    this.close_find(w, cx);
                    cx.emit(OpenGlobalSearch(query));
                })))
            .child(button("conversation-find-close", t("Close"), "x")
                .on_click(cx.listener(|this, _, w, cx| this.close_find(w, cx)))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use monocode_core::{store::Store, transcript::Row};
    use std::sync::{Arc, Mutex};

    const MODIFIER: &str = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
    const CWD: &str = env!("CARGO_MANIFEST_DIR");

    fn store() -> (Database, Session) {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let session = store.create("codex", CWD).unwrap();
        (Arc::new(Mutex::new(store)), session)
    }

    #[test]
    fn exact_highlights_preserve_case_and_utf8() {
        let ranges = crate::markdown::mark_styles("Café café", vec![], ("café", true), true);
        assert_eq!(ranges.last().unwrap().0, 6..11);
        assert!(ranges[0].1.background_color.is_none());
        assert!(ranges.last().unwrap().1.background_color.is_some());
    }

    #[gpui::test]
    fn find_searches_rendered_markdown_and_navigates_matches(cx: &mut TestAppContext) {
        cx.update(|cx| {
            input::bind(cx);
            crate::shell::bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        let (store, mut session) = store();
        session.has_messages = true;
        let window = cx.add_window(|_, cx| Conversation::new(session, store, cx));
        window.update(cx, |chat, w, cx| {
            let row = |role: &str, text: &str| Row {
                role: role.into(),
                text: text.into(),
                first: true,
                sent_at: None,
            };
            let mut tool = monocode_core::tool::ToolCall::new("test", "Bash");
            tool.state = monocode_core::tool::ToolState::Completed;
            tool.input = r#"{"command":"printf 'Needle command'"}"#.into();
            tool.output = "Needle output".into();
            chat.transcript.update(cx, |view, cx| {
                view.patch(0, vec![
                    row("user", "Needle Needle"),
                    row("tool", &serde_json::to_string(&tool).unwrap()),
                    row("assistant", "Lowercase **nee**dle"),
                ], cx);
                assert_eq!(view.find_matching_rows("needle", false), [0, 1, 2]);
                assert_eq!(view.find_matching_rows("Needle", true), [0, 1]);
                assert_eq!(view.find_matching_rows("Needle command", true), [1]);
                assert_eq!(view.find_matching_rows("Needle output", true), [1]);
            });
            chat.open_find(w, cx);
        }).unwrap();
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("conversation-find-bar").is_some());
        visual.simulate_input("Needle");
        let assert_match = |visual: &mut VisualTestContext, index, count, row| {
            visual.run_until_parked();
            window.update(visual, |chat, w, cx| {
                let find = chat.find.as_ref().unwrap();
                assert!(find.input.focus_handle(cx).is_focused(w));
                assert!(chat.archive_shortcut_blocked(cx));
                assert_eq!((find.index, find.rows.len()), (index, count));
                assert_eq!(chat.transcript.read(cx).search_match_for_test(), Some((row, "Needle")));
            }).unwrap();
        };
        assert_match(visual, 0, 3, 0);
        visual.simulate_keystrokes("shift-enter");
        assert_match(visual, 2, 3, 2);
        visual.simulate_keystrokes("enter");
        assert_match(visual, 0, 3, 0);
        visual.simulate_keystrokes(&format!("{MODIFIER}-g"));
        assert_match(visual, 1, 3, 1);
        assert!(
            visual.debug_bounds("tool-detail-1").is_some(),
            "jumping to a tool match expands its detail card"
        );
        visual.simulate_keystrokes(&format!("{MODIFIER}-shift-g"));
        assert_match(visual, 0, 3, 0);
        // Live streaming appends refresh find match count without retyping.
        window
            .update(visual, |chat, _, cx| {
                chat.transcript.update(cx, |view, cx| {
                    view.patch(
                        3,
                        vec![Row {
                            role: "assistant".into(),
                            text: "Streamed Needle hit".into(),
                            first: true,
                            sent_at: None,
                        }],
                        cx,
                    );
                });
            })
            .unwrap();
        assert_match(visual, 0, 4, 0);
        let case = visual.debug_bounds("conversation-find-case").unwrap();
        visual.simulate_click(case.center(), gpui::Modifiers::default());
        assert_match(visual, 0, 3, 0);
        window.update(visual, |chat, w, cx| {
            chat.open_find(w, cx);
            assert_eq!(chat.find.as_ref().unwrap().input.read(cx).selection_range(), 0..6);
        }).unwrap();
        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
        assert!(visual.debug_bounds("conversation-find-bar").is_none());
        window.update(visual, |chat, w, cx| {
            assert!(chat.input.focus_handle(cx).is_focused(w));
            assert_eq!(chat.transcript.read(cx).search_match_for_test(), None);
        }).unwrap();
    }

    #[gpui::test]
    fn workspace_shortcut_yields_to_the_focused_file_editor(cx: &mut TestAppContext) {
        cx.update(|cx| {
            input::bind(cx);
            crate::file_editor::bind(cx);
            crate::shell::bind_keys(cx);
            cx.set_reduce_motion(true);
        });
        let (store, session) = store();
        let id = session.id;
        let window = cx.add_window(|_, cx| {
            crate::shell::Shell::new(store, vec![session], CWD.into(), None, cx)
        });
        window.update(cx, |shell, w, cx| shell.open(id, w, cx)).unwrap();
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        let shortcut = format!("{MODIFIER}-f");
        let focus = |visual: &mut VisualTestContext| visual.update(|w, cx| w.focused(cx).unwrap());
        let composer = focus(visual);
        visual.simulate_keystrokes(&shortcut);
        visual.run_until_parked();
        assert!(visual.debug_bounds("conversation-find-bar").is_some());
        assert!(focus(visual) != composer);
        visual.simulate_keystrokes("escape");
        visual.dispatch_action(crate::file_editor::OpenPath::new(format!("{CWD}/Cargo.toml")));
        visual.run_until_parked();
        let editor = focus(visual);
        assert!(editor != composer);
        visual.simulate_keystrokes(&shortcut);
        visual.run_until_parked();
        assert!(visual.debug_bounds("conversation-find-bar").is_none());
        assert!(focus(visual) != editor, "file find takes focus");
    }
}
