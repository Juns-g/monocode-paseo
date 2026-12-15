//! Shared by composers, message editing, search fields and the file editor.
//! GPUI draws these fields itself, so there is no webview editing menu.
use super::*;
use crate::popover::{Anchor, Menu, MenuAction, MenuEvent, MenuItem, menu_popover};

pub(super) struct EditingMenu {
    menu: Entity<Menu>,
    position: Point<Pixels>,
    _events: gpui::Subscription,
}

impl Input {
    fn editing_menu_items(&self, clipboard: bool, clipboard_text: bool) -> Vec<MenuItem> {
        let modifier = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+"
        };
        let selected = !self.secret && !self.selection.is_empty();
        let action = |id, label: &str, key, enabled: bool| {
            MenuAction::new(id, crate::i18n::t(label))
                .shortcut(format!("{modifier}{key}"))
                .disabled(!enabled)
                .into()
        };
        let mut items = Vec::new();
        if !self.read_only && !self.secret {
            items.extend([
                action("undo", "Undo", "Z", self.history_available(false)),
                action(
                    "redo",
                    "Redo",
                    if cfg!(target_os = "macos") {
                        "⇧Z"
                    } else {
                        "Shift+Z"
                    },
                    self.history_available(true),
                ),
                MenuItem::Separator,
            ]);
        }
        items.extend([
            action("cut", "Cut", "X", selected && !self.read_only),
            action("copy", "Copy", "C", selected),
            // Dispatch Paste through the focused field's ancestors, just as
            // the shortcut does: composers also accept clipboard images.
            action("paste", "Paste", "V", clipboard && !self.read_only),
            MenuAction::new("paste-plain", crate::i18n::t("Paste as plain text"))
                .shortcut(if cfg!(target_os = "macos") {
                    "⌘⇧V"
                } else {
                    "Ctrl+Shift+V"
                })
                .disabled(!clipboard_text || self.read_only)
                .into(),
            MenuItem::Separator,
            action("select-all", "Select All", "A", !self.content.is_empty()),
        ]);
        items
    }

    pub(super) fn open_context_menu(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(target_os = "macos")]
        crate::traffic_lights::focus_content(window);
        self.end_drag();
        window.focus(&self.focus, cx);
        let index = self.mouse_index(event.position);
        // Preserve a selection clicked inside; otherwise move the insertion
        // point so Paste applies where the user opened the menu.
        if self.selection.is_empty() || !self.selection.contains(&index) {
            self.move_to(index, cx);
        }
        let clipboard = cx.read_from_clipboard();
        let clipboard_text = clipboard.as_ref().is_some_and(|item| {
            item.entries()
                .iter()
                .any(|entry| matches!(entry, gpui::ClipboardEntry::String(_)))
        });
        let items = self.editing_menu_items(clipboard.is_some(), clipboard_text);
        let menu = cx.new(|cx| Menu::new("Text editing", items, window, cx));
        let events = cx.subscribe_in(&menu, window, |this, _, event, window, cx| {
            this.context_menu = None;
            if let MenuEvent::Picked(id, _) = event {
                let action: Box<dyn gpui::Action> = match id.as_ref() {
                    "undo" => Box::new(Undo),
                    "redo" => Box::new(Redo),
                    "cut" => Box::new(Cut),
                    "copy" => Box::new(Copy),
                    "paste" => Box::new(Paste),
                    "paste-plain" => Box::new(PastePlain),
                    "select-all" => Box::new(SelectAll),
                    _ => return,
                };
                window.focus(&this.focus, cx);
                window.dispatch_action(action, cx);
            }
            cx.notify();
        });
        self.context_menu = Some(EditingMenu {
            menu,
            position: event.position,
            _events: events,
        });
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn editing_menu(&self, cx: &App) -> Option<impl IntoElement> {
        self.context_menu.as_ref().map(|state| {
            menu_popover(&state.menu, Anchor::Point(state.position), cx).without_animation()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn editing_actions_respect_selection_clipboard_read_only_and_secrets(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let input = cx.new(Input::new);
            input.update(cx, |input, _| {
                let enabled = |input: &Input, clipboard, clipboard_text| {
                    input
                        .editing_menu_items(clipboard, clipboard_text)
                        .iter()
                        .filter_map(|item| match item {
                            MenuItem::Action(action) if !action.disabled => {
                                Some(action.id.to_string())
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                };
                assert!(enabled(input, false, false).is_empty());
                input.content = "hello".into();
                input.selection = 0..5;
                assert_eq!(
                    enabled(input, true, true),
                    ["cut", "copy", "paste", "paste-plain", "select-all"]
                );
                assert_eq!(
                    enabled(input, true, false),
                    ["cut", "copy", "paste", "select-all"]
                );
                input.read_only = true;
                assert_eq!(enabled(input, true, true), ["copy", "select-all"]);
                input.secret = true;
                input.read_only = false;
                assert_eq!(enabled(input, true, true), ["paste", "paste-plain", "select-all"]);
                input.secret = false;
                input.selection = 5..5;
                assert_eq!(enabled(input, false, false), ["select-all"]);
            });
        });
    }
}
