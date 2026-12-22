// The pickers that open as flyouts beside a menu row: ModelPicker.tsx's
// ModelFlyout and SearchableProjectPicker.tsx's ProjectPickerPopover. Each
// owns a search field; arrows and Enter in it move and pick in the list.
use crate::{input, theme::*, workspace::project_name};
use gpui::{
    AnyElement, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, Role,
    SharedString, Subscription, Window, div, prelude::*, px,
};
use monocode_core::catalog::{self, Model};
use monocode_core::provider::{self, Kind};

/// Friendly names used before a provider's live catalog arrives.
pub(crate) const CLAUDE_MODELS: &[(&str, &str)] = &[
    ("claude-sonnet-5", "Claude Sonnet 5"),
    ("claude-opus-5", "Claude Opus 5"),
    ("claude-opus-5-5", "Claude Opus 5.5"),
    ("claude-fable-5", "Claude Fable 5"),
    ("claude-opus-4-6", "Opus 4.6"),
    ("claude-sonnet-4-6", "Sonnet 4.6"),
    ("claude-haiku-4-5", "Haiku 4.5"),
    ("claude-opus-4-5", "Opus 4.5"),
];

fn is_provider_prefix(head: &str, tail: &str) -> bool {
    if head.is_empty() || tail.is_empty() {
        return false;
    }
    Kind::parse(head).is_some()
        || matches!(
            head,
            "claude-code"
                | "openai-codex"
                | "codex-relay"
                | "codex-agent-plan"
                | "dsh"
                | "traecli"
                | "traex"
                | "agy"
                | "agy-polish"
                | "omp-acp"
                | "scope-agent"
                | "copilot"
        )
        || tail.contains('/')
        || head.starts_with("codex-")
        || head.starts_with("claude-")
        || head.starts_with("omp-")
        || head.starts_with("agy-")
}

/// Strip Paseo `<provider>:` and common gateway route namespaces (`agent-plan/`,
/// `magpie/`, `openai-codex/`, etc.) when falling back to a raw model ID so
/// truncated labels still reveal the actual model instead of just the prefix.
fn strip_model_routing_prefixes(raw: &str) -> &str {
    let mut current = raw.trim();
    for _ in 0..2 {
        let Some((head, tail)) = current.split_once(':') else {
            break;
        };
        if is_provider_prefix(head, tail) {
            current = tail.trim();
        } else {
            break;
        }
    }
    for _ in 0..3 {
        let mut stripped = None;
        for prefix in [
            "magpie/",
            "agent-plan/",
            "openai-codex/",
            "codex/",
            "anthropic/",
            "openai/",
            "google/",
        ] {
            if let Some(rest) = current.strip_prefix(prefix)
                && !rest.is_empty()
            {
                stripped = Some(rest);
                break;
            }
        }
        if let Some(rest) = stripped {
            current = rest;
        } else {
            break;
        }
    }
    current
}

/// The display name for a model id; `None` is the provider's default.
pub(crate) fn model_name(kind: Kind, model: Option<&str>) -> SharedString {
    if model.is_some_and(contains_account_id) {
        return kind.label().into();
    }
    let Some(raw) = model else {
        return kind.label().into();
    };
    let id = strip_model_routing_prefixes(raw);
    if id.is_empty() || id.ends_with(':') {
        return kind.label().into();
    }
    match id {
        "sonnet" => "Sonnet".into(),
        "opus" => "Opus".into(),
        "haiku" => "Haiku".into(),
        id => CLAUDE_MODELS
            .iter()
            .find(|(model, _)| *model == id)
            .map_or_else(
                || {
                    if let Some(name) = id.strip_prefix("gpt-") {
                        let parts = name
                            .split('-')
                            .map(|part| match part {
                                "codex" => "Codex".into(),
                                "sol" => "Sol".into(),
                                "astra" => "Astra".into(),
                                "mini" => "Mini".into(),
                                "max" => "Max".into(),
                                other => other.to_owned(),
                            })
                            .collect::<Vec<String>>()
                            .join("-");
                        format!("GPT-{parts}").into()
                    } else {
                        id.to_owned().into()
                    }
                },
                |(_, name)| (*name).into(),
            ),
    }
}

/// Account metadata is never a model label, including stale fixture responses.
pub(crate) fn model_display_name(kind: Kind, id: &str, name: &str) -> SharedString {
    if name.trim().is_empty() || contains_account_id(name) {
        model_name(kind, Some(id))
    } else {
        name.to_owned().into()
    }
}
/// A model's name from a cached catalog, else its friendly fallback.
pub(crate) fn cached_model_name(kind: Kind, id: Option<&str>) -> SharedString {
    id.and_then(|id| catalog::cached_name(kind, id).map(|name| model_display_name(kind, id, &name)))
        .unwrap_or_else(|| model_name(kind, id))
}
/// saveRecentModelChoice: the pick moves to the front of the six recents.
pub(crate) fn remember_model(kind: Kind, model: Option<String>, cx: &mut gpui::App) {
    if cx.has_global::<crate::settings::Preferences>() {
        cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
            let choice = crate::settings::ModelChoice {
                provider: kind.id().into(),
                model,
            };
            prefs.recent_models.retain(|old| old != &choice);
            prefs.recent_models.insert(0, choice);
            prefs.recent_models.truncate(6);
        });
    }
}
/// The accessible name of a row's favorite star.
fn favorite_label(starred: bool, name: &str) -> String {
    if starred {
        format!("Remove {name} from favorites")
    } else {
        format!("Add {name} to favorites")
    }
}
fn contains_account_id(value: &str) -> bool {
    value.match_indices("account-").any(|(offset, _)| {
        let tail = &value[offset + "account-".len()..];
        let end = tail
            .find(|c: char| !c.is_ascii_hexdigit() && c != '-')
            .unwrap_or(tail.len());
        let token = tail[..end].trim_end_matches('-');
        let canonical = token.len() == 36
            && token.bytes().enumerate().all(|(i, b)| {
                if [8, 13, 18, 23].contains(&i) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            });
        (token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit())) || canonical
    })
}

#[cfg(test)]
mod model_label_tests {
    use super::*;

