//! AgentMarkdown's file-link actions, with browser actions for web links.
use super::*;
use crate::popover::{Menu, MenuAction, MenuEvent, MenuItem, menu_popover};
use gpui::{AnyElement, Entity, Point, Subscription};
use monocode_core::files;
use std::path::Path;

#[derive(Default)]
pub(super) struct State {
    pub(super) open: Option<OpenMenu>,
    error: Option<String>,
}
pub(super) struct OpenMenu {
    position: Point<Pixels>,
    menu: Entity<Menu>,
    _events: Subscription,
}
enum Target {
    File {
        path: String,
        location: Option<(usize, usize)>,
        base: Option<String>,
        /// The link as written, which the opener decodes itself.
        raw: String,
    },
    Web(String),
}
impl Target {
    fn resolve(url: &str, base: Option<&str>) -> Option<Self> {
        let lower = url.to_ascii_lowercase();
        if lower.starts_with("https://")
            || lower.starts_with("http://")
            || lower.starts_with("mailto:")
        {
            return Some(Self::Web(url.into()));
        }
        // A Paseo conversation's files are `remote://<host>/<path>`.
        let remote = url.starts_with(monocode_core::remote::REMOTE_PATH_PREFIX);
        if url.is_empty()
            || url.starts_with(['#', '?'])
            || (url.contains("://") && !url.starts_with("file://") && !remote)
        {
            return None;
        }
        let (path, location) = crate::file_editor::file_location(url, base.unwrap_or(""));
        if !Path::new(&path).is_absolute() && !path.starts_with(monocode_core::remote::REMOTE_PATH_PREFIX)
        {
            return None;
        }
        Some(Self::File {
            path,
            location,
            base: base.map(str::to_owned),
            raw: url.to_owned(),
        })
    }
    fn items(&self) -> Vec<MenuItem> {
        match self {
            Self::Web(_) => vec![
                MenuAction::new("open-web", "Open Link").into(),
                MenuAction::new("copy-link", "Copy Link Address").into(),
            ],
            Self::File { path, base, .. } => {
                let remote = path.starts_with(monocode_core::remote::REMOTE_PATH_PREFIX);
                let reveal = if cfg!(target_os = "macos") {
                    "Reveal in Finder"
                } else if cfg!(target_os = "windows") {
                    "Reveal in File Explorer"
                } else {
                    "Open Containing Folder"
                };
                // The host's file is not on this machine to open or reveal.
                let mut items = vec![MenuAction::new("open-monocode", "Open in MonoCode").into()];
                if !remote {
                    items.push(MenuAction::new("open-default", "Open in Default App").into());
                    items.push(MenuAction::new("reveal", reveal).into());
                }
                items.push(MenuItem::Separator);
                items.push(MenuAction::new("copy-path", "Copy Path").into());
                if base.is_some() {
                    items.push(MenuAction::new("copy-relative-path", "Copy Relative Path").into());
                }
                items
            }
        }
    }
}
#[cfg(test)]
impl TranscriptView {
    /// Picks an item of the open link menu, as a click on its row would.
    pub(super) fn pick_link_action_for_test(&mut self, id: &str, cx: &mut Context<Self>) {
        let menu = self.links.open.as_ref().expect("a menu is open").menu.clone();
        let id = id.to_owned();
        menu.update(cx, |_, cx| cx.emit(MenuEvent::Picked(id.into(), None)));
    }
}
impl TranscriptView {
    pub(super) fn open_link_menu(
        &mut self,
        request: &markdown::LinkMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = Target::resolve(&request.url, self.file_link_base.as_deref()) else {
            return;
        };
        self.selection.hide_menu();
        self.links.error = None;
        self.links.open = None;
        // Replacing an open menu must restore to the transcript, rather than
        // retaining a focus handle owned by the menu that is being discarded.
        if let Some(focus) = &self.selection_focus {
            window.focus(focus, cx);
        }
        let label = if matches!(&target, Target::File { .. }) {
            "File link actions"
        } else {
            "Link actions"
        };
        let menu = cx.new(|cx| Menu::new(label, target.items(), window, cx));
        let events = cx.subscribe_in(
            &menu,
            window,
            move |this, _, event: &MenuEvent, window, cx| {
                this.links.open = None;
                if let MenuEvent::Picked(id, _) = event {
                    this.run_link_action(id, &target, window, cx);
                }
                cx.notify();
            },
        );
        self.links.open = Some(OpenMenu {
            position: request.position,
            menu,
            _events: events,
        });
        cx.stop_propagation();
        cx.notify();
    }
    fn run_link_action(
        &mut self,
        action: &str,
        target: &Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (action, target) {
            ("open-web", Target::Web(url)) => cx.open_url(url),
            ("copy-link", Target::Web(url)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()))
            }
            ("open-monocode", Target::File { path, location, raw, .. }) => {
                // The opener decodes a link once more, so a link that already
                // names a host's file goes as written; resolving it here as well
                // would decode it twice. Any other link (an image's bare
                // `/work/plot.png`) is bound to its host by the resolved path.
                let target = if raw.starts_with(monocode_core::remote::REMOTE_PATH_PREFIX) {
                    raw.clone()
                } else {
                    location.map_or_else(
                        || path.clone(),
                        |(line, column)| format!("{path}:{line}:{column}"),
                    )
                };
                window.dispatch_action(
                    Box::new(crate::file_editor::OpenPath {
                        path: target,
                        source_cwd: self.file_link_base.clone(),
                    }),
                    cx,
                );
            }
            ("copy-path", Target::File { path, .. }) => {
                // The path as the host knows it, not our `remote://` handle.
                let path = monocode_core::remote::parse_remote_path(path)
                    .map_or_else(|| path.clone(), |remote| remote.host_path);
                cx.write_to_clipboard(ClipboardItem::new_string(path))
            }
            ("copy-relative-path", Target::File { path, base, .. }) => cx.write_to_clipboard(
                ClipboardItem::new_string(files::display_path(path, base.as_deref())),
            ),
            ("open-default" | "reveal", Target::File { path, .. }) => {
                if let Some(base) = self.file_link_base.as_deref()
                    && base.starts_with(monocode_core::remote::REMOTE_PATH_PREFIX)
                    && !path.starts_with(base)
                {
                    return;
                }
                let path = path.clone();
                let external = action == "open-default";
                let work = cx.background_executor().spawn(async move {
                    if external {
                        files::open_path_with_default_app(Path::new(&path))
                    } else {
                        files::reveal_path(Path::new(&path))
                    }
                });
                cx.spawn(async move |this, cx| {
                    if let Err(error) = work.await {
                        let _ = this.update(cx, |this, cx| {
                            let action = if external {
                                "open the file in its default app"
                            } else {
                                "complete the file action"
                            };
                            this.links.error = Some(format!("Could not {action}: {error}"));
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            _ => {}
        }
    }
    pub(super) fn link_overlays(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .absolute()
            .inset_0()
            .when_some(self.links.open.as_ref(), |d, open| {
                d.child(
                    menu_popover(&open.menu, Anchor::Point(open.position), cx)
                        .allow_outside_press(),
                )
            })
            .when_some(self.links.error.as_ref(), |d, error| {
                d.child(
                    div()
                        .id("transcript-link-error")
                        .role(Role::Alert)
                        .absolute()
                        .bottom(px(16.))
                        .right(px(16.))
                        .max_w(px(384.))
                        .flex()
                        .items_start()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(rgb(0xf87171))
                        .bg(rgb(0x252525))
                        .text_size(px(12.))
                        .text_color(rgb(0xfca5a5))
                        .child(error.clone())
                        .child(
                            div()
                                .id("dismiss-link-error")
                                .role(Role::Button)
                                .aria_label("Dismiss file action error")
                                .flex_shrink_0()
                                .cursor_pointer()
                                .child("Dismiss")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.links.error = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn a_paseo_files_menu_offers_only_what_works_on_this_machine() {
        let base = Some("remote://fixture/work/p");
        let local = Target::resolve("/work/p/a.md", None).unwrap();
        let remote = Target::resolve("remote://fixture/Users/dev/a.md", base).unwrap();
        let ids = |target: &Target| -> Vec<String> {
            target
                .items()
                .into_iter()
                .filter_map(|item| match item {
                    MenuItem::Action(action) => Some(action.id.to_string()),
                    _ => None,
                })
                .collect()
        };
        assert!(ids(&local).contains(&"reveal".to_string()));
        let remote_ids = ids(&remote);
        assert!(remote_ids.contains(&"copy-path".to_string()));
        assert!(!remote_ids.contains(&"reveal".to_string()));
        assert!(!remote_ids.contains(&"open-default".to_string()));
        assert!(Target::resolve("ssh://host/x", base).is_none());
    }

    #[gpui::test]
    fn open_in_monocode_hands_over_the_link_so_it_is_decoded_only_once(cx: &mut TestAppContext) {
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let record = seen.clone();
        cx.update(|cx| {
            cx.on_action(move |action: &crate::file_editor::OpenPath, _| {
                record.borrow_mut().push(action.path.clone())
            });
        });
        let window = cx.add_window(|_, _| TranscriptView::new());
        // A file literally named `a%25b.md`, as the link spells it: `a%2525b.md`.
        let target = Target::resolve(
            "remote://fixture/Users/dev/a%2525b.md:3:1",
            Some("remote://fixture/work/p"),
        )
        .unwrap();
        window
            .update(cx, |view, window, cx| {
                view.run_link_action("open-monocode", &target, window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        let sent = seen.borrow()[0].clone();
        // The opener decodes what it is given once more.
        let (path, location) = crate::file_editor::file_location(&sent, "/");
        assert!(path.ends_with("/Users/dev/a%25b.md"), "{sent} -> {path}");
        assert_eq!(location, Some((3, 1)));
    }

    #[gpui::test]
    fn copy_path_gives_the_hosts_path_not_the_remote_handle(cx: &mut TestAppContext) {
        let window = cx.add_window(|_, _| TranscriptView::new());
        let target = Target::resolve(
            "remote://fixture/Users/dev/a.md:3:1",
            Some("remote://fixture/work/p"),
        )
        .unwrap();
        window
            .update(cx, |view, window, cx| {
                view.run_link_action("copy-path", &target, window, cx)
            })
            .unwrap();
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
            Some("/Users/dev/a.md")
        );
    }
}
