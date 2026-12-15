// The session switcher: ⌥Tab (or the title bar's "N open" pill) lists every
// open session by recency with its provider, status, host and project. Type to
// filter, ↑/↓/Tab to move, Enter or a click to switch, ⌘/Ctrl-W or the row's ×
// to close, Esc to cancel. Built from plain GPUI elements, with no window
// capture, so it behaves the same on every platform.
use super::*;
use crate::paseo_host::StatusBucket;

actions!(
    tab_switcher,
    [
        StepSwitcher,
        StepSwitcherBack,
        CommitSwitcher,
        DismissSwitcher,
        CloseSwitcherEntry
    ]
);

const PANEL_WIDTH: f32 = 520.;
const ROW_HEIGHT: f32 = 44.;
const LIST_MAX_HEIGHT: f32 = 352.;

pub(super) fn bind(cx: &mut App) {
    let modifier = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    cx.bind_keys([
        KeyBinding::new("alt-tab", StepSwitcher, Some("Workspace")),
        KeyBinding::new("alt-shift-tab", StepSwitcherBack, Some("Workspace")),
        KeyBinding::new("alt-tab", StepSwitcher, Some("TabSwitcher")),
        KeyBinding::new("alt-shift-tab", StepSwitcherBack, Some("TabSwitcher")),
        KeyBinding::new("ctrl-tab", StepSwitcher, Some("TabSwitcher")),
        KeyBinding::new("ctrl-shift-tab", StepSwitcherBack, Some("TabSwitcher")),
        KeyBinding::new("tab", StepSwitcher, Some("TabSwitcher")),
        KeyBinding::new("shift-tab", StepSwitcherBack, Some("TabSwitcher")),
        KeyBinding::new("down", StepSwitcher, Some("TabSwitcher")),
        KeyBinding::new("up", StepSwitcherBack, Some("TabSwitcher")),
        KeyBinding::new("enter", CommitSwitcher, Some("TabSwitcher")),
        KeyBinding::new("escape", DismissSwitcher, Some("TabSwitcher")),
        KeyBinding::new(
            &format!("{modifier}-w"),
            CloseSwitcherEntry,
            Some("TabSwitcher"),
        ),
    ]);
}

/// One row of the switcher.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Entry {
    pub(super) id: i64,
    pub(super) title: String,
    pub(super) provider: String,
    /// `Devbox AI`, `Mac 酒旅`: host and project, as the title bar shows them.
    pub(super) tag: String,
    pub(super) bucket: StatusBucket,
}

/// The switcher's own state; `open` is `Some` while the overlay is up.
#[derive(Default)]
pub(super) struct TabSwitcher {
    open: Option<Open>,
}

struct Open {
    query: String,
    index: usize,
    focus: FocusHandle,
    restore: Option<FocusHandle>,
    scroll: ScrollHandle,
}

/// Open sessions by recency (most recent first), then the rest in tab order.
pub(super) fn by_recency(open: &[i64], recent: &[i64]) -> Vec<i64> {
    let mut ids: Vec<i64> = Vec::with_capacity(open.len());
    for id in recent {
        if open.contains(id) && !ids.contains(id) {
            ids.push(*id);
        }
    }
    for id in open {
        if !ids.contains(id) {
            ids.push(*id);
        }
    }
    ids
}

/// Wraps `index` by `delta` inside a list of `len` rows.
pub(super) fn step(index: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    (index as isize + delta).rem_euclid(len as isize) as usize
}

/// `Host Project`, or just the project while only one host exists.
pub(super) fn host_project_tag(host: Option<&str>, project: &str) -> String {
    match host.filter(|host| !host.is_empty()) {
        Some(host) if project.is_empty() => host.to_owned(),
        Some(host) => format!("{host} {project}"),
        None => project.to_owned(),
    }
}