    #[gpui::test]
    fn remote_model_availability_comes_from_the_host(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let list = cx.new(|cx| {
                ModelList::new_for(
                    Kind::Codex,
                    None,
                    "remote://env/home/code",
                    Default::default(),
                    cx,
                )
                .hide_providers(vec!["claude".into()])
            });
            list.update(cx, |list, cx| {
                list.remote_providers = Some(vec![Kind::Claude]);
                list.missing = vec![Kind::Codex];
                list.tab = ModelTab::Harness(Kind::Claude);
                assert!(list.hidden.is_empty());
                assert!(list.enabled(Kind::Claude));
                assert!(!list.enabled(Kind::Codex));
                assert!(!list.enabled(Kind::Cursor));
                // Until its host catalog arrives, no local Claude aliases
                // are advertised as available remote models.
                let entries = list.entries(cx);
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].id, None);
            });
        });
    }

    #[test]
    fn account_metadata_never_becomes_a_model_label() {
        for id in [
            "account-de37caea9106642f26b59835a2e9aa4f",
            "fixture-account-de37caea-9106-642f-26b5-9835a2e9aa4f",
        ] {
            let label = format!("{id} model");
            assert_eq!(model_name(Kind::Codex, Some(id)).as_ref(), "Codex");
            assert_eq!(
                model_display_name(Kind::Codex, id, &label).as_ref(),
                "Codex"
            );
            assert_eq!(
                model_display_name(Kind::Codex, "gpt-6.1-sol", &label).as_ref(),
                "GPT-6.1-Sol"
            );
        }
        assert_eq!(
            model_display_name(Kind::Codex, "custom-model", "My custom model").as_ref(),
            "My custom model"
        );
        assert_eq!(
            model_name(Kind::Codex, Some("custom-model")).as_ref(),
            "custom-model"
        );
    }

    #[test]
    fn model_name_strips_paseo_provider_and_gateway_prefixes_without_breaking_tags() {
        assert_eq!(
            model_name(
                Kind::Codex,
                Some("codex-agent-plan:agent-plan/gpt-6-2-sol-261117")
            )
            .as_ref(),
            "GPT-6-2-Sol-261117"
        );
        assert_eq!(
            model_name(
                Kind::Codex,
                Some("codex-agent-plan:agent-plan/doubao-seed-code-ultrafast")
            )
            .as_ref(),
            "doubao-seed-code-ultrafast"
        );
        assert_eq!(
            model_name(Kind::Codex, Some("codex:gpt-6.2-sol")).as_ref(),
            "GPT-6.2-Sol"
        );
        assert_eq!(
            model_name(
                Kind::Omp,
                Some("omp:magpie/agent-plan/doubao-seed-code-ultrafast")
            )
            .as_ref(),
            "doubao-seed-code-ultrafast"
        );
        assert_eq!(
            model_name(Kind::Claude, Some("claude:claude-opus-4-6")).as_ref(),
            "Opus 4.6"
        );
        assert_eq!(
            model_name(Kind::Codex, Some("llama3:8b")).as_ref(),
            "llama3:8b"
        );
        assert_eq!(
            model_name(Kind::Codex, Some("codex-agent-plan:")).as_ref(),
            "Codex"
        );
    }

    #[gpui::test]
    fn custom_paseo_provider_catalog_shows_real_labels_and_stays_enabled(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let list = cx.new(|cx| {
                ModelList::new_for(
                    Kind::Codex,
                    Some("codex-agent-plan:agent-plan/gpt-6-2-sol-261117".into()),
                    "remote://env/home/code",
                    Default::default(),
                    cx,
                )
                .with_raw_provider("codex-agent-plan")
                .with_current_effort(Some("High".into()))
            });
            list.update(cx, |list, cx| {
                list.tab = ModelTab::Harness(Kind::Codex);
                list.apply_remote_catalog(
                    catalog::RemoteCatalog {
                        providers: vec![Kind::Claude],
                        models: Default::default(),
                        raw_models: [(
                            "codex-agent-plan".into(),
                            vec![
                                Model {
                                    id: "codex-agent-plan:agent-plan/gpt-6-2-sol-261117".into(),
                                    name: "AP · GPT-6.2 Sol (7.5x)".into(),
                                    default: true,
                                    ..Default::default()
                                },
                                Model {
                                    id: "codex-agent-plan:agent-plan/deepseek-v4-1-flash-1214-261214"
                                        .into(),
                                    name: "AP · DS 1214 (0.6x)".into(),
                                    ..Default::default()
                                },
                            ],
                        )]
                        .into(),
                        errors: Default::default(),
                        raw_errors: Default::default(),
                    },
                    cx,
                );
                assert!(list.enabled(Kind::Codex));
                let entries = list.entries(cx);
                assert_eq!(entries.len(), 2);
                assert_eq!(entries[0].name.as_ref(), "AP · GPT-6.2 Sol (7.5x)");
                assert_eq!(entries[1].name.as_ref(), "AP · DS 1214 (0.6x)");
                assert_eq!(
                    list.saved_model_name(
                        Kind::Codex,
                        Some("codex-agent-plan:agent-plan/gpt-6-2-sol-261117"),
                        cx
                    )
                    .as_ref(),
                    "AP · GPT-6.2 Sol (7.5x)"
                );
            });
        });
    }

    #[gpui::test]
    fn remembered_favorites_and_recents_keep_provider_identity_and_busy_rules(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let prefs = crate::settings::Preferences {
                model_picker_tab: Some("favorites".into()),
                favorite_models: vec![
                    crate::settings::ModelChoice {
                        provider: "codex".into(),
                        model: Some("gpt-saved".into()),
                    },
                    crate::settings::ModelChoice {
                        provider: "claude".into(),
                        model: Some("opus".into()),
                    },
                ],
                recent_models: vec![crate::settings::ModelChoice {
                    provider: "codex".into(),
                    model: Some("gpt-recent".into()),
                }],
                ..Default::default()
            };
            cx.set_global(prefs);
            let list = cx.new(|cx| {
                ModelList::new_for(
                    Kind::Codex,
                    Some("gpt-saved".into()),
                    "/work",
                    Default::default(),
                    cx,
                )
                .allow_provider_switch(false)
            });
            let favorites = list.read(cx).entries(cx);
            assert_eq!(favorites.len(), 2);
            assert_eq!(favorites[0].kind, Kind::Codex);
            assert!(favorites[0].enabled);
            assert_eq!(favorites[1].kind, Kind::Claude);
            assert!(!favorites[1].enabled);
            list.update(cx, |list, _| list.tab = ModelTab::Harness(Kind::Codex));
            let rows = list.read(cx).entries(cx);
            assert_eq!(rows[1].id.as_deref(), Some("gpt-recent"));
            assert_eq!(rows[2].id.as_deref(), Some("gpt-saved"));
            assert_eq!(list.read(cx).current_index(cx), 2);
        });
    }

    type Picks = std::rc::Rc<std::cell::RefCell<Vec<(&'static str, Option<String>)>>>;

    /// A rendered picker over `project`, with `models` as `kind`'s live catalog.
    fn rendered_picker(
        cx: &mut gpui::TestAppContext,
        kind: Kind,
        project: &str,
        models: &[&str],
    ) -> (gpui::WindowHandle<ModelList>, Picks, Subscription) {
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| ModelList::new_for(kind, None, project, Default::default(), cx))
            })
            .unwrap()
        });
        let picks = Picks::default();
        let output = picks.clone();
        let events = window
            .update(cx, |list, _, cx| {
                list.catalogs = vec![(
                    kind,
                    models
                        .iter()
                        .map(|id| Model {
                            id: (*id).into(),
                            name: (*id).into(),
                            alias_target: None,
                            efforts: Vec::new(),
                            default_effort: None,
                            fast: false,
                            thinking: false,
                            default: false,
                            tiers: Vec::new(),
                            controls: Vec::new(),
                        })
                        .collect(),
                )];
                list.remote_providers = list.remote_project.is_some().then(|| vec![kind]);
                cx.notify();
                cx.subscribe(&cx.entity(), move |_, _, picked: &ModelPicked, _| {
                    output.borrow_mut().push((picked.0.id(), picked.1.clone()))
                })
            })
            .unwrap();
        (window, picks, events)
    }
    /// Debug selectors are `'static`; leaking a few test strings is fine.
    fn star(ix: usize) -> &'static str {
        Box::leak(format!("model-star-{ix}").into_boxed_str())
    }
    fn click_star(visual: &mut gpui::VisualTestContext, ix: usize) {
        visual.refresh().unwrap();
        let bounds = visual
            .debug_bounds(star(ix))
            .unwrap_or_else(|| panic!("{} is rendered", star(ix)));
        visual.simulate_click(bounds.center(), Default::default());
        visual.refresh().unwrap();
    }
    fn favorites(cx: &gpui::App) -> Vec<(String, Option<String>)> {
        cx.global::<crate::settings::Preferences>()
            .favorite_models
            .iter()
            .map(|choice| (choice.provider.clone(), choice.model.clone()))
            .collect()
    }

    #[test]
    fn favorite_star_names_say_what_the_click_does() {
        assert_eq!(favorite_label(false, "Fast"), "Add Fast to favorites");
        assert_eq!(favorite_label(true, "Fast"), "Remove Fast from favorites");
    }

    #[gpui::test]
    fn star_toggles_a_favorite_without_picking_the_row(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let (window, picks, _events) =
            rendered_picker(cx, Kind::Codex, "/work", &["example-model"]);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        // Default (0) and the catalog's model (1) both get a star.
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("model-star-0").is_some());
        click_star(visual, 1);
        visual.update(|_, cx| {
            assert_eq!(
                favorites(cx),
                vec![("codex".into(), Some("example-model".into()))]
            )
        });
        assert!(picks.borrow().is_empty(), "the star never picks the row");
        window
            .update(visual, |list, _, cx| {
                assert_eq!(list.current, None);
                assert!(list.favorite(Kind::Codex, Some("example-model"), cx));
                assert!(
                    !cx.global::<crate::settings::Preferences>()
                        .recent_models
                        .iter()
                        .any(|c| c.model.is_some())
                );
                // The Favorites tab now lists it.
                list.tab = ModelTab::Favorites;
                let entries = list.entries(cx);
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].id.as_deref(), Some("example-model"));
                assert_eq!(entries[0].kind, Kind::Codex);
                cx.notify();
            })
            .unwrap();
        // Un-starring from the Favorites tab removes it again.
        click_star(visual, 0);
        visual.update(|_, cx| assert!(favorites(cx).is_empty()));
        assert!(picks.borrow().is_empty());
        window
            .update(visual, |list, _, cx| assert!(list.entries(cx).is_empty()))
            .unwrap();
    }

    #[gpui::test]
    fn picking_the_option_still_picks_and_leaves_favorites_alone(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let (window, picks, _events) =
            rendered_picker(cx, Kind::Codex, "/work", &["example-model"]);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        // The option sits left of its star, so aim at the row's left edge.
        let star = visual.debug_bounds("model-star-1").unwrap();
        visual.simulate_click(
            gpui::point(star.left() - gpui::px(80.), star.center().y),
            Default::default(),
        );
        assert_eq!(
            *picks.borrow(),
            vec![("codex", Some("example-model".to_owned()))]
        );
        visual.update(|_, cx| assert!(favorites(cx).is_empty()));
    }

    #[gpui::test]
    fn filtered_remote_catalog_refresh_keeps_pick_and_clamps_removed_rows(
        cx: &mut gpui::TestAppContext,
    ) {
        let (window, picks, _events) = rendered_picker(
            cx,
            Kind::Codex,
            "remote://env/work",
            &["model-b", "model-c"],
        );
        window
            .update(cx, |list, _, cx| {
                list.search
                    .update(cx, |field, _| field.content = "model-".into());
                list.highlighted = 1;
                for ids in [&["model-a", "model-b", "model-c"][..], &["model-b"], &[]] {
                    let models = ids
                        .iter()
                        .map(|&id| Model {
                            id: id.into(),
                            name: id.into(),
                            ..Default::default()
                        })
                        .collect();
                    list.apply_remote_catalog(
                        catalog::RemoteCatalog {
                            providers: vec![Kind::Codex],
                            models: [(Kind::Codex, models)].into(),
                            ..Default::default()
                        },
                        cx,
                    );
                    list.pick(list.highlighted, cx);
                }
                assert_eq!(list.highlighted, 0);
            })
            .unwrap();
        assert_eq!(
            *picks.borrow(),
            vec![
                ("codex", Some("model-c".into())),
                ("codex", Some("model-b".into()))
            ]
        );
    }

    #[gpui::test]
    fn every_favorite_row_has_a_star(cx: &mut gpui::TestAppContext) {
        let prefs = crate::settings::Preferences {
            favorite_models: vec![
                crate::settings::ModelChoice {
                    provider: "codex".into(),
                    model: Some("example-model".into()),
                },
                crate::settings::ModelChoice {
                    provider: "claude".into(),
                    model: None,
                },
            ],
            ..Default::default()
        };
        cx.update(|cx| cx.set_global(prefs));
        let (window, _picks, _events) = rendered_picker(cx, Kind::Codex, "/work", &[]);
        window
            .update(cx, |list, _, cx| {
                list.tab = ModelTab::Favorites;
                assert_eq!(list.entries(cx).len(), 2);
                cx.notify();
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        assert!(visual.debug_bounds(star(0)).is_some());
        assert!(visual.debug_bounds(star(1)).is_some());
        assert!(visual.debug_bounds(star(2)).is_none());
    }

    #[gpui::test]
    fn remote_prefixed_model_is_favorited_and_picked_by_its_full_id(cx: &mut gpui::TestAppContext) {
        const REMOTE: &str = "hermes:example-vendor:example-model";
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let (window, picks, _events) =
            rendered_picker(cx, Kind::Hermes, "remote://env/home/code", &[REMOTE]);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        // Default (0), then the host's model (1).
        click_star(visual, 1);
        visual.update(|_, cx| {
            assert_eq!(favorites(cx), vec![("hermes".into(), Some(REMOTE.into()))])
        });
        window
            .update(visual, |list, _, cx| {
                list.tab = ModelTab::Favorites;
                let entries = list.entries(cx);
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].kind, Kind::Hermes);
                assert_eq!(entries[0].id.as_deref(), Some(REMOTE));
                assert!(entries[0].enabled);
                list.pick(0, cx);
                cx.notify();
            })
            .unwrap();
        assert_eq!(*picks.borrow(), vec![("hermes", Some(REMOTE.to_owned()))]);
        // Toggling again from the Favorites row removes it.
        click_star(visual, 0);
        visual.update(|_, cx| assert!(favorites(cx).is_empty()));
        window
            .update(visual, |list, _, cx| {
                assert!(list.entries(cx).is_empty());
                assert!(!list.favorite(Kind::Hermes, Some(REMOTE), cx));
            })
            .unwrap();
    }
}

