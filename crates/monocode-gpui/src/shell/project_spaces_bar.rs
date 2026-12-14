// The bottom project-space strip. Up to `SPACES_VISIBLE` projects share the
// row; the paging chevrons only appear once there are more than that, so four
// spaces such as `Mac AI / Mac 酒旅 / Devbox BOE / Devbox AI` get the full
// width. Each space carries its host's connection dot and a count badge for
// the sessions in it that need the user (amber/red) or are working (blue).
use super::*;
use crate::paseo_host::{RemoteHostInfo, StatusBucket};

/// Spaces the strip shows at once (Sidebar.tsx's ProjectSpacesBar).
pub(super) const SPACES_VISIBLE: usize = 5;

/// Whether the strip needs its `<` `>` paging chevrons.
pub(super) fn spaces_need_paging(total: usize) -> bool {
    total > SPACES_VISIBLE
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HostDot {
    Online,
    Connecting,
    Offline,
}

impl HostDot {
    fn color(self) -> gpui::Hsla {
        match self {
            Self::Online => gpui::rgb(0x4ade80).into(),
            Self::Connecting => gpui::rgb(0xfbbf24).into(),
            Self::Offline => gpui::rgb(0xf87171).into(),
        }
    }
}

/// Green when the host is the Mac or reachable, yellow while it connects, red
/// when it is offline or disabled.
pub(super) fn host_dot(host: &RemoteHostInfo, connecting: Option<&str>) -> HostDot {
    if !host.is_remote {
        return HostDot::Online;
    }
    let is_connecting = host
        .server_id
        .as_deref()
        .is_some_and(|id| connecting == Some(id))
        || host.status == "connecting";
    if is_connecting && host.enabled {
        HostDot::Connecting
    } else if footer_status::host_online(host) {
        HostDot::Online
    } else {
        HostDot::Offline
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Activity {
    pub(super) needs_input: usize,
    pub(super) failed: usize,
    pub(super) working: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Badge {
    /// Sessions waiting on the user or failed; red when any failed.
    Attention { count: usize, failed: bool },
    Working(usize),
}

impl Activity {
    pub(super) fn add(&mut self, bucket: StatusBucket) {
        match bucket {
            StatusBucket::NeedsInput => self.needs_input += 1,
            StatusBucket::Failed => self.failed += 1,
            StatusBucket::Working => self.working += 1,
            StatusBucket::Attention | StatusBucket::Done => {}
        }
    }

    /// Needs-input and failed outrank working; nothing to report stays clean.
    pub(super) fn badge(self) -> Option<Badge> {
        let count = self.needs_input + self.failed;
        if count > 0 {
            Some(Badge::Attention {
                count,
                failed: self.failed > 0,
            })
        } else if self.working > 0 {
            Some(Badge::Working(self.working))
        } else {
            None
        }
    }
}

fn badge_text(count: usize) -> String {
    if count > 99 {
        "99+".into()
    } else {
        count.to_string()
    }
}

impl Shell {
    /// Connection dot per project path, for projects on a known host.
    fn project_host_dots(&self) -> HashMap<String, HostDot> {
        let hosts = self.paseo_hosts();
        if hosts.is_empty() {
            return HashMap::new();
        }
        let connecting = self.paseo_connecting_host.as_deref();
        self.workspace
            .projects
            .iter()
            .filter_map(|path| {
                let host = match monocode_core::remote::parse_remote_path(path) {
                    Some(remote) => hosts
                        .iter()
                        .find(|h| h.server_id.as_deref() == Some(remote.environment_id.as_str()))?,
                    None => hosts.iter().find(|h| !h.is_remote)?,
                };
                Some((path.clone(), host_dot(host, connecting)))
            })
            .collect()
    }

    /// Needs-input / failed / working session counts per project path.
    fn project_activity(&self, cx: &App) -> HashMap<String, Activity> {
        let mut by_project: HashMap<String, Activity> = HashMap::new();
        for id in &self.order {
            if !self.session_summaries.contains_key(id) && !self.sessions.contains_key(id) {
                continue;
            }
            let metadata = self.session_metadata(*id, cx);
            if metadata.summary.archived {
                continue;
            }
            let bucket = self.global_agent_bucket(*id, &metadata);
            by_project
                .entry(metadata.summary.cwd.clone())
                .or_default()
                .add(bucket);
        }
        by_project
    }

    fn space_badge(badge: Badge) -> gpui::Div {
        let (color, text) = match badge {
            Badge::Attention { count, failed } => (
                gpui::rgb(if failed { 0xf87171 } else { 0xf59e0b }),
                badge_text(count),
            ),
            Badge::Working(count) => (gpui::rgb(0x60a5fa), badge_text(count)),
        };
        div()
            .flex_shrink_0()
            .min_w(px(14.))
            .h(px(14.))
            .px(px(3.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::Hsla::from(color).opacity(0.18))
            .text_color(color)
            .text_size(px(9.))
            .line_height(px(11.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(text)
    }

    pub(super) fn render_project_spaces_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        // Sidebar.tsx's ProjectSpacesBar: five equal spaces, paged by chevrons.
        let shown = self.workspace.projects.len().min(SPACES_VISIBLE);
        let last = self.workspace.projects.len().saturating_sub(shown);
        self.spaces_start = self.spaces_start.min(last);
        let first = self.spaces_start;
        let projects: Vec<_> = self
            .space_reorder
            .order(&self.workspace.projects)
            .into_iter()
            .enumerate()
            .skip(first)
            .take(shown)
            .collect();
        if self
            .hovered_space
            .as_ref()
            .is_some_and(|hovered| !projects.iter().any(|(_, path)| path == hovered))
        {
            self.hovered_space = None;
        }
        let paged = spaces_need_paging(self.workspace.projects.len());
        let dots = self.project_host_dots();
        let activity = self.project_activity(cx);
        let prefs = &self.workspace.preferences;
        let shortcuts = ["Project: Previous", "Project: Next"]
            .into_iter()
            .filter_map(|command| crate::settings::command_shortcut(prefs, command))
            .collect::<Vec<_>>()
            .join(" / ");
        // A short slide in from the side the new spaces come from.
        let (nudge_x, nudge_opacity) = match self.spaces_nudge {
            Some((direction, start)) => {
                let t = start.elapsed().as_secs_f32() / 0.2;
                if t >= 1. {
                    self.spaces_nudge = None;
                    (0., 1.)
                } else {
                    let eased = crate::reveal::bezier(t, 0.32, 0.72, 0., 1.);
                    (direction * 12. * (1. - eased), 0.4 + 0.6 * eased)
                }
            }
            None => (0., 1.),
        };
        let tooltip = self.hovered_space.clone().map(|path| {
            popover(
                "project-space-tooltip",
                Anchor::Slot(self.space_anchor.clone()),
            )
            .side(Side::Top)
            .align(Align::Center)
            .gap(8.)
            .padding(8.)
            .without_animation()
            .allow_outside_press()
            .child(
                div()
                    .id("project-space-tip")
                    .role(Role::Tooltip)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .whitespace_nowrap()
                    .text_size(px(12.))
                    .line_height(px(15.))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(content(1.))
                            .child(self.project_label(&path)),
                    )
                    .when(!shortcuts.is_empty(), |d| {
                        d.child(div().text_color(content(0.55)).child(shortcuts.clone()))
                    }),
            )
        });
        div()
            .h(px(30.))
            .flex_shrink_0()
            .px_2()
            .pb_0p5()
            .flex()
            .items_center()
            .gap_1()
            .when(paged, |d| {
                d.child(
                    icon_button("previous-projects", "Previous projects", "chevron-left")
                        .debug_selector(|| "previous-projects".into())
                        .size(px(20.))
                        .opacity(if first == 0 { 0.3 } else { 1. })
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.spaces_start > 0 {
                                this.spaces_start -= 1;
                                this.nudge_spaces(-1., cx);
                            }
                        })),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .relative()
                    .left(px(nudge_x))
                    .opacity(nudge_opacity)
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(self.space_reorder.strip.probe())
                    .children(projects.into_iter().map(|(ix, path)| {
                        let active = path == self.carousel_active_project();
                        let hovered = self.hovered_space.as_ref() == Some(&path);
                        let dragging = self.space_reorder.dragging(&path);
                        let offset = self.space_reorder.offset(&path, ix, first);
                        div()
                            .id(("project-space", ix))
                            .debug_selector(move || format!("project-space-{ix}"))
                            .group("project-space")
                            .role(Role::Tab)
                            .aria_label(format!("Project {}", self.project_label(&path)))
                            .aria_description(path.clone())
                            .aria_selected(active)
                            .cursor_pointer()
                            .flex_1()
                            .min_w_0()
                            .h(px(20.))
                            .rounded_md()
                            .flex()
                            .items_center()
                            .justify_center()
                            .relative()
                            .left(px(offset))
                            .opacity(if active || dragging { 1. } else { 0.45 })
                            .when(active || dragging, |d| d.bg(content(0.1)))
                            .when(dragging, |d| d.cursor(CursorStyle::ClosedHand))
                            .hover(|s| s.opacity(1.).bg(content(if active { 0.1 } else { 0.05 })))
                            .child(self.project_mark(&path, 12.))
                            .when(
                                crate::paseo_host::project_ui(&self.workspace.preferences),
                                |d| {
                                    d.gap_1().child(
                                        div()
                                            .text_size(px(11.))
                                            .truncate()
                                            .child(self.project_label(&path)),
                                    )
                                },
                            )
                            .when_some(dots.get(&path).copied(), |d, dot| {
                                d.gap_1().child(
                                    div()
                                        .debug_selector(move || format!("project-space-dot-{ix}"))
                                        .flex_shrink_0()
                                        .size(px(6.))
                                        .rounded_full()
                                        .bg(dot.color()),
                                )
                            })
                            .when_some(
                                activity.get(&path).and_then(|a| a.badge()),
                                |d, badge| {
                                    d.gap_1().child(
                                        Self::space_badge(badge)
                                            .debug_selector(move || format!("project-space-badge-{ix}")),
                                    )
                                },
                            )
                            .when(hovered, |d| d.child(self.space_anchor.probe()))
                            .on_hover({
                                let path = path.clone();
                                cx.listener(move |this, hovered: &bool, _, cx| {
                                    if *hovered {
                                        this.hovered_space = Some(path.clone());
                                    } else if this.hovered_space.as_ref() == Some(&path) {
                                        this.hovered_space = None;
                                    } else {
                                        return;
                                    }
                                    this.invalidate_chrome(cx);
                                })
                            })
                            .on_mouse_down(MouseButton::Left, {
                                let path = path.clone();
                                cx.listener(move |this, event: &MouseDownEvent, _, _| {
                                    this.start_space_drag(&path, event);
                                })
                            })
                            .on_mouse_down(MouseButton::Right, {
                                let path = path.clone();
                                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                    let anchor = Anchor::Point(event.position);
                                    // Spaces have no pins or groups to offer.
                                    let target = MenuTarget::Project {
                                        path: path.clone(),
                                        rail: false,
                                    };
                                    this.open_menu(target, anchor, window, cx);
                                })
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.space_reorder.take_click() {
                                    return;
                                }
                                // The tip steps aside once a space is clicked.
                                this.hovered_space = None;
                                this.select_project(path.clone(), window, cx)
                            }))
                    })),
            )
            .when(paged, |d| {
                d.child(
                    icon_button("more-projects", "More projects", "chevron-right")
                        .debug_selector(|| "more-projects".into())
                        .size(px(20.))
                        .opacity(if first >= last { 0.3 } else { 1. })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.spaces_start < last {
                                this.spaces_start += 1;
                                this.nudge_spaces(1., cx);
                            }
                        })),
                )
            })
            .children(tooltip)
            .into_any()
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn host(is_remote: bool, enabled: bool, status: &str, connected: bool) -> RemoteHostInfo {
        RemoteHostInfo {
            is_remote,
            enabled,
            status: status.into(),
            connected,
            server_id: is_remote.then(|| "env-1".to_owned()),
            ..Default::default()
        }
    }

    #[test]
    fn project_spaces_bar_pages_only_when_projects_overflow_the_strip() {
        for total in 0..=SPACES_VISIBLE {
            assert!(!spaces_need_paging(total), "{total} spaces fit");
        }
        assert!(spaces_need_paging(SPACES_VISIBLE + 1));
    }

    #[test]
    fn project_spaces_bar_dot_follows_the_host_connection() {
        assert_eq!(host_dot(&host(false, true, "", false), None), HostDot::Online);
        assert_eq!(host_dot(&host(true, true, "online", false), None), HostDot::Online);
        assert_eq!(host_dot(&host(true, true, "", true), None), HostDot::Online);
        assert_eq!(
            host_dot(&host(true, true, "offline", false), Some("env-1")),
            HostDot::Connecting
        );
        assert_eq!(host_dot(&host(true, true, "connecting", false), None), HostDot::Connecting);
        assert_eq!(host_dot(&host(true, true, "error", false), None), HostDot::Offline);
        assert_eq!(host_dot(&host(true, false, "disabled", false), None), HostDot::Offline);
    }

    #[test]
    fn project_spaces_bar_badge_ranks_attention_over_working_and_stays_clean() {
        let mut activity = Activity::default();
        assert_eq!(activity.badge(), None);
        // Finished and unseen sessions never badge a space.
        activity.add(StatusBucket::Done);
        activity.add(StatusBucket::Attention);
        assert_eq!(activity.badge(), None);
        activity.add(StatusBucket::Working);
        activity.add(StatusBucket::Working);
        assert_eq!(activity.badge(), Some(Badge::Working(2)));
        activity.add(StatusBucket::NeedsInput);
        assert_eq!(
            activity.badge(),
            Some(Badge::Attention { count: 1, failed: false })
        );
        activity.add(StatusBucket::Failed);
        assert_eq!(
            activity.badge(),
            Some(Badge::Attention { count: 2, failed: true })
        );
        assert_eq!(badge_text(7), "7");
        assert_eq!(badge_text(120), "99+");
    }

    #[gpui::test]
    fn the_strip_drops_its_chevrons_for_four_spaces_and_keeps_them_for_six(cx: &mut TestAppContext) {
        let (window, _, _) = crate::shell::tests::window(cx);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        window
            .update(visual, |shell, _, cx| {
                shell.workspace.classic_layout = false;
                shell.workspace.add_project("/work/third");
                shell.workspace.add_project("/work/fourth");
                shell.invalidate_chrome(cx);
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("project-space-3").is_some());
        assert!(visual.debug_bounds("previous-projects").is_none());
        assert!(visual.debug_bounds("more-projects").is_none());
        window
            .update(visual, |shell, _, cx| {
                for name in ["fifth", "sixth"] {
                    shell.workspace.add_project(&format!("/work/{name}"));
                }
                shell.invalidate_chrome(cx);
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("more-projects").is_some());
    }
}