/// Entries matching every whitespace-separated word of `query`, in order,
/// against the title, host/project tag, provider and status.
pub(super) fn filter_entries(entries: &[Entry], query: &str) -> Vec<Entry> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    entries
        .iter()
        .filter(|entry| {
            let haystack = format!(
                "{} {} {} {}",
                entry.title,
                entry.tag,
                entry.provider,
                entry.bucket.label()
            )
            .to_lowercase();
            words.iter().all(|word| haystack.contains(word))
        })
        .cloned()
        .collect()
}

impl Shell {
    /// Sessions open in any tab that still exist, most recent first.
    pub(super) fn switcher_open_sessions(&self) -> Vec<i64> {
        let open: Vec<i64> = self
            .workspace
            .open_sessions()
            .into_iter()
            .filter(|id| {
                *id > 0 && self.session_summaries.contains_key(id) && !self.deleting.contains(id)
            })
            .collect();
        let mut recent: Vec<i64> = self.workspace.active.into_iter().collect();
        recent.extend(self.history.back.iter().rev().copied());
        by_recency(&open, &recent)
    }

    /// The host/project tag for a session's cwd.
    pub(super) fn switcher_host_project(
        &self,
        cwd: &str,
        hosts: &[crate::paseo_host::RemoteHostInfo],
    ) -> String {
        let project = crate::paseo_host::project_repo_name(cwd)
            .unwrap_or_else(|| self.project_label(cwd));
        let host = (hosts.len() > 1)
            .then(|| {
                let environment = monocode_core::remote::parse_remote_path(cwd)
                    .map(|path| path.environment_id);
                hosts
                    .iter()
                    .find(|host| match &environment {
                        Some(id) => host.server_id.as_deref() == Some(id.as_str()),
                        None => !host.is_remote,
                    })
                    .map(footer_status::host_short_name)
            })
            .flatten();
        host_project_tag(host.as_deref(), &project)
    }

    fn switcher_entries(&self, cx: &App) -> Vec<Entry> {
        let hosts = self.paseo_hosts();
        self.switcher_open_sessions()
            .into_iter()
            .map(|id| {
                let metadata = self.session_metadata(id, cx);
                Entry {
                    id,
                    title: metadata.display_title(),
                    provider: metadata.summary.provider.clone(),
                    tag: self.switcher_host_project(&metadata.summary.cwd, &hosts),
                    bucket: self.global_agent_bucket(id, &metadata),
                }
            })
            .collect()
    }

    fn switcher_view(&self, cx: &App) -> Vec<Entry> {
        match &self.tab_switcher.open {
            Some(open) => filter_entries(&self.switcher_entries(cx), &open.query),
            None => Vec::new(),
        }
    }

    pub(super) fn tab_switcher_open(&self) -> bool {
        self.tab_switcher.open.is_some()
    }

    /// Opens the switcher, or steps it when it is already up. `step` is the
    /// first move: ⌥Tab lands on the previous session, the title bar pill on
    /// the current one.
    pub(super) fn open_tab_switcher(
        &mut self,
        step_by: Option<isize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.is_some() {
            return;
        }
        if self.tab_switcher.open.is_some() {
            self.step_tab_switcher(step_by.unwrap_or(1), cx);
            return;
        }
        let entries = self.switcher_entries(cx);
        if entries.is_empty() {
            return;
        }
        let index = step(0, entries.len(), step_by.unwrap_or(0));
        let restore = window.focused(cx);
        self.close_menu(cx);
        self.close_preview(cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let scroll = ScrollHandle::new();
        scroll.scroll_to_item(index);
        self.tab_switcher.open = Some(Open {
            query: String::new(),
            index,
            focus,
            restore,
            scroll,
        });
        cx.notify();
    }

    fn step_tab_switcher(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.switcher_view(cx).len();
        if let Some(open) = self.tab_switcher.open.as_mut() {
            open.index = step(open.index, len, delta);
            open.scroll.scroll_to_item(open.index);
            cx.notify();
        }
    }

    pub(super) fn close_tab_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.tab_switcher.open.take() {
            match open.restore {
                Some(restore) => window.focus(&restore, cx),
                None => self.focus_active(window, cx),
            }
        }
        cx.notify();
    }