fn search_field<T: 'static>(
    label: &'static str,
    placeholder: &'static str,
    placeholder_alpha: f32,
    cx: &mut Context<T>,
) -> Entity<input::Input> {
    cx.new(|cx| input::Input::field(label, placeholder, content(placeholder_alpha), cx))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModelTab {
    Favorites,
    Harness(Kind),
}

struct ModelEntry {
    preset: Option<String>,
    kind: Kind,
    id: Option<String>,
    name: SharedString,
    enabled: bool,
    description: String,
}

/// The model the next turn uses; `None` is the provider's default.
pub(crate) struct ModelPicked(pub Kind, pub Option<String>);
pub(crate) struct PresetPicked(pub String);

pub(crate) const MAX_FAN_OUT_MODELS: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FanOutTarget {
    pub kind: Kind,
    pub model: Option<String>,
}

pub(crate) struct MultiModelChanged(pub Vec<FanOutTarget>);

/// ModelFlyout: providers down a rail on the left, a search field over the
/// selected provider's models on the right. Switching providers is available
/// between turns.
pub(crate) struct ModelList {
    provider: Kind,
    raw_provider: Option<String>,
    remote_project: Option<String>,
    remote_providers: Option<Vec<Kind>>,
    current: Option<String>,
    current_effort: Option<SharedString>,
    profiles: std::collections::HashMap<Kind, monocode_core::accounts::Profile>,
    catalogs: Vec<(Kind, Vec<Model>)>,
    raw_catalogs: std::collections::HashMap<String, Vec<Model>>,
    errors: Vec<(Kind, String)>,
    loading: Vec<Kind>,
    missing: Vec<Kind>,
    switch_allowed: bool,
    multi_select: bool,
    selected_targets: Vec<FanOutTarget>,
    presets: Option<bool>,
    hidden: Vec<String>,
    /// QuickModelSelector.tsx: providers as tabs above the search and list.
    quick: bool,
    tab: ModelTab,
    highlighted: usize,
    search: Entity<input::Input>,
    _changed: Subscription,
}
impl EventEmitter<ModelPicked> for ModelList {}
impl EventEmitter<PresetPicked> for ModelList {}
impl EventEmitter<MultiModelChanged> for ModelList {}
impl ModelList {
    pub(crate) fn new_for(
        provider: Kind,
        current: Option<String>,
        project: &str,
        profile: monocode_core::accounts::Profile,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut profiles = crate::accounts::get(cx)
            .map(|center| {
                Kind::ALL
                    .into_iter()
                    .map(|kind| (kind, center.read(cx).selected(kind, project)))
                    .collect::<std::collections::HashMap<_, _>>()
            })
            .unwrap_or_default();
        profiles.insert(provider, profile);
        let search = search_field("Search models", "Search models", 0.4, cx);
        let changed = cx.subscribe(&search, |this, _, _: &input::Changed, cx| {
            this.highlighted = this.current_index(cx);
            cx.notify();
        });
        let mut list = Self {
            provider,
            raw_provider: None,
            remote_project: monocode_core::remote::parse_remote_path(project)
                .map(|_| project.to_owned()),
            remote_providers: None,
            current,
            current_effort: None,
            profiles,
            catalogs: Vec::new(),
            raw_catalogs: std::collections::HashMap::new(),
            errors: Vec::new(),
            loading: Vec::new(),
            missing: Vec::new(),
            switch_allowed: true,
            multi_select: false,
            selected_targets: Vec::new(),
            presets: None,
            hidden: Vec::new(),
            quick: false,
            tab: cx
                .try_global::<crate::settings::Preferences>()
                .and_then(|prefs| prefs.model_picker_tab.as_deref())
                .map(|tab| {
                    if tab == "favorites" {
                        ModelTab::Favorites
                    } else {
                        ModelTab::Harness(Kind::parse(tab).unwrap_or(provider))
                    }
                })
                .unwrap_or(ModelTab::Harness(provider)),
            highlighted: 0,
            search,
            _changed: changed,
        };
        let mut should_discover = true;
        let mut silent_refresh = false;
        if let Some(project) = list.remote_project.clone()
            && let Some((catalog, stale)) =
                monocode_core::catalog::cached_full_remote_catalog(&project)
        {
            let has_incomplete = !catalog.errors.is_empty()
                || catalog.providers.iter().any(|kind| {
                    catalog
                        .models
                        .get(kind)
                        .is_none_or(|models| models.is_empty())
                });
            list.apply_remote_catalog(catalog, cx);
            should_discover = false;
            silent_refresh = stale || has_incomplete;
        } else {
            list.highlighted = list.current_index(cx);
        }
        list.probe_installed(cx);
        if should_discover {
            list.discover(
                match list.tab {
                    ModelTab::Harness(kind) => kind,
                    ModelTab::Favorites => provider,
                },
                cx,
            );
        } else if silent_refresh {
            list.refresh_remote_catalog_silent(cx);
        }
        list
    }
    pub(crate) fn hide_providers(mut self, hidden: Vec<String>) -> Self {
        if self.remote_project.is_some() {
            return self;
        }
        if let ModelTab::Harness(kind) = self.tab
            && kind != self.provider
            && hidden.iter().any(|id| id == kind.id())
        {
            self.tab = ModelTab::Favorites;
        }
        self.hidden = hidden;
        self
    }
    pub(crate) fn with_presets(mut self, allowed: Option<bool>) -> Self {
        self.presets = allowed;
        self
    }
    pub(crate) fn with_raw_provider(mut self, provider: impl Into<String>) -> Self {
        let provider = provider.into();
        self.raw_provider = (!provider.trim().is_empty()).then_some(provider);
        self
    }
    pub(crate) fn with_current_effort(mut self, effort: Option<SharedString>) -> Self {
        self.current_effort = effort;
        self
    }
    /// The quick composer's inline selector: providers in a row of tabs,
    /// a favorite star on every model, and no hover-to-switch.
    pub(crate) fn quick(mut self, cx: &mut Context<Self>) -> Self {
        self.quick = true;
        self.search.update(cx, |search, cx| {
            search.set_placeholder("Search models…", cx)
        });
        self
    }
    /// Follow a pick made through this list, keeping it open.
    pub(crate) fn set_current(
        &mut self,
        kind: Kind,
        model: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.provider = kind;
        self.current = model;
        cx.notify();
    }
    /// The live catalog entry behind a choice, once discovery has run.
    pub(crate) fn catalog_model(&self, kind: Kind, id: Option<&str>) -> Option<&Model> {
        let models = &self.catalogs.iter().find(|(k, _)| *k == kind)?.1;
        match id {
            Some(id) => models.iter().find(|m| m.id == id),
            None => models.iter().find(|m| m.default).or(models.first()),
        }
    }
    fn favorite(&self, kind: Kind, id: Option<&str>, cx: &gpui::App) -> bool {
        cx.try_global::<crate::settings::Preferences>()
            .is_some_and(|prefs| {
                prefs
                    .favorite_models
                    .iter()
                    .any(|c| c.provider == kind.id() && c.model.as_deref() == id)
            })
    }
    fn toggle_favorite(&mut self, kind: Kind, id: Option<String>, cx: &mut Context<Self>) {
        if !cx.has_global::<crate::settings::Preferences>() {
            return;
        }
        cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
            let before = prefs.favorite_models.len();
            prefs
                .favorite_models
                .retain(|c| !(c.provider == kind.id() && c.model == id));
            if prefs.favorite_models.len() == before {
                prefs.favorite_models.push(crate::settings::ModelChoice {
                    provider: kind.id().into(),
                    model: id,
                });
            }
        });
        cx.notify();
    }
    pub(crate) fn allow_provider_switch(mut self, allowed: bool) -> Self {
        self.switch_allowed = allowed;
        self
    }
    pub(crate) fn allow_multi_select(mut self, enabled: bool, initial: Vec<FanOutTarget>) -> Self {
        self.multi_select = enabled;
        self.selected_targets.clear();
        if enabled {
            for target in initial {
                if !self.selected_targets.contains(&target) {
                    self.selected_targets.push(target);
                    if self.selected_targets.len() == MAX_FAN_OUT_MODELS {
                        break;
                    }
                }
            }
        }
        self
    }
    /// Like the Tauri picker, hide providers whose CLI isn't installed once the
    /// probe settles. The session's own provider always stays.
    fn probe_installed(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) || self.remote_project.is_some() {
            return;
        }
        let work = cx.background_executor().spawn(async move {
            Kind::ALL
                .into_iter()
                .filter(|kind| monocode_core::provider::resolve(*kind).is_none())
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let missing = work.await;
            let _ = this.update(cx, |this, cx| {
                for kind in missing {
                    if !this.missing.contains(&kind) {
                        this.missing.push(kind);
                    }
                }
                if let ModelTab::Harness(selected) = this.tab
                    && selected != this.provider
                    && this.missing.contains(&selected)
                {
                    this.tab = ModelTab::Harness(this.provider);
                }
                if this.query(cx).is_empty() {
                    this.highlighted = this.current_index(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn apply_remote_catalog(&mut self, catalog: catalog::RemoteCatalog, cx: &gpui::App) {
        let filtered = !self.query(cx).is_empty();
        let previous = filtered
            .then(|| self.entries(cx).into_iter().nth(self.highlighted))
            .flatten();
        self.missing = Kind::ALL
            .into_iter()
            .filter(|kind| !catalog.providers.contains(kind))
            .collect();
        self.remote_providers = Some(catalog.providers);
        self.catalogs = catalog.models.into_iter().collect();
        self.raw_catalogs = catalog.raw_models;
        self.errors = catalog.errors.into_iter().collect();
        if let ModelTab::Harness(selected) = self.tab
            && self.missing.contains(&selected)
            && selected != self.provider
        {
            self.tab = ModelTab::Harness(self.provider);
        }
        self.highlighted = if filtered {
            let entries = self.entries(cx);
            previous
                .and_then(|old| {
                    entries.iter().position(|entry| {
                        entry.kind == old.kind && entry.id == old.id && entry.preset == old.preset
                    })
                })
                .unwrap_or_else(|| self.highlighted.min(entries.len().saturating_sub(1)))
        } else {
            self.current_index(cx)
        };
    }
    fn refresh_remote_catalog_silent(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let Some(project) = self.remote_project.clone() else {
            return;
        };
        let work = cx
            .background_executor()
            .spawn(async move { catalog::remote_catalog(&project) });
        cx.spawn(async move |this, cx| {
            if let Ok(catalog) = work.await {
                let _ = this.update(cx, |this, cx| {
                    this.apply_remote_catalog(catalog, cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }
    fn discover(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if cfg!(test) || self.loading.contains(&kind) {
            return;
        }
        if let Some(project) = self.remote_project.clone() {
            self.loading = Kind::ALL.to_vec();
            let work = cx
                .background_executor()
                .spawn(async move { catalog::remote_catalog(&project) });
            cx.spawn(async move |this, cx| {
                let result = work.await;
                let _ = this.update(cx, |this, cx| {
                    this.loading.clear();
                    match result {
                        Ok(catalog) => this.apply_remote_catalog(catalog, cx),
                        Err(error) => {
                            this.errors = Kind::ALL
                                .into_iter()
                                .map(|kind| (kind, error.clone()))
                                .collect();
                            this.highlighted = this.current_index(cx);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        self.loading.push(kind);
        self.errors.retain(|(k, _)| *k != kind);
        let work = cx.background_executor().spawn({
            let profile = self.profiles.get(&kind).cloned().unwrap_or_default();
            async move {
                let result = catalog::models_for(kind, &profile);
                // Missing is a fact about the binary, not about the message it
                // produced. Resolve on the worker so the UI never probes paths.
                let missing = result.is_err() && provider::resolve(kind).is_none();
                (result, missing)
            }
        });
        cx.spawn(async move |this, cx| {
            let (result, missing) = work.await;
            let _ = this.update(cx, |this, cx| {
                this.loading.retain(|k| *k != kind);
                match result {
                    Ok(models) => {
                        this.catalogs.retain(|(k, _)| *k != kind);
                        this.catalogs.push((kind, models));
                    }
                    Err(error) => this.errors.push((kind, error)),
                }
                this.missing.retain(|k| *k != kind);
                if missing {
                    this.missing.push(kind);
                }
                if this.query(cx).is_empty() {
                    this.highlighted = this.current_index(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(crate) fn search_focus(&self, cx: &gpui::App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
    fn query(&self, cx: &gpui::App) -> String {
        self.search.read(cx).content.to_lowercase()
    }
    fn entries(&self, cx: &gpui::App) -> Vec<ModelEntry> {
        let ModelTab::Harness(kind) = self.tab else {
            let query = self.query(cx);
            let mut entries = Vec::new();
            if let Some(allowed) = self.presets {
                for preset in cx
                    .try_global::<crate::settings::Preferences>()
                    .into_iter()
                    .flat_map(|p| &p.agent_presets)
                {
                    let Ok((kind, _)) = preset.paseo_settings() else {
                        continue;
                    };
                    let description = preset.summary();
                    if !query.is_empty()
                        && !format!("{} {description} {}", preset.name, preset.notes)
                            .to_lowercase()
                            .contains(&query)
                    {
                        continue;
                    }
                    entries.push(ModelEntry {
                        preset: Some(preset.id.clone()),
                        kind,
                        id: Some(format!("{}:{}", kind.id(), preset.model)),
                        name: preset.name.clone().into(),
                        enabled: allowed && self.enabled(kind),
                        description,
                    });
                }
            }
            entries.extend(
                cx.try_global::<crate::settings::Preferences>()
                    .into_iter()
                    .flat_map(|prefs| &prefs.favorite_models)
                    .filter_map(|choice| {
                        let kind = Kind::parse(&choice.provider)?;
                        if kind != self.provider && self.hidden.iter().any(|id| id == kind.id()) {
                            return None;
                        }
                        let name: SharedString = format!(
                            "{} · {}",
                            kind.label(),
                            self.saved_model_name(kind, choice.model.as_deref(), cx)
                        )
                        .into();
                        if !query.is_empty() && !name.to_lowercase().contains(&query) {
                            return None;
                        }
                        Some(ModelEntry {
                            preset: None,
                            kind,
                            id: choice.model.clone(),
                            name,
                            enabled: self.enabled(kind),
                            description: String::new(),
                        })
                    }),
            );
            return entries;
        };
        let enabled = self.enabled(kind);
        if kind == self.provider
            && let Some(raw_provider) = self.raw_provider.as_deref()
            && raw_provider != kind.id()
            && let Some(raw_models) = self.raw_catalogs.get(raw_provider).filter(|m| !m.is_empty())
        {
            let mut entries: Vec<_> = raw_models
                .iter()
                .map(|model| ModelEntry {
                    preset: None,
                    kind,
                    id: Some(model.id.clone()),
                    name: model_display_name(kind, &model.id, &model.name),
                    enabled,
                    description: String::new(),
                })
                .collect();
            if let Some(id) = &self.current
                && !entries.iter().any(|entry| entry.id.as_ref() == Some(id))
            {
                entries.push(ModelEntry {
                    preset: None,
                    kind,
                    id: Some(id.clone()),
                    name: model_name(kind, Some(id)),
                    enabled,
                    description: String::new(),
                });
            }
            let query = self.query(cx);
            return entries
                .into_iter()
                .filter(|entry| {
                    query.is_empty()
                        || format!(
                            "{} {} {} {}",
                            entry.name,
                            entry.id.as_deref().unwrap_or(""),
                            raw_provider,
                            kind.label()
                        )
                        .to_lowercase()
                        .contains(&query)
                })
                .collect();
        }
        if let Some(agent) = cx
            .try_global::<crate::settings::Preferences>()
            .and_then(|prefs| prefs.configured_models.get(kind.id()))
            && self.remote_project.is_none()
        {
            let mut entries: Vec<_> = agent
                .models
                .iter()
                .map(|model| ModelEntry {
                    preset: None,
                    kind,
                    id: Some(model.id.clone()),
                    name: model.label.clone().into(),
                    description: model.description.clone(),
                    enabled,
                })
                .collect();
            if kind == self.provider && !entries.iter().any(|entry| entry.id == self.current) {
                entries.push(ModelEntry {
                    preset: None,
                    kind,
                    id: self.current.clone(),
                    name: self.saved_model_name(kind, self.current.as_deref(), cx),
                    description: "Current model (outside configured catalog)".into(),
                    enabled,
                });
            }
            let query = self.query(cx);
            return entries
                .into_iter()
                .filter(|entry| {
                    query.is_empty()
                        || format!(
                            "{} {} {} {}",
                            entry.name,
                            entry.description,
                            entry.id.as_deref().unwrap_or(""),
                            agent.label
                        )
                        .to_lowercase()
                        .contains(&query)
                })
                .collect();
        }
        let mut entries = vec![ModelEntry {
            preset: None,
            kind,
            id: None,
            name: "Default".into(),
            enabled,
            description: String::new(),
        }];
        if let Some(prefs) = cx.try_global::<crate::settings::Preferences>() {
            for choice in &prefs.recent_models {
                if choice.provider == kind.id()
                    && choice.model.is_some()
                    && !entries.iter().any(|entry| entry.id == choice.model)
                {
                    entries.push(ModelEntry {
                        preset: None,
                        kind,
                        id: choice.model.clone(),
                        name: self.saved_model_name(kind, choice.model.as_deref(), cx),
                        enabled,
                        description: String::new(),
                    });
                }
            }
        }
        if let Some((_, catalog)) = self.catalogs.iter().find(|(k, _)| *k == kind) {
            let additional: Vec<_> = catalog
                .iter()
                .filter(|model| {
                    model.id != "default"
                        && !entries
                            .iter()
                            .any(|entry| entry.id.as_deref() == Some(model.id.as_str()))
                })
                .map(|model| ModelEntry {
                    preset: None,
                    kind,
                    id: Some(model.id.clone()),
                    name: model_display_name(kind, &model.id, &model.name),
                    enabled,
                    description: String::new(),
                })
                .collect();
            entries.extend(additional);
        } else if kind == Kind::Claude && self.remote_project.is_none() {
            // Stable CLI aliases remain usable while discovery is loading.
            let additional: Vec<_> = [("sonnet", "Sonnet"), ("opus", "Opus"), ("haiku", "Haiku")]
                .into_iter()
                .filter(|(id, _)| !entries.iter().any(|entry| entry.id.as_deref() == Some(*id)))
                .map(|(id, name)| ModelEntry {
                    preset: None,
                    kind,
                    id: Some(id.into()),
                    name: name.into(),
                    enabled,
                    description: String::new(),
                })
                .collect();
            entries.extend(additional);
        }
        // An override from the environment that the catalog doesn't name.
        if kind == self.provider
            && let Some(id) = &self.current
            && !entries.iter().any(|e| e.id.as_ref() == Some(id))
        {
            entries.push(ModelEntry {
                preset: None,
                kind,
                id: Some(id.clone()),
                name: model_name(kind, Some(id)),
                enabled,
                description: String::new(),
            });
        }
        let query = self.query(cx);
        entries
            .into_iter()
            .filter(|e| {
                query.is_empty()
                    || format!("{} {}", e.name, kind.label())
                        .to_lowercase()
                        .contains(&query)
            })
            .collect()
    }
    fn enabled(&self, kind: Kind) -> bool {
        let custom_session_provider = kind == self.provider
            && self.raw_provider.as_deref().is_some_and(|raw| {
                raw != kind.id()
                    && self
                        .raw_catalogs
                        .get(raw)
                        .is_some_and(|models| !models.is_empty())
            });
        (kind == self.provider || self.switch_allowed)
            && (custom_session_provider
                || (!self.missing.contains(&kind)
                    && (self.remote_project.is_none()
                        || self
                            .remote_providers
                            .as_ref()
                            .is_some_and(|providers| providers.contains(&kind)))))
    }
    fn saved_model_name(&self, kind: Kind, id: Option<&str>, cx: &gpui::App) -> SharedString {
        if let Some(model_id) = id {
            if let Some(raw_provider) = self.raw_provider.as_deref()
                && let Some(model) = self
                    .raw_catalogs
                    .get(raw_provider)
                    .and_then(|models| models.iter().find(|m| m.id == model_id))
            {
                return model_display_name(kind, &model.id, &model.name);
            }
            if let Some(model) = self
                .raw_catalogs
                .values()
                .flat_map(|models| models.iter())
                .find(|m| m.id == model_id)
            {
                return model_display_name(kind, &model.id, &model.name);
            }
        }
        if let Some(name) = cx
            .try_global::<crate::settings::Preferences>()
            .and_then(|prefs| prefs.configured_model_name(kind.id(), id))
        {
            return name.to_owned().into();
        }
        self.catalogs
            .iter()
            .find(|(provider, _)| *provider == kind)
            .and_then(|(_, models)| models.iter().find(|model| Some(model.id.as_str()) == id))
            .map(|model| model_display_name(kind, &model.id, &model.name))
            .unwrap_or_else(|| model_name(kind, id))
    }
    fn visible_providers(&self) -> Vec<Kind> {
        Kind::ALL
            .into_iter()
            .filter(|kind| {
                if self.remote_project.is_some() {
                    *kind == self.provider
                        || self
                            .remote_providers
                            .as_ref()
                            .is_some_and(|providers| providers.contains(kind))
                } else {
                    *kind == self.provider
                        || (!self.hidden.iter().any(|id| id == kind.id())
                            && !self.missing.contains(kind))
                }
            })
            .collect()
    }
    fn provider_rail_height(&self) -> f32 {
        // Favorites star + every visible provider button (32px each, 4px gap, 12px vertical padding).
        let tabs = 1 + self.visible_providers().len();
        12. + tabs as f32 * 32. + tabs.saturating_sub(1) as f32 * 4.
    }
    pub(crate) fn preferred_height(&self, cx: &gpui::App) -> f32 {
        if self.presets.is_none() {
            return 442.;
        }
        let max_catalog_rows = self
            .visible_providers()
            .into_iter()
            .map(|kind| {
                self.catalogs
                    .iter()
                    .find(|(k, _)| *k == kind)
                    .map_or(1, |(_, models)| models.len() + 1)
            })
            .max()
            .unwrap_or(0);
        let rows = self.entries(cx).len().max(max_catalog_rows);
        let banner = if self.current.is_some() { 64. } else { 0. };
        let list_height = 64. + banner + rows as f32 * 48.;
        let rail_height = self.provider_rail_height();
        list_height.max(rail_height).clamp(112., 440.)
    }
    fn current_index(&self, cx: &gpui::App) -> usize {
        self.entries(cx)
            .iter()
            .position(|entry| {
                entry.preset.is_none() && entry.kind == self.provider && entry.id == self.current
            })
            .unwrap_or(0)
    }
    fn select_tab(&mut self, tab: ModelTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        if cx.has_global::<crate::settings::Preferences>() {
            cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
                prefs.model_picker_tab = Some(
                    match tab {
                        ModelTab::Favorites => "favorites",
                        ModelTab::Harness(kind) => kind.id(),
                    }
                    .into(),
                );
            });
        }
        if let ModelTab::Harness(kind) = tab
            && !self.catalogs.iter().any(|(k, _)| *k == kind)
            && !self.errors.iter().any(|(k, _)| *k == kind)
            && !self.missing.contains(&kind)
        {
            self.discover(kind, cx);
        }
        self.search.update(cx, |search, cx| {
            search.take(cx);
        });
        self.highlighted = self.current_index(cx);
        window.focus(&self.search.focus_handle(cx), cx);
        cx.notify();
    }
    fn step(&mut self, direction: isize, cx: &mut Context<Self>) {
        let count = self.entries(cx).len();
        if count > 0 {
            self.highlighted =
                (self.highlighted as isize + direction).clamp(0, count as isize - 1) as usize;
            cx.notify();
        }
    }
    fn pick(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(entry) = self.entries(cx).into_iter().nth(ix)
            && entry.enabled
        {
            if let Some(id) = entry.preset {
                cx.emit(PresetPicked(id));
            } else {
                remember_model(entry.kind, entry.id.clone(), cx);
                cx.emit(ModelPicked(entry.kind, entry.id));
            }
        }
    }
    fn click_model(&mut self, ix: usize, event: &ClickEvent, cx: &mut Context<Self>) {
        if self.multi_select
            && event.modifiers().shift
            && let Some(entry) = self.entries(cx).into_iter().nth(ix)
            && entry.enabled
            && entry.preset.is_none()
        {
            let target = FanOutTarget {
                kind: entry.kind,
                model: entry.id,
            };
            if self.selected_targets.is_empty() {
                let current = FanOutTarget {
                    kind: self.provider,
                    model: self.current.clone(),
                };
                if current != target {
                    self.selected_targets.push(current);
                }
            }
            if let Some(index) = self.selected_targets.iter().position(|old| old == &target) {
                self.selected_targets.remove(index);
            } else if self.selected_targets.len() < MAX_FAN_OUT_MODELS {
                self.selected_targets.push(target);
            }
            self.emit_multi_model_changed(cx);
        } else {
            self.pick(ix, cx);
        }
    }
    fn emit_multi_model_changed(&self, cx: &mut Context<Self>) {
        cx.emit(MultiModelChanged(self.selected_targets.clone()));
        cx.notify();
    }
    fn selection_badge(&self, entry: &ModelEntry) -> Option<gpui::Div> {
        if !self.multi_select || entry.preset.is_some() {
            return None;
        }
        let order = self
            .selected_targets
            .iter()
            .position(|target| target.kind == entry.kind && target.model == entry.id)?
            + 1;
        Some(
            div()
                .debug_selector(move || format!("model-selection-{order}"))
                .flex_shrink_0()
                .px_1()
                .rounded(px(4.))
                .bg(content(0.12))
                .text_size(px(10.))
                .text_color(content(0.8))
                .child(order.to_string()),
        )
    }
    fn current_model_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let current_id = self
            .current
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())?;
        let display_name = self.saved_model_name(self.provider, Some(current_id), cx);
        let provider_label: SharedString = self
            .raw_provider
            .as_deref()
            .filter(|raw| !raw.is_empty() && *raw != self.provider.id())
            .map(|raw| raw.to_owned().into())
            .unwrap_or_else(|| self.provider.label().into());
        let show_raw = current_id != display_name.as_ref();
        let target_tab = ModelTab::Harness(self.provider);
        let on_favorites = matches!(self.tab, ModelTab::Favorites);
        let effort = self.current_effort.clone();
        Some(
            div()
                .id("model-current-banner")
                .debug_selector(|| "model-current-banner".into())
                .flex_shrink_0()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(content(0.07))
                .bg(content(0.03))
                .when(on_favorites, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(content(0.06)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.select_tab(target_tab, window, cx);
                        }))
                })
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(10.))
                        .text_color(content(0.5))
                        .child(provider_icon(self.provider.id(), 12.))
                        .child(crate::i18n::t("Current model"))
                        .child("·")
                        .child(provider_label)
                        .when_some(effort, |d, effort| d.child("·").child(effort)),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(content(0.95))
                        .child(display_name),
                )
                .when(show_raw, |d| {
                    d.child(
                        div()
                            .text_size(px(10.))
                            .line_height(px(14.))
                            .text_color(content(0.5))
                            .child(current_id.to_owned()),
                    )
                })
                .into_any_element(),
        )
    }
    fn multi_select_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.selected_targets.len();
        let hint = if count >= 2 {
            crate::i18n::t("Comparing {count}/4 models · Click Done or Esc")
                .replace("{count}", &count.to_string())
        } else {
            crate::i18n::t("Shift+click to compare up to 4 models")
        };
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .border_t_1()
            .border_color(content(0.07))
            .text_size(px(11.))
            .text_color(content(0.55))
            .child(div().flex_1().child(hint))
            .when(count > 0, |d| {
                d.child(
                    div()
                        .id("model-selection-clear")
                        .debug_selector(|| "model-selection-clear".into())
                        .role(Role::Button)
                        .cursor_pointer()
                        .rounded(px(4.))
                        .px_1()
                        .hover(|style| style.bg(content(0.08)).text_color(content(1.)))
                        .child(crate::i18n::t("Clear"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.selected_targets.clear();
                            this.emit_multi_model_changed(cx);
                        })),
                )
            })
    }
    #[cfg(test)]
    pub(crate) fn test_pick_preset(&mut self, id: &str, cx: &mut Context<Self>) {
        self.tab = ModelTab::Favorites;
        self.remote_providers = Some(Kind::ALL.to_vec());
        let ix = self
            .entries(cx)
            .iter()
            .position(|entry| entry.preset.as_deref() == Some(id))
            .expect("saved preset in Favorites");
        self.pick(ix, cx);
    }
    #[cfg(test)]
    pub(crate) fn show_favorites(&mut self, cx: &mut Context<Self>) {
        self.remote_providers = Some(Kind::ALL.to_vec());
        self.tab = ModelTab::Favorites;
        self.highlighted = self.current_index(cx);
        cx.notify();
    }
    fn tab(&self, tab: ModelTab, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.tab == tab;
        let (id, label): (&'static str, SharedString) = match tab {
            ModelTab::Favorites => ("model-tab-favorites", "Favorites".into()),
            ModelTab::Harness(kind) => (
                if kind == Kind::Claude {
                    "model-tab-claude"
                } else if kind == Kind::Codex {
                    "model-tab-codex"
                } else {
                    kind.id()
                },
                cx.try_global::<crate::settings::Preferences>()
                    .and_then(|prefs| prefs.configured_models.get(kind.id()))
                    .map(|agent| agent.label.clone().into())
                    .unwrap_or_else(|| kind.label().into()),
            ),
        };
        div()
            .id(id)
            .debug_selector(|| id.to_owned())
            .role(Role::Tab)
            .aria_label(crate::i18n::t(&label))
            .aria_selected(selected)
            .group(id)
            .cursor_pointer()
            .flex_shrink_0()
            .size(px(32.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .when(selected, |d| d.bg(content(0.12)))
            .when(!selected, |d| d.hover(|s| s.bg(content(0.08))))
            .child(match tab {
                ModelTab::Favorites => icon(if selected { "star-filled" } else { "star" }, 16.)
                    .text_color(content(if selected { 1. } else { 0.45 }))
                    .group_hover(id, |s| s.text_color(content(1.)))
                    .into_any_element(),
                ModelTab::Harness(kind) => provider_icon(kind.id(), 16.).into_any_element(),
            })
            // Hovering an unselected provider selects it, as in the rail.
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                if *hovered && !this.quick {
                    this.select_tab(tab, window, cx);
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| this.select_tab(tab, window, cx)))
            .into_any()
    }
}
impl Render for ModelList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.quick {
            return self.render_quick(cx);
        }
        let entries = self.entries(cx);
        let kind = match self.tab {
            ModelTab::Harness(kind) => Some(kind),
            _ => None,
        };
        let loading = kind.is_some_and(|kind| self.loading.contains(&kind));
        let error = kind.and_then(|kind| {
            self.errors
                .iter()
                .find(|(k, _)| *k == kind)
                .map(|(_, error)| error.clone())
        });
        let empty = match (self.tab, self.query(cx).is_empty()) {
            (ModelTab::Favorites, true) if entries.is_empty() => Some("No favorite models"),
            _ if entries.is_empty() => Some("No matching models"),
            _ => None,
        };
        let rows: Vec<AnyElement> = entries
            .into_iter()
            .enumerate()
            .map(|(ix, entry)| {
                let highlighted = self.highlighted == ix && entry.enabled;
                let current = entry.preset.is_none() && entry.kind == self.provider && entry.id == self.current;
                let badge = self.selection_badge(&entry);
                let selected = badge.is_some() || (self.selected_targets.is_empty() && current);
                // Presets are not (provider, model) choices, so they can't be starred.
                let star = entry.preset.is_none().then(|| {
                    (self.favorite(entry.kind, entry.id.as_deref(), cx), entry.kind, entry.id.clone())
                });
                let row_group: SharedString = format!("model-row-{ix}").into();
                div()
                    .id(("model-row", ix))
                    .group(row_group.clone())
                    .flex_shrink_0()
                    .min_h(px(32.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .text_size(px(13.))
                    .text_color(content(if entry.enabled { 1. } else { 0.3 }))
                    .when(highlighted, |d| d.bg(content(0.1)))
                    .when(!highlighted && entry.enabled, |d| {
                        d.hover(|s| s.bg(content(0.05)))
                    })
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.highlighted = ix;
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .id(("model-option", ix))
                            .debug_selector(move || format!("model-option-{ix}"))
                            .role(Role::ListBoxOption)
                            .aria_label(entry.name.clone())
                            .aria_description(entry.description.clone())
                            .aria_selected(selected)
                            .when(!entry.enabled, |d| {
                                d.aria_description(if self.missing.contains(&entry.kind) {
                                    if self.remote_project.is_some() { "This provider is not installed on the connected machine. Install it there, then retry model discovery" } else { "This provider is not installed. Install it, then retry model discovery" }
                                } else {
                                    "Wait for the current turn to finish before switching providers"
                                })
                            })
                            .cursor_pointer()
                            .flex_1()
                            .min_w_0()
                            .min_h(px(32.))
                            .py_1()
                            .px_1()
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .px(px(6.))
                                    .flex().flex_col()
                                    .child(div().truncate().child(entry.name.clone()))
                                    .when(!entry.description.is_empty(), |d| d.child(div()
                                        .text_size(px(10.)).text_color(content(0.5))
                                        .child(entry.description))),
                            )
                            .when_some(badge, |d, badge| d.child(badge))
                            .on_click(cx.listener(move |this, event, _, cx| {
                                this.click_model(ix, event, cx)
                            })),
                    )
                    .when_some(star, |d, (starred, star_kind, star_id)| {
                        d.child(
                            div()
                                .id(("model-star", ix))
                                .debug_selector(move || format!("model-star-{ix}"))
                                .role(Role::Button)
                                .aria_label(favorite_label(starred, &entry.name))
                                .cursor_pointer()
                                .size(px(24.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                // Revealed by hovering the row until it is a favorite.
                                .when(!starred, |d| {
                                    d.opacity(0.)
                                        .group_hover(row_group.clone(), |s| s.opacity(1.))
                                })
                                .child(
                                    icon(if starred { "star-filled" } else { "star" }, 14.)
                                        .text_color(content(if starred { 0.6 } else { 0.35 })),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_favorite(star_kind, star_id.clone(), cx)
                                })),
                        )
                    })
                    .when(current, |d| {
                        d.child(
                            div()
                                .size(px(24.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon("check-2", 14.).text_color(content(0.55))),
                        )
                    })
                    .into_any()
            })
            .collect();
        div()
            .id("model-flyout")
            .role(Role::Dialog)
            .aria_label("Models")
            .size_full()
            .when(self.presets.is_some(), |d| {
                d.h(px(self.preferred_height(cx).min(
                    (window.viewport_size().height.as_f32() - 80.).max(80.),
                )))
            })
            .min_h_0()
            .flex()
            .capture_action(cx.listener(|this, _: &input::Up, _, cx| {
                this.step(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Down, _, cx| {
                this.step(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Submit, _, cx| {
                this.pick(this.highlighted, cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .id("model-providers")
                    .role(Role::TabList)
                    .aria_label("Providers")
                    .w(px(44.))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .items_center()
                    .gap_1()
                    .p(px(6.))
                    .border_r_1()
                    .border_color(content(0.07))
                    .child(self.tab(ModelTab::Favorites, cx))
                    .children(
                        self.visible_providers()
                            .into_iter()
                            .map(|kind| self.tab(ModelTab::Harness(kind), cx)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py(px(10.))
                            .border_b_1()
                            .border_color(content(0.07))
                            .text_color(content(1.))
                            .child(icon("search", 14.).text_color(content(0.5)))
                            .child(div().flex_1().min_w_0().child(self.search.clone())),
                    )
                    .children(self.current_model_banner(cx))
                    .child(
                        div()
                            .id("model-list")
                            .role(Role::ListBox)
                            .aria_label("Models")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_1()
                            .flex()
                            .flex_col()
                            .when_some(empty, |d, text| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_3()
                                        .text_size(px(12.))
                                        .text_color(content(0.5))
                                        .child(text),
                                )
                            })
                            .children(rows)
                            .when(loading, |d| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_2()
                                        .text_size(px(12.))
                                        .text_color(content(0.5))
                                        .child(crate::i18n::t("Loading models…")),
                                )
                            })
                            .when_some(error, |d, error| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_2()
                                        .text_size(px(12.))
                                        .text_color(content(0.5))
                                        .child(error)
                                        .child(
                                            div()
                                                .id("retry-models")
                                                .role(Role::Button)
                                                .aria_label("Retry model discovery")
                                                .py_2()
                                                .child(crate::i18n::t("Retry"))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(kind) = kind {
                                                        this.discover(kind, cx);
                                                        cx.notify();
                                                    }
                                                })),
                                        ),
                                )
                            }),
                    )
                    .when(self.multi_select, |d| d.child(self.multi_select_footer(cx))),
            )
            .into_any_element()
    }
}
impl ModelList {
    fn render_quick(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let entries = self.entries(cx);
        let kind = match self.tab {
            ModelTab::Harness(kind) => Some(kind),
            _ => None,
        };
        let loading = kind.is_some_and(|kind| self.loading.contains(&kind));
        let query = !self.query(cx).is_empty();
        let empty = entries.is_empty().then(|| {
            if query {
                "No matching models"
            } else if kind.is_none() {
                "No favorite models"
            } else if loading {
                "Loading models…"
            } else {
                "No models"
            }
        });
        let favorites = kind.is_none();
        let rows: Vec<AnyElement> = entries
            .into_iter()
            .enumerate()
            .map(|(ix, entry)| {
                let highlighted = self.highlighted == ix;
                let current = entry.kind == self.provider && entry.id == self.current;
                let badge = self.selection_badge(&entry);
                let selected = badge.is_some() || (self.selected_targets.is_empty() && current);
                let starred = self.favorite(entry.kind, entry.id.as_deref(), cx);
                let (star_kind, star_id) = (entry.kind, entry.id.clone());
                div()
                    .id(("quick-model", ix))
                    .group("quick-model-row")
                    .flex_shrink_0()
                    .h(px(32.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .when(highlighted, |d| d.bg(content(0.1)))
                    .when(!highlighted, |d| d.hover(|s| s.bg(content(0.06))))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.highlighted = ix;
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .id(("quick-model-option", ix))
                            .debug_selector(move || format!("model-option-{ix}"))
                            .role(Role::ListBoxOption)
                            .aria_label(entry.name.clone())
                            .aria_selected(selected)
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .px_2()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(px(13.))
                            .text_color(content(1.))
                            .when(!entry.enabled, |d| d.opacity(0.35))
                            .when(entry.enabled, |d| d.cursor_pointer())
                            .when(favorites, |d| d.child(provider_icon(entry.kind.id(), 14.)))
                            .child(div().min_w_0().truncate().child(entry.name.clone()))
                            .when_some(badge, |d, badge| d.child(badge))
                            .when(current, |d| {
                                d.child(icon("check-2", 14.).ml_auto().text_color(accent_color()))
                            })
                            .on_click(cx.listener(move |this, event, _, cx| {
                                this.click_model(ix, event, cx)
                            })),
                    )
                    .child(
                        div()
                            .id(("quick-model-star", ix))
                            .role(Role::Button)
                            .aria_label(favorite_label(starred, &entry.name))
                            .group("quick-model-star")
                            .cursor_pointer()
                            .size(px(32.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                icon(if starred { "star-filled" } else { "star" }, 14.)
                                    .text_color(content(0.35))
                                    .group_hover("quick-model-star", |s| s.text_color(content(1.))),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_favorite(star_kind, star_id.clone(), cx)
                            })),
                    )
                    .into_any_element()
            })
            .collect();
        let tabs: Vec<ModelTab> = std::iter::once(ModelTab::Favorites)
            .chain(
                Kind::ALL
                    .into_iter()
                    .filter(|kind| {
                        *kind == self.provider
                            || (!self.hidden.iter().any(|id| id == kind.id())
                                && !self.missing.contains(kind))
                    })
                    .map(ModelTab::Harness),
            )
            .collect();
        div()
            .id("quick-model-selector")
            .role(Role::Group)
            .aria_label("Model selector")
            .w_full()
            .flex()
            .flex_col()
            .capture_action(cx.listener(|this, _: &input::Up, _, cx| {
                this.step(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Down, _, cx| {
                this.step(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Submit, _, cx| {
                this.pick(this.highlighted, cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .id("quick-model-providers")
                    .role(Role::TabList)
                    .aria_label("Providers")
                    .h(px(44.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .border_b_1()
                    .border_color(content(0.08))
                    .children(tabs.into_iter().map(|tab| {
                        let selected = self.tab == tab;
                        let id: SharedString = match tab {
                            ModelTab::Favorites => "quick-tab-favorites".into(),
                            ModelTab::Harness(kind) => format!("quick-tab-{}", kind.id()).into(),
                        };
                        let label = match tab {
                            ModelTab::Favorites => "Favorites",
                            ModelTab::Harness(kind) => kind.label(),
                        };
                        div()
                            .id(id.clone())
                            .debug_selector(|| id.to_string())
                            .role(Role::Tab)
                            .aria_label(crate::i18n::t(label))
                            .aria_selected(selected)
                            .group(id.clone())
                            .cursor_pointer()
                            .flex_1()
                            .min_w_0()
                            .h(px(32.))
                            .rounded(px(8.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(selected, |d| d.bg(content(0.1)))
                            .when(!selected, |d| {
                                d.opacity(0.4).hover(|s| s.opacity(1.).bg(content(0.06)))
                            })
                            .child(match tab {
                                ModelTab::Favorites => {
                                    icon(if selected { "star-filled" } else { "star" }, 16.)
                                        .text_color(content(1.))
                                        .into_any_element()
                                }
                                ModelTab::Harness(kind) => {
                                    provider_icon(kind.id(), 16.).into_any_element()
                                }
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_tab(tab, window, cx)
                            }))
                    })),
            )
            .child(
                div()
                    .h(px(40.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .border_b_1()
                    .border_color(content(0.08))
                    .text_size(px(13.))
                    .text_color(content(1.))
                    .child(icon("search", 14.).text_color(content(0.4)))
                    .child(div().flex_1().min_w_0().child(self.search.clone())),
            )
            .child(
                div()
                    .id("quick-model-list")
                    .role(Role::ListBox)
                    .aria_label("Models")
                    .h(px(240.))
                    .flex_shrink_0()
                    .overflow_y_scroll()
                    .p_2()
                    .flex()
                    .flex_col()
                    .when_some(empty, |d, text| {
                        d.child(
                            div()
                                .px_2()
                                .py_6()
                                .flex()
                                .justify_center()
                                .text_size(px(12.))
                                .text_color(content(0.45))
                                .child(text),
                        )
                    })
                    .children(rows),
            )
            .when(self.multi_select, |d| d.child(self.multi_select_footer(cx)))
            .into_any_element()
    }
}

pub(crate) enum ProjectPicked {
    Project(String),
    Mono(String),
    New,
    Remote,
}

pub(crate) struct PickerMono {
    pub id: String,
    pub name: String,
    pub mascot: String,
    pub color: u32,
}

/// ProjectPickerPopover: a search field over the projects, the current one
/// first and checked, and "New project" at the foot.
pub(crate) struct ProjectPicker {
    appearance:
        std::collections::HashMap<String, monocode_core::project_appearance::ProjectAppearance>,
    projects: Vec<String>,
    monos: Vec<PickerMono>,
    active_mono: Option<String>,
    current: String,
    active: usize,
    allow_remote: bool,
    available: Option<Vec<String>>,
    adding: bool,
    search: Entity<input::Input>,
    _changed: Subscription,
}
impl EventEmitter<ProjectPicked> for ProjectPicker {}
impl ProjectPicker {
    pub(crate) fn new(projects: &[String], current: &str, cx: &mut Context<Self>) -> Self {
        let search = search_field("Search projects", "Search projects...", 0.35, cx);
        let changed = cx.subscribe(&search, |this, _, _: &input::Changed, cx| {
            this.active = 0;
            cx.notify();
        });
        let mut projects: Vec<String> = projects.to_vec();
        if let Some(ix) = projects.iter().position(|p| p == current) {
            let first = projects.remove(ix);
            projects.insert(0, first);
        }
        Self {
            appearance: Default::default(),
            projects,
            monos: Vec::new(),
            active_mono: None,
            current: current.into(),
            active: 0,
            allow_remote: false,
            available: None,
            adding: false,
            search,
            _changed: changed,
        }
    }
    pub(crate) fn search_focus(&self, cx: &gpui::App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
    pub(crate) fn available_projects(mut self, paths: Option<Vec<String>>) -> Self {
        self.available = paths;
        self
    }
    pub(crate) fn allow_remote(mut self) -> Self {
        self.allow_remote = true;
        self
    }
    pub(crate) fn appearance(
        mut self,
        appearance: std::collections::HashMap<
            String,
            monocode_core::project_appearance::ProjectAppearance,
        >,
    ) -> Self {
        self.appearance = appearance;
        self
    }
    pub(crate) fn monos(
        mut self,
        monos: Vec<PickerMono>,
        active: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        self.active_mono = active.filter(|id| monos.iter().any(|mono| &mono.id == id));
        if !monos.is_empty() {
            self.search.update(cx, |search, cx| {
                search.set_placeholder("Search monos and projects...", cx)
            });
        }
        self.monos = monos;
        self
    }
    fn matching_monos(&self, cx: &gpui::App) -> Vec<&PickerMono> {
        let query = self.search.read(cx).content.trim().to_lowercase();
        self.monos
            .iter()
            .filter(|mono| mono.name.to_lowercase().contains(&query))
            .collect()
    }
    fn label(&self, path: &str) -> String {
        self.appearance
            .get(path)
            .map_or_else(|| project_name(path), |a| a.label(path))
    }
    fn matches(&self, cx: &gpui::App) -> Vec<String> {
        let query = self.search.read(cx).content.to_lowercase();
        let projects = if self.adding {
            self.available.as_ref().unwrap_or(&self.projects)
        } else {
            &self.projects
        };
        projects
            .iter()
            .filter(|path| !self.adding || !self.projects.contains(path))
            .filter(|path| {
                query.is_empty()
                    || format!("{}\n{}", self.label(path), path)
                        .to_lowercase()
                        .contains(&query)
            })
            .cloned()
            .collect()
    }
    fn step(&mut self, direction: isize, cx: &mut Context<Self>) {
        let count = self.matching_monos(cx).len() + self.matches(cx).len();
        if count > 0 {
            self.active = (self.active as isize + direction).clamp(0, count as isize - 1) as usize;
            cx.notify();
        }
    }
    fn pick(&mut self, ix: usize, cx: &mut Context<Self>) {
        let monos = self.matching_monos(cx);
        if let Some(mono) = monos.get(ix) {
            cx.emit(ProjectPicked::Mono(mono.id.clone()));
        } else if let Some(path) = self
            .matches(cx)
            .into_iter()
            .nth(ix.saturating_sub(monos.len()))
        {
            cx.emit(ProjectPicked::Project(path));
        }
    }
}
/// `prettyParent`: the folder holding a project, with the home folder as `~`.
pub(crate) fn pretty_parent(path: &str) -> String {
    let parent = std::path::Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && parent.starts_with(&home) => {
            format!("~{}", &parent[home.len()..])
        }
        _ => parent,
    }
}
impl Render for ProjectPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let matches = self.matches(cx);
        let focused = self.search.focus_handle(cx).is_focused(window);
        let matching_monos = self.matching_monos(cx);
        let mono_count = matching_monos.len();
        let mut rows: Vec<AnyElement> = matching_monos
            .into_iter()
            .enumerate()
            .map(|(ix, mono)| {
                let active = self.active == ix;
                let current = self.active_mono.as_ref() == Some(&mono.id);
                div()
                    .id(("project-picker-mono", ix))
                    .debug_selector({
                        let id = mono.id.clone();
                        move || format!("project-picker-mono-{id}")
                    })
                    .role(Role::ListBoxOption)
                    .aria_label(format!("{}, Mono", mono.name))
                    .aria_selected(current)
                    .cursor_pointer()
                    .flex_shrink_0()
                    .h(px(36.))
                    .px(px(10.))
                    .gap(px(10.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .text_color(content(if active { 1. } else { 0.75 }))
                    .when(active, |d| d.bg(content(0.1)))
                    .when(!active, |d| {
                        d.hover(|s| s.bg(content(0.05)).text_color(content(1.)))
                    })
                    .child(
                        div()
                            .size(px(16.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(if current {
                                icon("check-2", 14.)
                                    .text_color(content(1.))
                                    .into_any_element()
                            } else {
                                crate::monos::avatar::avatar(
                                    &mono.mascot,
                                    mono.color,
                                    "idle",
                                    16.,
                                    true,
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(mono.name.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(content(0.4))
                            .child(crate::i18n::t("Mono")),
                    )
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.active = ix;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick(ix, cx)))
                    .into_any_element()
            })
            .collect();
        rows.extend(matches.into_iter().enumerate().map(|(project_ix, path)| {
            let ix = mono_count + project_ix;
            let active = self.active == ix;
            let current = self.active_mono.is_none() && path == self.current;
            div()
                .id(("project-option", ix))
                .debug_selector(move || format!("project-picker-project-{project_ix}"))
                .role(Role::ListBoxOption)
                .aria_label(self.label(&path))
                .aria_description(path.clone())
                .aria_selected(current)
                .cursor_pointer()
                .flex_shrink_0()
                .h(px(36.))
                .px(px(10.))
                .gap(px(10.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .text_color(content(if active { 1. } else { 0.75 }))
                .when(active, |d| d.bg(content(0.1)))
                .when(!active, |d| {
                    d.hover(|s| s.bg(content(0.05)).text_color(content(1.)))
                })
                .child(
                    div()
                        .size(px(16.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(if current {
                            icon("check-2", 14.)
                                .text_color(content(1.))
                                .into_any_element()
                        } else {
                            if crate::project_settings::uses_remote_icon(
                                &path,
                                crate::paseo_host::active() || self.available.is_some(),
                            ) {
                                icon("globe", 14.)
                                    .text_color(content(0.6))
                                    .into_any_element()
                            } else {
                                crate::project_settings::project_icon(
                                    &self.appearance.get(&path).cloned().unwrap_or_default(),
                                    &path,
                                    14.,
                                )
                            }
                        }),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_shrink_0()
                        .max_w(px(286. - 12. - 20. - 36.))
                        .truncate()
                        .text_size(px(13.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(self.label(&path)),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .max_w(px(112.))
                        .truncate()
                        .font_family("Menlo")
                        .text_size(px(11.))
                        .text_color(content(0.4))
                        .child(pretty_parent(&path)),
                )
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.active = ix;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| this.pick(ix, cx)))
                .into_any()
        }));
        let empty = rows.is_empty();
        div()
            .id("project-picker")
            .debug_selector(|| "project-picker".into())
            .role(Role::Dialog)
            .aria_label("Project picker")
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .capture_action(cx.listener(|this, _: &input::Up, _, cx| {
                this.step(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Down, _, cx| {
                this.step(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Submit, _, cx| {
                this.pick(this.active, cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .h(px(44.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px_3()
                    .border_b_1()
                    .border_color(content(0.07))
                    .text_color(content(1.))
                    .child(icon("search", 16.).text_color(content(if focused {
                        0.7
                    } else {
                        0.45
                    })))
                    .child(div().flex_1().min_w_0().child(self.search.clone())),
            )
            .child(
                div()
                    .id("project-list")
                    .role(Role::ListBox)
                    .aria_label(if self.monos.is_empty() {
                        "Projects"
                    } else {
                        "Monos and projects"
                    })
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(6.))
                    .flex()
                    .flex_col()
                    .when(empty, |d| {
                        d.child(
                            div()
                                .px(px(10.))
                                .py(px(20.))
                                .flex()
                                .justify_center()
                                .text_size(px(12.))
                                .text_color(content(0.45))
                                .child(if self.monos.is_empty() {
                                    "No projects found"
                                } else {
                                    "No monos or projects found"
                                }),
                        )
                    })
                    .children(rows),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(content(0.07))
                    .p(px(6.))
                    .child(
                        div()
                            .id("project-new")
                            .role(Role::Button)
                            .aria_label(if self.available.is_some() {
                                "Add project…"
                            } else {
                                "New project"
                            })
                            .group("project-new")
                            .cursor_pointer()
                            .h(px(36.))
                            .px(px(10.))
                            .gap(px(10.))
                            .rounded(px(8.))
                            .flex()
                            .items_center()
                            .text_size(px(13.))
                            .text_color(content(0.75))
                            .hover(|s| s.bg(content(0.08)).text_color(content(1.)))
                            .child(
                                icon("plus", 16.)
                                    .text_color(content(0.75))
                                    .group_hover("project-new", |s| s.text_color(content(1.))),
                            )
                            .child(if self.available.is_some() {
                                if self.adding {
                                    "Back to projects"
                                } else {
                                    "Add project…"
                                }
                            } else {
                                "New project"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.available.is_some() {
                                    this.adding = !this.adding;
                                    this.active = 0;
                                    this.search.update(cx, |s, cx| {
                                        s.take(cx);
                                    });
                                    cx.notify();
                                } else {
                                    cx.emit(ProjectPicked::New);
                                }
                            })),
                    )
                    .when(self.allow_remote && self.available.is_none(), |d| {
                        d.child(
                            div()
                                .id("project-remote")
                                .role(Role::Button)
                                .aria_label("Open folder on a machine")
                                .cursor_pointer()
                                .h(px(36.))
                                .px(px(10.))
                                .gap(px(10.))
                                .rounded(px(8.))
                                .flex()
                                .items_center()
                                .text_size(px(13.))
                                .text_color(content(0.75))
                                .hover(|s| s.bg(content(0.08)).text_color(content(1.)))
                                .child(icon("globe", 16.).text_color(content(0.75)))
                                .child(crate::i18n::t("Open folder on a machine…"))
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(ProjectPicked::Remote)),
                                ),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod configured_tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn paseo_favorite_height_keeps_provider_rail_visible_and_stable_across_tabs(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            cx.set_global(crate::settings::Preferences::default());
            let list = cx.new(|cx| {
                ModelList::new_for(Kind::Hermes, None, "/synthetic", Default::default(), cx)
            });
            assert_eq!(list.read(cx).preferred_height(cx), 442.);
            list.update(cx, |list, cx| {
                list.presets = Some(true);
                list.remote_project = Some("remote://env/repo".into());
                list.remote_providers = Some(vec![
                    Kind::Claude,
                    Kind::Codex,
                    Kind::Grok,
                    Kind::Omp,
                    Kind::Antigravity,
                ]);
                list.catalogs = vec![
                    (
                        Kind::Grok,
                        vec![monocode_core::catalog::Model {
                            id: "grok:4.7".into(),
                            name: "Grok 4.7".into(),
                            ..Default::default()
                        }],
                    ),
                    (
                        Kind::Antigravity,
                        (0..8)
                            .map(|i| monocode_core::catalog::Model {
                                id: format!("antigravity:m-{i}"),
                                name: format!("Model {i}"),
                                ..Default::default()
                            })
                            .collect(),
                    ),
                ];
                let rail_height = list.provider_rail_height();
                list.tab = ModelTab::Harness(Kind::Grok);
                let grok_height = list.preferred_height(cx);
                list.tab = ModelTab::Harness(Kind::Antigravity);
                let agy_height = list.preferred_height(cx);
                assert!(grok_height >= rail_height);
                assert_eq!(grok_height, agy_height);
            });
        });
    }
    type Picks = std::rc::Rc<std::cell::RefCell<Vec<(&'static str, Option<String>)>>>;

    /// A rendered picker over `project`, with `models` as `kind`'s live catalog.
    fn rendered_picker(
        cx: &mut TestAppContext,
        kind: Kind,
        project: &str,
        models: &[&str],
    ) -> (gpui::WindowHandle<ModelList>, Picks, Subscription) {
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| ModelList::new_for(kind, None, project, Default::default(), cx))
            })
            .unwrap()
        });
        let picks = Picks::default();
        let output = picks.clone();
        let events = window
            .update(cx, |list, _, cx| {
                list.catalogs = vec![(
                    kind,
                    models
                        .iter()
                        .map(|id| Model {
                            id: (*id).into(),
                            name: (*id).into(),
                            ..Default::default()
                        })
                        .collect(),
                )];
                list.remote_providers = list.remote_project.is_some().then(|| vec![kind]);
                cx.notify();
                cx.subscribe(&cx.entity(), move |_, _, picked: &ModelPicked, _| {
                    output.borrow_mut().push((picked.0.id(), picked.1.clone()))
                })
            })
            .unwrap();
        (window, picks, events)
    }
    /// Debug selectors are `'static`; leaking a few test strings is fine.
    fn star(ix: usize) -> &'static str {
        Box::leak(format!("model-star-{ix}").into_boxed_str())
    }
    fn click_star(visual: &mut gpui::VisualTestContext, ix: usize) {
        visual.refresh().unwrap();
        let bounds = visual
            .debug_bounds(star(ix))
            .unwrap_or_else(|| panic!("{} is rendered", star(ix)));
        visual.simulate_click(bounds.center(), Default::default());
        visual.refresh().unwrap();
    }
    fn favorites(cx: &gpui::App) -> Vec<(String, Option<String>)> {
        cx.global::<crate::settings::Preferences>()
            .favorite_models
            .iter()
            .map(|choice| (choice.provider.clone(), choice.model.clone()))
            .collect()
    }

    #[gpui::test]
    fn star_toggles_a_favorite_without_picking_the_row(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let (window, picks, _events) =
            rendered_picker(cx, Kind::Codex, "/work", &["gpt-star-test"]);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        // Default (0) and the catalog's model (1) both get a star.
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("model-star-0").is_some());
        click_star(visual, 1);
        visual.update(|_, cx| {
            assert_eq!(
                favorites(cx),
                vec![("codex".into(), Some("gpt-star-test".into()))]
            )
        });
        assert!(picks.borrow().is_empty(), "the star never picks the row");
        window
            .update(visual, |list, _, cx| {
                assert_eq!(list.current, None);
                assert!(list.favorite(Kind::Codex, Some("gpt-star-test"), cx));
                assert!(
                    !cx.global::<crate::settings::Preferences>()
                        .recent_models
                        .iter()
                        .any(|c| c.model.is_some())
                );
                // The Favorites tab now lists it.
                list.tab = ModelTab::Favorites;
                let entries = list.entries(cx);
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].id.as_deref(), Some("gpt-star-test"));
                assert_eq!(entries[0].kind, Kind::Codex);
                cx.notify();
            })
            .unwrap();
        // Un-starring from the Favorites tab removes it again.
        click_star(visual, 0);
        visual.update(|_, cx| assert!(favorites(cx).is_empty()));
        assert!(picks.borrow().is_empty());
        window
            .update(visual, |list, _, cx| assert!(list.entries(cx).is_empty()))
            .unwrap();
    }
    #[gpui::test]
    fn picking_the_option_still_picks_and_leaves_favorites_alone(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let (window, picks, _events) =
            rendered_picker(cx, Kind::Codex, "/work", &["gpt-star-test"]);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        // The option sits left of its star, so aim at the row's left edge.
        let star = visual.debug_bounds("model-star-1").unwrap();
        visual.simulate_click(
            gpui::point(star.left() - gpui::px(80.), star.center().y),
            Default::default(),
        );
        assert_eq!(
            *picks.borrow(),
            vec![("codex", Some("gpt-star-test".to_owned()))]
        );
        visual.update(|_, cx| assert!(favorites(cx).is_empty()));
    }
    #[gpui::test]
    fn shift_click_compares_models_across_tabs_in_both_layouts(cx: &mut TestAppContext) {
        use std::{cell::RefCell, rc::Rc};

        let target = |kind, id: &str| FanOutTarget {
            kind,
            model: Some(id.into()),
        };
        let expected = [
            target(Kind::Claude, "shared"),
            target(Kind::Codex, "shared"),
            target(Kind::Codex, "next"),
            target(Kind::Codex, "last"),
        ];
        for quick in [false, true] {
            cx.update(|cx| {
                cx.set_global(crate::settings::Preferences {
                    favorite_models: expected[..2]
                        .iter()
                        .map(|target| crate::settings::ModelChoice {
                            provider: target.kind.id().into(),
                            model: target.model.clone(),
                        })
                        .collect(),
                    ..Default::default()
                });
            });
            let window = cx.open_window(gpui::size(px(640.), px(420.)), |_, cx| {
                let mut list = ModelList::new_for(
                    Kind::Claude,
                    Some("shared".into()),
                    "/work",
                    Default::default(),
                    cx,
                )
                .allow_multi_select(true, Vec::new());
                let models = ["shared", "next", "last", "overflow"]
                    .into_iter()
                    .map(|id| Model {
                        id: id.into(),
                        ..Default::default()
                    })
                    .collect();
                list.catalogs = vec![(Kind::Claude, Vec::new()), (Kind::Codex, models)];
                if quick { list.quick(cx) } else { list }
            });
            let changes = Rc::new(RefCell::new(Vec::new()));
            let picks = Picks::default();
            let (_changes, _picks) = window
                .update(cx, |_, _, cx| {
                    let (changes, picks) = (changes.clone(), picks.clone());
                    (
                        cx.subscribe(&cx.entity(), move |_, _, event: &MultiModelChanged, _| {
                            changes.borrow_mut().push(event.0.clone());
                        }),
                        cx.subscribe(&cx.entity(), move |_, _, event: &ModelPicked, _| {
                            picks.borrow_mut().push((event.0.id(), event.1.clone()));
                        }),
                    )
                })
                .unwrap();
            let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
            let click = |visual: &mut gpui::VisualTestContext, selector, shift| {
                visual.refresh().unwrap();
                let bounds = visual.debug_bounds(selector).expect(selector);
                visual.simulate_click(
                    bounds.center(),
                    gpui::Modifiers { shift, ..Default::default() },
                );
                visual.refresh().unwrap();
            };
            let (codex_tab, favorites_tab) = if quick {
                ("quick-tab-codex", "quick-tab-favorites")
            } else {
                ("model-tab-codex", "model-tab-favorites")
            };

            click(&mut visual, "model-option-1", true);
            assert_eq!(changes.borrow()[0], expected[..1]);
            click(&mut visual, "model-option-1", true);
            assert!(changes.borrow()[1].is_empty());

            click(&mut visual, codex_tab, false);
            click(&mut visual, "model-option-1", true);
            assert_eq!(changes.borrow()[2], expected[..2]);
            for selector in ["model-option-2", "model-option-3", "model-option-4"] {
                click(&mut visual, selector, true);
            }
            assert_eq!(changes.borrow()[4], expected);
            assert_eq!(changes.borrow()[5], expected);
            assert!(visual.debug_bounds("model-selection-4").is_some());

            click(&mut visual, favorites_tab, false);
            assert!(visual.debug_bounds("model-selection-1").is_some());
            assert!(visual.debug_bounds("model-selection-2").is_some());
            click(&mut visual, "model-option-0", true);
            assert_eq!(changes.borrow()[6], expected[1..]);
            assert!(visual.debug_bounds("model-selection-1").is_some());
            assert!(visual.debug_bounds("model-selection-2").is_none());

            click(&mut visual, "model-selection-clear", false);
            assert!(changes.borrow()[7].is_empty());
            assert!(visual.debug_bounds("model-selection-1").is_none());
            assert!(picks.borrow().is_empty());
            click(&mut visual, "model-option-1", false);
            assert_eq!(*picks.borrow(), vec![("codex", Some("shared".into()))]);
            assert_eq!(changes.borrow().len(), 8);
        }
    }
    #[gpui::test]
    fn initial_selection_keeps_the_first_four_distinct_targets(cx: &mut TestAppContext) {
        let initial: Vec<_> = ["a", "a", "b", "c", "d", "e"]
            .into_iter()
            .map(|id| FanOutTarget {
                kind: Kind::Codex,
                model: Some(id.into()),
            })
            .collect();
        cx.update(|cx| {
            let list = cx.new(|cx| {
                ModelList::new_for(Kind::Codex, None, "/work", Default::default(), cx)
                    .allow_multi_select(true, initial.clone())
            });
            let expected = [&initial[0], &initial[2], &initial[3], &initial[4]];
            assert!(list.read(cx).selected_targets.iter().eq(expected));
        });
    }
    #[gpui::test]
    fn presets_have_no_star_but_favorites_do(cx: &mut TestAppContext) {
        let mut prefs = crate::settings::presets::tests::source_preferences();
        prefs.favorite_models = vec![crate::settings::ModelChoice {
            provider: "hermes".into(),
            model: Some("hermes:openai-codex:gpt-6.1-sol".into()),
        }];
        let presets = prefs.agent_presets.len();
        assert!(presets > 0);
        cx.update(|cx| cx.set_global(prefs));
        let (window, _picks, _events) = rendered_picker(cx, Kind::Hermes, "/work", &[]);
        window
            .update(cx, |list, _, cx| {
                list.presets = Some(true);
                list.tab = ModelTab::Favorites;
                let entries = list.entries(cx);
                assert_eq!(entries.len(), presets + 1);
                assert!(entries[..presets].iter().all(|e| e.preset.is_some()));
                cx.notify();
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        for ix in 0..presets {
            assert!(visual.debug_bounds(star(ix)).is_none());
        }
        assert!(visual.debug_bounds(star(presets)).is_some());
    }
    #[gpui::test]
    fn remote_prefixed_model_is_favorited_and_picked_by_its_full_id(cx: &mut TestAppContext) {
        const SOL: &str = "hermes:openai-codex:gpt-6.1-sol";
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let (window, picks, _events) =
            rendered_picker(cx, Kind::Hermes, "remote://env/home/code", &[SOL]);
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        // Default (0), then the host's model (1).
        click_star(visual, 1);
        visual.update(|_, cx| assert_eq!(favorites(cx), vec![("hermes".into(), Some(SOL.into()))]));
        window
            .update(visual, |list, _, cx| {
                list.tab = ModelTab::Favorites;
                let entries = list.entries(cx);
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].kind, Kind::Hermes);
                assert_eq!(entries[0].id.as_deref(), Some(SOL));
                assert!(entries[0].enabled);
                list.pick(0, cx);
                cx.notify();
            })
            .unwrap();
        assert_eq!(*picks.borrow(), vec![("hermes", Some(SOL.to_owned()))]);
        // Toggling again from the Favorites row removes it.
        click_star(visual, 0);
        visual.update(|_, cx| assert!(favorites(cx).is_empty()));
        window
            .update(visual, |list, _, cx| {
                assert!(list.entries(cx).is_empty());
                assert!(!list.favorite(Kind::Hermes, Some(SOL), cx));
            })
            .unwrap();
    }
    #[gpui::test]
    fn project_add_picker_keeps_hidden_projects_out_of_default_rows(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let picker = cx.new(|cx| {
                ProjectPicker::new(&["daily".into(), "bots".into()], "daily", cx)
                    .available_projects(Some(vec!["daily".into(), "bots".into(), "fixture".into()]))
            });
            assert_eq!(picker.read(cx).matches(cx), vec!["daily", "bots"]);
            picker.update(cx, |picker, _| picker.adding = true);
            assert_eq!(picker.read(cx).matches(cx), vec!["fixture"]);
        });
    }
    #[gpui::test]
    fn curated_picker_keeps_exact_order_labels_descriptions_and_off_list_current(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| cx.set_global(crate::settings::presets::tests::source_preferences()));
        let list = cx.new(|cx| {
            ModelList::new_for(
                Kind::Hermes,
                Some("old:route".into()),
                "/work",
                Default::default(),
                cx,
            )
        });
        list.update(cx, |list, cx| {
            let prefs = cx.global::<crate::settings::Preferences>();
            let expected = &prefs.configured_models["hermes"].models;
            let entries = list.entries(cx);
            assert_eq!(entries.len(), expected.len() + 1);
            for (entry, expected) in entries.iter().zip(expected) {
                assert_eq!(entry.id.as_deref(), Some(expected.id.as_str()));
                assert_eq!(entry.name.as_ref(), expected.label);
                assert_eq!(entry.description, expected.description);
            }
            assert_eq!(entries.last().unwrap().id.as_deref(), Some("old:route"));
            assert!(entries.last().unwrap().enabled);
            list.switch_allowed = false;
            assert!(!list.enabled(Kind::Codex));
            list.pick(0, cx);
            assert_eq!(
                cx.global::<crate::settings::Preferences>().recent_models[0]
                    .model
                    .as_deref(),
                Some("openai-codex:gpt-6.1-sol")
            );
        });
    }
}
