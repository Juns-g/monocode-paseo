//! Permission requests use the queued-message shelf and its upward reveal.
use super::*;
use std::cell::RefCell;

#[derive(Default)]
pub(super) struct State {
    current: RefCell<Option<String>>,
    motion: composer_shelf::Motion,
    scroll: gpui::ScrollHandle,
}

impl State {
    fn sync(&self, id: Option<&str>, animate: bool) {
        let mut current = self.current.borrow_mut();
        if current.as_deref() != id {
            *current = id.map(str::to_owned);
            self.scroll.set_offset(gpui::point(px(0.), px(0.)));
            if let Some(id) = id {
                self.motion.insert(id, true, animate);
            }
        }
        self.motion.retain(id.into_iter(), animate);
    }
}

const HEADER_TITLE_MAX_CHARS: usize = 120;
const HEADER_SUMMARY_MAX_CHARS: usize = 160;

fn first_non_empty_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_else(|| text.trim())
}

fn single_line_preview(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut chars = 0usize;
    let mut pending_space = false;
    for ch in text.trim().chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            if chars + 1 >= max_chars {
                out.push('…');
                return out;
            }
            out.push(' ');
            chars += 1;
            pending_space = false;
        }
        if chars >= max_chars {
            out.push('…');
            return out;
        }
        out.push(ch);
        chars += 1;
    }
    out
}

/// Keep the approval header row single-line and bounded so action buttons
/// never get pushed out of view by multiline commands; move full text into
/// the scrollable detail body.
pub(super) fn split_approval_text(approval: &Approval) -> (String, Option<String>) {
    let raw_title = approval.title.trim();
    let raw_detail = approval.detail.trim();
    let title_oversized = raw_title.contains(['\n', '\r'])
        || raw_title.chars().count() > HEADER_TITLE_MAX_CHARS;
    if !title_oversized {
        return (
            approval.title.clone(),
            (!approval.detail.is_empty()).then(|| approval.detail.clone()),
        );
    }
    if !raw_detail.is_empty()
        && !raw_detail.contains(['\n', '\r'])
        && raw_detail.chars().count() <= HEADER_SUMMARY_MAX_CHARS
    {
        return (raw_detail.to_owned(), Some(raw_title.to_owned()));
    }
    let header = single_line_preview(first_non_empty_line(raw_title), HEADER_SUMMARY_MAX_CHARS);
    let body = if raw_detail.is_empty() {
        raw_title.to_owned()
    } else {
        format!("{raw_detail}\n\n{raw_title}")
    };
    (header, Some(body))
}

pub(super) fn notification_label(approval: &Approval) -> String {
    split_approval_text(approval).0
}

impl Conversation {
    pub(super) fn approval_shelf(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let width = self.composer_anchor.get().map(|bounds| bounds.size.width);
        self.approval_ui.sync(
            self.approvals.front().map(|approval| approval.id.as_str()),
            !cx.reduce_motion() && width.is_some(),
        );
        let Some(approval) = self.approvals.front() else {
            return div().into_any_element();
        };
        let (header_title, detail_body) = split_approval_text(approval);
        let viewport_height = window.viewport_size().height;
        let detail_max_h = if viewport_height > px(0.) {
            (viewport_height * 0.35).clamp(px(96.), px(240.))
        } else {
            px(180.)
        };
        let mut ink = shell_fill();
        ink.a = 1.;
        let deny_id = approval.id.clone();
        let session_id = approval.id.clone();
        let allow_id = approval.id.clone();
        let actions = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                approval_button("approval-deny", "Deny")
                    .text_color(content(0.5))
                    .hover(|s| s.bg(content(0.08)).text_color(content(0.9)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.decide_notification_request(&deny_id, Decision::Deny, cx);
                    })),
            )
            .when(approval.can_remember, |d| {
                d.child(
                    approval_button("approval-session", "Allow for this session")
                        .bg(content(0.06))
                        .hover(|s| s.bg(content(0.1)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.decide_notification_request(&session_id, Decision::Session, cx);
                        })),
                )
            })
            .child(
                approval_button("approval-allow", "Allow once")
                    .bg(content(1.))
                    .text_color(ink)
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .hover(move |s| s.bg(content(0.85)).text_color(ink))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.decide_notification_request(&allow_id, Decision::Allow, cx);
                    })),
            );
        // The question and its answers share one row; any detail follows below.
        let card = composer_shelf::card("approval-request", self.classic_layout)
            .role(Role::Group)
            .aria_label(header_title.clone())
            .child(
                div()
                    .debug_selector(|| "approval-header".into())
                    .min_h(px(32.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        icon("square-lock", 14.)
                            .flex_shrink_0()
                            .text_color(gpui::rgb(0xfbbf24)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .py_1()
                            .max_h(px(40.))
                            .line_clamp(2)
                            .text_ellipsis()
                            .text_color(content(0.75))
                            .child(header_title),
                    )
                    .child(actions),
            )
            .when_some(detail_body, |card, detail| {
                card.child(
                    div()
                        .id("approval-detail")
                        .debug_selector(|| "approval-detail".into())
                        .role(Role::Label)
                        .aria_label(detail.clone())
                        .w_full()
                        .min_w_0()
                        .border_t_1()
                        .border_color(content(0.05))
                        .py_1()
                        .max_h(detail_max_h)
                        .overflow_hidden()
                        .overflow_y_scroll()
                        .track_scroll(&self.approval_ui.scroll)
                        .font_family(crate::fonts::mono())
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .text_color(content(0.75))
                        .child(detail),
                )
            });
        let card_width = (width.unwrap_or_default() - px(16.)).max(px(0.));
        composer_shelf::shelf("approval-shelf")
            .debug_selector(|| "approval-shelf".into())
            .child(self.approval_ui.motion.card(card, card_width, window))
            .into_any_element()
    }
}