    fn commit_tab_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.tab_switcher.open.as_ref().and_then(|open| {
            self.switcher_view(cx)
                .get(open.index)
                .map(|entry| entry.id)
        });
        self.tab_switcher.open = None;
        match target {
            Some(id) => self.activate_session(id, window, cx),
            None => self.focus_active(window, cx),
        }
        cx.notify();
    }

    fn close_switcher_entry(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.close_pane(id, window, cx);
        let len = self.switcher_view(cx).len();
        if len == 0 {
            self.close_tab_switcher(window, cx);
            return;
        }
        if let Some(open) = self.tab_switcher.open.as_mut() {
            open.index = open.index.min(len - 1);
            window.focus(&open.focus, cx);
        }
        cx.notify();
    }

    fn edit_switcher_query(&mut self, key: &str, text: Option<&str>, cx: &mut Context<Self>) {
        let Some(open) = self.tab_switcher.open.as_mut() else {
            return;
        };
        match (key, text) {
            ("backspace", _) => {
                open.query.pop();
            }
            (_, Some(text)) if !text.chars().any(char::is_control) => open.query.push_str(text),
            _ => return,
        }
        open.index = 0;
        open.scroll.scroll_to_item(0);
        cx.notify();
    }

    fn switcher_row(
        &self,
        ix: usize,
        entry: &Entry,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = entry.id;
        let (dot, _) = footer_status::bucket_colors(entry.bucket);
        let status = (entry.bucket != StatusBucket::Done).then(|| crate::i18n::t(entry.bucket.label()));
        div()
            .id(("tab-switcher-row", ix))
            .debug_selector(move || format!("tab-switcher-row-{ix}"))
            .role(Role::ListItem)
            .aria_selected(selected)
            .group("tab-switcher-row")
            .h(px(ROW_HEIGHT))
            .flex_shrink_0()
            .px_2()
            .rounded_md()
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .when(selected, |d| d.bg(content(0.1)))
            .hover(|s| s.bg(content(0.07)))
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .child(provider_icon(&entry.provider, 18.))
                    .child(
                        div()
                            .absolute()
                            .right(px(-2.))
                            .bottom(px(-2.))
                            .size(px(7.))
                            .rounded_full()
                            .border_1()
                            .border_color(content(0.2))
                            .bg(dot),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .child(entry.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.55))
                            .truncate()
                            .child(entry.tag.clone()),
                    ),
            )
            .children(status.map(|label| {
                div()
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .text_color(dot)
                    .child(label)
            }))
            .child(
                div()
                    .id(("tab-switcher-close", ix))
                    .debug_selector(move || format!("tab-switcher-close-{ix}"))
                    .role(Role::Button)
                    .aria_label(crate::i18n::t("Close tab"))
                    .flex_shrink_0()
                    .size(px(20.))
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(content(0.5))
                    .hover(|s| s.bg(content(0.12)).text_color(content(1.)))
                    .child(icon("x", 12.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_switcher_entry(id, window, cx);
                    })),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(open) = this.tab_switcher.open.as_mut() {
                    open.index = ix;
                }
                this.commit_tab_switcher(window, cx);
            }))
            .into_any_element()
    }

    pub(super) fn tab_switcher_modal(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.tab_switcher.open.as_ref()?;
        let entries = self.switcher_view(cx);
        let total = self.switcher_open_sessions().len();
        let viewport = window.viewport_size();
        let width = PANEL_WIDTH.min(viewport.width.as_f32() - 32.);
        let anchor = Anchor::Point(gpui::point(
            px((viewport.width.as_f32() - width) / 2.),
            px((viewport.height.as_f32() * 0.14).max(32.)),
        ));
        let weak = cx.weak_entity();
        let selected = open.index.min(entries.len().saturating_sub(1));
        let query = open.query.clone();
        let panel = div()
            .id("tab-switcher")
            .debug_selector(|| "tab-switcher".into())
            .key_context("TabSwitcher")
            .track_focus(&open.focus)
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .on_action(cx.listener(|this, _: &StepSwitcher, _, cx| this.step_tab_switcher(1, cx)))
            .on_action(
                cx.listener(|this, _: &StepSwitcherBack, _, cx| this.step_tab_switcher(-1, cx)),
            )
            .on_action(
                cx.listener(|this, _: &CommitSwitcher, window, cx| {
                    this.commit_tab_switcher(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &DismissSwitcher, window, cx| {
                this.close_tab_switcher(window, cx)
            }))
            .on_action(cx.listener(|this, _: &CloseSwitcherEntry, window, cx| {
                let target = this.tab_switcher.open.as_ref().and_then(|open| {
                    this.switcher_view(cx).get(open.index).map(|entry| entry.id)
                });
                if let Some(id) = target {
                    this.close_switcher_entry(id, window, cx);
                }
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                let keystroke = &event.keystroke;
                let m = &keystroke.modifiers;
                if m.control || m.alt || m.platform || m.function {
                    return;
                }
                this.edit_switcher_query(
                    keystroke.key.as_str(),
                    keystroke.key_char.as_deref(),
                    cx,
                );
            }))
            .child(
                div()
                    .h(px(30.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(13.))
                    .child(icon("search", 13.).text_color(content(0.5)))
                    .child(if query.is_empty() {
                        div()
                            .flex_1()
                            .text_color(content(0.4))
                            .child(crate::i18n::t("Filter open sessions"))
                    } else {
                        div().flex_1().truncate().child(query)
                    })
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.45))
                            .child(
                                crate::i18n::t("{count} open").replace("{count}", &total.to_string()),
                            ),
                    ),
            )
            .child(
                div()
                    .id("tab-switcher-list")
                    .max_h(px(LIST_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .track_scroll(&open.scroll)
                    .flex()
                    .flex_col()
                    .when(entries.is_empty(), |d| {
                        d.child(
                            div()
                                .h(px(ROW_HEIGHT))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.))
                                .text_color(content(0.5))
                                .child(crate::i18n::t("No matching sessions")),
                        )
                    })
                    .children(
                        entries
                            .iter()
                            .enumerate()
                            .map(|(ix, entry)| self.switcher_row(ix, entry, ix == selected, cx)),
                    ),
            );
        Some(
            div()
                .absolute()
                .size_full()
                .child(crate::modal::scrim("tab-switcher-scrim"))
                .child(
                    popover("tab-switcher-modal", anchor)
                        .modal_surface(self.workspace.boxy_layout())
                        .width(width)
                        .gap(0.)
                        .priority(85)
                        .on_dismiss(move |window, cx| {
                            let _ = weak.update(cx, |this, cx| this.close_tab_switcher(window, cx));
                        })
                        .child(panel),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn entry(id: i64, title: &str, tag: &str, bucket: StatusBucket) -> Entry {
        Entry {
            id,
            title: title.into(),
            provider: "codex".into(),
            tag: tag.into(),
            bucket,
        }
    }

    #[test]
    fn tab_switcher_orders_by_recency_then_tab_order() {
        assert_eq!(by_recency(&[1, 2, 3, 4], &[3, 9, 1, 3]), vec![3, 1, 2, 4]);
        assert_eq!(by_recency(&[5, 6], &[]), vec![5, 6]);
        assert!(by_recency(&[], &[1]).is_empty());
    }

    #[test]
    fn tab_switcher_steps_wrap_in_both_directions() {
        assert_eq!(step(0, 3, 1), 1);
        assert_eq!(step(2, 3, 1), 0);
        assert_eq!(step(0, 3, -1), 2);
        assert_eq!(step(0, 0, 1), 0);
    }

    #[test]
    fn tab_switcher_tags_name_host_and_project() {
        assert_eq!(host_project_tag(Some("Devbox AI"), "monocode"), "Devbox AI monocode");
        assert_eq!(host_project_tag(None, "monocode"), "monocode");
        assert_eq!(host_project_tag(Some(""), "monocode"), "monocode");
        assert_eq!(host_project_tag(Some("Mac"), ""), "Mac");
    }

    #[test]
    fn tab_switcher_filters_by_every_keyword() {
        let entries = vec![
            entry(1, "Fix footer badge", "Mac 酒旅", StatusBucket::Working),
            entry(2, "Write release notes", "Devbox AI", StatusBucket::NeedsInput),
            entry(3, "Footer polish", "Devbox AI", StatusBucket::Done),
        ];
        let ids = |query: &str| -> Vec<i64> {
            filter_entries(&entries, query).iter().map(|e| e.id).collect()
        };
        assert_eq!(ids(""), vec![1, 2, 3]);
        assert_eq!(ids("FOOTER"), vec![1, 3]);
        assert_eq!(ids("footer devbox"), vec![3]);
        assert_eq!(ids("酒旅"), vec![1]);
        assert_eq!(ids("needs input"), vec![2]);
        assert!(ids("nothing").is_empty());
    }

    #[gpui::test]
    fn alt_tab_is_listed_and_rebindable_in_settings(cx: &mut TestAppContext) {
        let mut prefs = crate::settings::Preferences::default();
        let alt = if cfg!(target_os = "macos") { "⌥Tab" } else { "Alt+Tab" };
        assert_eq!(
            crate::settings::command_shortcut(&prefs, "Session: Switcher").as_deref(),
            Some(alt)
        );
        assert!(crate::settings::command_shortcut(&prefs, "Session: Switcher Back").is_some());
        cx.update(|cx| {
            crate::input::bind(cx);
            super::super::bind_keys(cx);
            crate::popover::bind(cx);
        });
        let (window, first, _) = crate::shell::tests::window(cx);
        // GPUI keystrokes name the platform's secondary key outright.
        let secondary = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
        let rebound = format!("{secondary}-alt-j");
        prefs
            .keybindings
            .insert("Session: Switcher".into(), Some(rebound.clone()));
        cx.update(|cx| crate::settings::apply_keybindings(&prefs, cx));
        window
            .update(cx, |shell, w, cx| {
                shell.activate_session(first, w, cx);
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "alt-tab");
        cx.run_until_parked();
        window
            .update(cx, |shell, _, _| assert!(!shell.tab_switcher_open()))
            .unwrap();
        cx.simulate_keystrokes(window.into(), &rebound);
        cx.run_until_parked();
        window
            .update(cx, |shell, _, _| assert!(shell.tab_switcher_open()))
            .unwrap();
    }

    #[gpui::test]
    fn alt_tab_opens_the_switcher_and_escape_restores_focus(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::input::bind(cx);
            super::super::bind_keys(cx);
            crate::popover::bind(cx);
            bind(cx);
        });
        let (window, first, second) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, w, cx| {
                shell.activate_session(second, w, cx);
                shell.activate_session(first, w, cx);
                assert_eq!(shell.switcher_open_sessions(), vec![first, second]);
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "alt-tab");
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                assert!(shell.tab_switcher_open());
                // ⌥Tab lands on the previously visited session.
                let open = shell.tab_switcher.open.as_ref().unwrap();
                assert_eq!(shell.switcher_view(cx)[open.index].id, second);
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "alt-shift-tab");
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                let open = shell.tab_switcher.open.as_ref().unwrap();
                assert_eq!(shell.switcher_view(cx)[open.index].id, first);
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "escape");
        cx.run_until_parked();
        window
            .update(cx, |shell, _, _| assert!(!shell.tab_switcher_open()))
            .unwrap();
    }

    #[gpui::test]
    fn switcher_filters_and_enter_switches_sessions(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::input::bind(cx);
            super::super::bind_keys(cx);
            crate::popover::bind(cx);
            bind(cx);
        });
        let (window, first, second) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, w, cx| {
                shell.activate_session(first, w, cx);
                shell.open_tab_switcher(None, w, cx);
                assert!(shell.tab_switcher_open());
            })
            .unwrap();
        cx.run_until_parked();
        // Typing narrows the list to the other project's session.
        cx.simulate_keystrokes(window.into(), "a n o t h e r");
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                let view = shell.switcher_view(cx);
                assert_eq!(view.len(), 1);
                assert_eq!(view[0].id, first);
                assert!(shell.tab_switcher.open.as_ref().unwrap().query == "another");
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "backspace");
        cx.run_until_parked();
        window
            .update(cx, |shell, w, cx| {
                assert_eq!(shell.tab_switcher.open.as_ref().unwrap().query, "anothe");
                shell.close_tab_switcher(w, cx);
                shell.activate_session(second, w, cx);
                shell.open_tab_switcher(None, w, cx);
            })
            .unwrap();
        cx.simulate_keystrokes(window.into(), "down enter");
        cx.run_until_parked();
        window
            .update(cx, |shell, _, _| {
                assert!(!shell.tab_switcher_open());
                assert_eq!(shell.workspace.active, Some(first));
            })
            .unwrap();
    }

    #[gpui::test]
    fn closing_a_switcher_row_closes_that_session_and_keeps_the_overlay(cx: &mut TestAppContext) {
        let (window, first, second) = crate::shell::tests::window(cx);
        window
            .update(cx, |shell, w, cx| {
                // `first` has history, so its tab may close; the draft beside
                // it in another project is the one that stays.
                shell.activate_session(second, w, cx);
                shell.open_tab_switcher(None, w, cx);
                shell.close_switcher_entry(first, w, cx);
                assert!(!shell.switcher_open_sessions().contains(&first));
                assert!(shell.tab_switcher_open());
                shell.close_tab_switcher(w, cx);
            })
            .unwrap();
    }

    #[gpui::test]
    fn switcher_closes_only_split_pane_and_bumps_navigation_revision_on_commit(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, first, second) = crate::shell::tests::window(cx);
        let third = window
            .update(cx, |shell, window, cx| {
                let third = crate::shell::locked(&shell.store)
                    .unwrap()
                    .create("codex", "/test")
                    .unwrap();
                let third_id = third.id;
                shell.add(third, cx);
                shell.open(third_id, window, cx);
                shell.open(second, window, cx);
                shell.open_session_in_right_split(first, window, cx);
                assert_eq!(shell.workspace.layout(second).leaf_ids(), [second, first]);
                let rev_before = shell.navigation_revision;

                // Switcher commit to another tab bumps navigation_revision so stale split requests drop.
                shell.open_tab_switcher(None, window, cx);
                let third_ix = shell
                    .switcher_view(cx)
                    .iter()
                    .position(|e| e.id == third_id)
                    .unwrap();
                shell.tab_switcher.open.as_mut().unwrap().index = third_ix;
                shell.commit_tab_switcher(window, cx);
                assert!(shell.navigation_revision > rev_before);

                // Closing one split pane from switcher keeps its sibling pane alive.
                shell.open(second, window, cx);
                shell.open_tab_switcher(None, window, cx);
                shell.close_switcher_entry(first, window, cx);
                assert_eq!(shell.workspace.layout(second).leaf_ids(), [second]);
                assert!(shell.workspace.open_sessions().contains(&second));
                assert!(!shell.workspace.open_sessions().contains(&first));
                third_id
            })
            .unwrap();
        let _ = third;
    }
}