fn approval_button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(label)
        .cursor_pointer()
        .flex_shrink_0()
        .h(px(26.))
        .px(px(10.))
        .rounded_md()
        .flex()
        .items_center()
        .text_size(px(12.))
        .child(label)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext, WindowHandle};
    use monocode_core::store::Store;
    use std::{sync::Mutex, time::Duration};

    fn conversation(cx: &mut TestAppContext) -> WindowHandle<Conversation> {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let summary = store.create("codex", "/tmp").unwrap();
        cx.update(|cx| {
            input::bind(cx);
            cx.set_global(crate::settings::Preferences {
                composer_mascot: false,
                follow_up: "queue".into(),
                ..Default::default()
            });
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| {
                    let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
                    view.loaded = true;
                    view.summary.has_messages = true;
                    view.busy = true;
                    view.follow_ups.state.paused = true;
                    view
                })
            })
            .unwrap()
        })
    }

    fn request(id: &str, can_remember: bool) -> Approval {
        Approval {
            id: id.into(),
            title: "Run a command?".into(),
            detail: "git status --short".into(),
            can_remember,
        }
    }

    #[gpui::test]
    fn approval_shelf_slides_up_without_moving_the_composer_or_replaying_on_redraw(
        cx: &mut TestAppContext,
    ) {
        let window = conversation(cx);
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        let input = visual.debug_bounds("composer-box").unwrap();
        for queued in [false, true] {
            window
                .update(visual, |view, _, cx| {
                    view.approvals.clear();
                    if queued {
                        view.enqueue_follow_up("A queued follow-up".into(), None, cx);
                        view.follow_ups.motion.elapsed(Duration::from_secs(1));
                    }
                    cx.notify();
                })
                .unwrap();
            visual.refresh().unwrap();
            window
                .update(visual, |view, _, cx| {
                    view.approvals
                        .push_back(request(if queued { "second" } else { "first" }, true));
                    cx.notify();
                })
                .unwrap();
            visual.refresh().unwrap();
            let start = visual.debug_bounds("approval-shelf").unwrap();
            assert!((start.top() - input.top()).abs() < px(1.));
            assert_eq!(visual.debug_bounds("composer-box").unwrap(), input);

            window
                .update(visual, |view, _, cx| {
                    view.approval_ui.motion.elapsed(Duration::from_millis(40));
                    cx.notify();
                })
                .unwrap();
            visual.refresh().unwrap();
            let middle = visual.debug_bounds("approval-shelf").unwrap();
            assert!(middle.top() < start.top() - px(5.));
            assert_eq!(visual.debug_bounds("composer-box").unwrap(), input);

            window
                .update(visual, |view, _, cx| {
                    view.approval_ui.motion.elapsed(Duration::from_secs(1));
                    cx.notify();
                })
                .unwrap();
            visual.refresh().unwrap();
            let settled = visual.debug_bounds("approval-shelf").unwrap();
            assert!(settled.top() < middle.top() - px(5.));
            assert_eq!(settled.bottom(), input.top());
            assert_eq!(visual.debug_bounds("composer-box").unwrap(), input);
            window.update(visual, |_, _, cx| cx.notify()).unwrap();
            visual.refresh().unwrap();
            assert_eq!(visual.debug_bounds("approval-shelf").unwrap(), settled);
        }
        visual.update(|_, cx| cx.set_reduce_motion(true));
        window
            .update(visual, |view, _, cx| {
                view.approvals.clear();
                view.approvals.push_back(request("reduced-motion", true));
                cx.notify();
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("approval-shelf").unwrap().size.height > px(60.));
        assert_eq!(visual.debug_bounds("composer-box").unwrap(), input);
    }

    #[gpui::test]
    fn approval_shelf_buttons_resolve_each_request_with_the_selected_decision(
        cx: &mut TestAppContext,
    ) {
        let window = conversation(cx);
        cx.update(|cx| cx.set_reduce_motion(true));
        let (send, receive) = std::sync::mpsc::channel();
        window
            .update(cx, |view, _, cx| {
                view.controls = Some(send);
                view.approvals.extend([
                    request("once", true),
                    request("session", true),
                    request("denied", false),
                ]);
                cx.notify();
            })
            .unwrap();
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        let header = visual.debug_bounds("approval-header").unwrap();
        for button in ["approval-deny", "approval-session", "approval-allow"] {
            let bounds = visual.debug_bounds(button).unwrap();
            assert!(
                bounds.top() >= header.top() && bounds.bottom() <= header.bottom(),
                "{button} shares the title row"
            );
        }
        for (button, id) in [
            ("approval-allow", "once"),
            ("approval-session", "session"),
            ("approval-deny", "denied"),
        ] {
            if id == "denied" {
                assert!(visual.debug_bounds("approval-session").is_none());
            }
            let bounds = visual.debug_bounds(button).unwrap();
            visual.simulate_click(bounds.center(), Default::default());
            visual.refresh().unwrap();
            let control = receive.try_recv().unwrap();
            assert_eq!(control.id, id);
            assert!(matches!(
                (id, control.decision),
                ("once", Decision::Allow)
                    | ("session", Decision::Session)
                    | ("denied", Decision::Deny)
            ));
            assert!(receive.try_recv().is_err());
        }
        assert!(visual.debug_bounds("approval-shelf").is_none());
        window
            .read_with(visual, |view, _| assert!(view.approvals.is_empty()))
            .unwrap();
    }

    #[gpui::test]
    fn long_multiline_approval_keeps_actions_visible_and_detail_scrollable(
        cx: &mut TestAppContext,
    ) {
        let window = conversation(cx);
        cx.update(|cx| cx.set_reduce_motion(true));
        let (send, receive) = std::sync::mpsc::channel();
        let huge_command = (0..280)
            .map(|i| format!("line_{i:03} = 'python3 script body content {i}'"))
            .collect::<Vec<_>>()
            .join("\n");
        let title = format!("Run command: /bin/bash -c \"python3 <<'PY'\n{huge_command}\nPY\"");
        window
            .update(cx, |view, _, cx| {
                view.controls = Some(send);
                view.approvals.push_back(Approval {
                    id: "huge-1".into(),
                    title: title.clone(),
                    detail: "是否允许执行这段脚本？".into(),
                    can_remember: false,
                });
                cx.notify();
            })
            .unwrap();
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();

        let viewport = visual.update(|window, _| window.viewport_size());
        let composer = visual.debug_bounds("composer-box").unwrap();
        let shelf = visual.debug_bounds("approval-shelf").unwrap();
        let header = visual.debug_bounds("approval-header").unwrap();
        let detail = visual.debug_bounds("approval-detail").unwrap();
        let allow = visual.debug_bounds("approval-allow").unwrap();
        let deny = visual.debug_bounds("approval-deny").unwrap();

        assert!(composer.bottom() <= viewport.height + px(1.), "composer stays inside viewport");
        assert!(shelf.top() >= px(0.) && shelf.bottom() <= composer.top() + px(1.));
        assert!(header.size.height <= px(56.), "header stays compact: {:?}", header.size);
        assert!(detail.size.height <= px(242.), "detail stays height-capped: {:?}", detail.size);
        assert!(allow.top() >= px(0.) && allow.bottom() <= viewport.height);
        assert!(deny.top() >= px(0.) && deny.bottom() <= viewport.height);

        // Verify the detail body actually overflows and scrolls on wheel input.
        window
            .read_with(visual, |view, _| {
                assert!(
                    view.approval_ui.scroll.max_offset().y > px(100.),
                    "expected scrollable overflow, got {:?}",
                    view.approval_ui.scroll.max_offset()
                );
            })
            .unwrap();
        visual.simulate_event(gpui::ScrollWheelEvent {
            position: detail.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-120.))),
            ..Default::default()
        });
        visual.refresh().unwrap();
        window
            .read_with(visual, |view, _| {
                assert!(
                    view.approval_ui.scroll.offset().y < px(0.),
                    "detail should scroll down on wheel input, got {:?}",
                    view.approval_ui.scroll.offset()
                );
            })
            .unwrap();

        // Clicking Allow still resolves the approval cleanly.
        visual.simulate_click(allow.center(), Default::default());
        visual.refresh().unwrap();
        let control = receive.try_recv().unwrap();
        assert_eq!(control.id, "huge-1");
        assert!(matches!(control.decision, Decision::Allow));
    }
}
