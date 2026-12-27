//! The sidebar's session grouping: sessionFolders.ts, sessionReminders.ts and
//! sessionWorkItem.ts's URL parsing, without their storage.
use chrono::{Datelike, Duration, NaiveDateTime, NaiveTime};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// sessionFolders.ts's `SessionFolder`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub id: String,
    pub name: String,
    pub session_ids: Vec<i64>,
    #[serde(default)]
    pub collapsed: bool,
    /// Index into the tab group palette; missing or 0 is the default wash.
    #[serde(default)]
    pub color_index: Option<usize>,
    /// Desktop folder pickers allow a custom hex color in addition to a palette.
    #[serde(default)]
    pub custom_color: Option<String>,
}

/// A project's folders, custom pinned order, and whether its Pinned and Reminders groups are folded.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Groups {
    #[serde(default)]
    pub folders: Vec<Folder>,
    #[serde(default)]
    pub pinned_collapsed: bool,
    #[serde(default)]
    pub reminders_collapsed: bool,
    /// Custom top-to-bottom order for loose pinned sessions in the sidebar.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_order: Vec<i64>,
}

impl Groups {
    pub fn folder_of(&self, session: i64) -> Option<&Folder> {
        self.folders
            .iter()
            .find(|f| f.session_ids.contains(&session))
    }
    pub fn folder(&self, id: &str) -> Option<&Folder> {
        self.folders.iter().find(|f| f.id == id)
    }
    fn folder_mut(&mut self, id: &str) -> Option<&mut Folder> {
        self.folders.iter_mut().find(|f| f.id == id)
    }
    fn unique_name(&self, base: &str) -> String {
        let taken = |name: &str| self.folders.iter().any(|f| f.name == name);
        if !taken(base) {
            return base.into();
        }
        (2..)
            .map(|n| format!("{base} {n}"))
            .find(|name| !taken(name))
            .unwrap()
    }
    fn remove_empty(&mut self) {
        self.folders.retain(|f| !f.session_ids.is_empty());
    }
    /// A new folder, first in the list, takes the sessions from their old ones.
    pub fn create_folder(&mut self, sessions: &[i64], id: String) -> Option<String> {
        let mut ids = Vec::new();
        for &session in sessions {
            if !ids.contains(&session) {
                ids.push(session);
            }
        }
        if ids.is_empty() {
            return None;
        }
        self.remove_sessions(&ids);
        let name = self.unique_name("New folder");
        self.folders.insert(
            0,
            Folder {
                id: id.clone(),
                name,
                session_ids: ids,
                collapsed: false,
                color_index: None,
                custom_color: None,
            },
        );
        Some(id)
    }
    /// Moves the session into the folder and opens it.
    pub fn add_to_folder(&mut self, folder: &str, session: i64) {
        if self.folder(folder).is_none() {
            return;
        }
        if self.folder_of(session).is_none_or(|f| f.id != folder) {
            for f in &mut self.folders {
                f.session_ids.retain(|&id| id != session);
            }
            if let Some(f) = self.folder_mut(folder) {
                f.session_ids.push(session);
            }
            self.remove_empty();
        }
        if let Some(f) = self.folder_mut(folder) {
            f.collapsed = false;
        }
    }
    /// Takes the sessions out of their folders; emptied folders go too.
    pub fn remove_sessions(&mut self, sessions: &[i64]) {
        for f in &mut self.folders {
            f.session_ids.retain(|id| !sessions.contains(id));
        }
        self.remove_empty();
    }
    pub fn rename_folder(&mut self, folder: &str, name: &str) {
        let name = name.trim();
        if !name.is_empty() {
            if let Some(f) = self.folder_mut(folder) {
                f.name = name.into();
            }
        }
    }
    /// Ungroup: the folder goes and its sessions return to the list.
    pub fn dissolve(&mut self, folder: &str) {
        self.folders.retain(|f| f.id != folder);
    }
    pub fn toggle_folder(&mut self, folder: &str) {
        if let Some(f) = self.folder_mut(folder) {
            f.collapsed = !f.collapsed;
        }
    }
    pub fn set_color(&mut self, folder: &str, color_index: Option<usize>) {
        if let Some(f) = self.folder_mut(folder) {
            f.color_index = color_index.filter(|&ix| ix > 0);
            f.custom_color = None;
        }
    }
    /// Removes sessions from custom pinned order (e.g. when unpinned).
    pub fn remove_pinned(&mut self, sessions: &[i64]) -> bool {
        let before = self.pinned_order.len();
        self.pinned_order.retain(|id| !sessions.contains(id));
        self.pinned_order.len() != before
    }
    /// Reorders loose pinned sessions, placing `source` immediately before or
    /// after `target` within `current_pins` while preserving any hidden pinned
    /// session IDs already recorded in `pinned_order`.
    pub fn reorder_pinned(
        &mut self,
        current_pins: &[i64],
        source: i64,
        target: i64,
        after: bool,
    ) -> bool {
        if source == target {
            return false;
        }
        let mut deduped = Vec::with_capacity(current_pins.len());
        for &id in current_pins {
            if !deduped.contains(&id) {
                deduped.push(id);
            }
        }
        if !deduped.contains(&source) || !deduped.contains(&target) {
            return false;
        }
        let mut reordered = deduped.clone();
        reordered.retain(|&id| id != source);
        let Some(target_ix) = reordered.iter().position(|&id| id == target) else {
            return false;
        };
        let insert_ix = if after { target_ix + 1 } else { target_ix };
        reordered.insert(insert_ix, source);
        if reordered == deduped {
            return false;
        }
        let visible_set: HashSet<i64> = reordered.iter().copied().collect();
        let mut existing = Vec::with_capacity(self.pinned_order.len() + reordered.len());
        for &id in &deduped {
            if !self.pinned_order.contains(&id) {
                existing.push(id);
            }
        }
        for &id in &self.pinned_order {
            if !existing.contains(&id) {
                existing.push(id);
            }
        }
        let mut next_visible = reordered.into_iter();
        for slot in &mut existing {
            if visible_set.contains(slot) {
                if let Some(id) = next_visible.next() {
                    *slot = id;
                }
            }
        }
        self.pinned_order = existing;
        true
    }
}

pub const REMOTE_FOLDER_ID_MAX: usize = 128;
pub const REMOTE_FOLDER_NAME_MAX: usize = 80;
pub const REMOTE_FOLDER_COLOR_MAX: usize = 32;

/// Cross-client folder payload synced through Paseo `agent.metadata["monocodeFolder"]`.
/// `collapsed` is device-local and intentionally excluded from the wire contract.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFolder {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_color: Option<String>,
    #[serde(default)]
    pub updated_at: u64,
}

impl RemoteFolder {
    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        let obj = value.as_object()?;
        let id = obj.get("id")?.as_str()?.trim();
        let name = obj.get("name")?.as_str()?.trim();
        if id.is_empty()
            || id.chars().count() > REMOTE_FOLDER_ID_MAX
            || name.is_empty()
            || name.chars().count() > REMOTE_FOLDER_NAME_MAX
        {
            return None;
        }
        let color_index = obj
            .get("colorIndex")
            .and_then(|v| v.as_u64())
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| (1..=8).contains(&n));
        let custom_color = obj
            .get("customColor")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().count() <= REMOTE_FOLDER_COLOR_MAX)
            .map(str::to_owned);
        let updated_at = obj.get("updatedAt").and_then(|v| v.as_u64()).unwrap_or(0);
        Some(Self {
            id: id.to_owned(),
            name: name.to_owned(),
            color_index,
            custom_color,
            updated_at,
        })
    }

    pub fn from_folder(folder: &Folder, updated_at: u64) -> Option<Self> {
        let id = folder.id.trim();
        let name = folder.name.trim();
        if id.is_empty()
            || id.chars().count() > REMOTE_FOLDER_ID_MAX
            || name.is_empty()
            || name.chars().count() > REMOTE_FOLDER_NAME_MAX
        {
            return None;
        }
        let color_index = folder.color_index.filter(|&n| (1..=8).contains(&n));
        let custom_color = folder
            .custom_color
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().count() <= REMOTE_FOLDER_COLOR_MAX)
            .map(str::to_owned);
        Some(Self {
            id: id.to_owned(),
            name: name.to_owned(),
            color_index,
            custom_color,
            updated_at,
        })
    }

    pub fn same_shape(&self, other: &Self) -> bool {
        self.id == other.id
            && self.name == other.name
            && self.color_index == other.color_index
            && self.custom_color == other.custom_color
    }
}

fn folder_shape_eq(a: Option<&Folder>, b: Option<&Folder>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.id == b.id
                && a.name.trim() == b.name.trim()
                && a.color_index.filter(|&n| (1..=8).contains(&n))
                    == b.color_index.filter(|&n| (1..=8).contains(&n))
                && a.custom_color.as_deref().map(str::trim).filter(|s| !s.is_empty())
                    == b.custom_color.as_deref().map(str::trim).filter(|s| !s.is_empty())
        }
        _ => false,
    }
}

/// Computes per-session remote folder updates between two local `Groups` snapshots.
/// Collapse-only changes (`collapsed`, `pinned_collapsed`, `reminders_collapsed`) yield an empty vec.
pub fn diff_local_group_changes(
    before: &Groups,
    after: &Groups,
    now_ms: u64,
) -> Vec<(i64, Option<RemoteFolder>)> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for folder in before.folders.iter().chain(after.folders.iter()) {
        for &id in &folder.session_ids {
            if seen.insert(id) {
                ids.push(id);
            }
        }
    }
    let mut changes = Vec::new();
    for id in ids {
        let prev = before.folder_of(id);
        let next = after.folder_of(id);
        if folder_shape_eq(prev, next) {
            continue;
        }
        changes.push((id, next.and_then(|f| RemoteFolder::from_folder(f, now_ms))));
    }
    changes
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReconcileOutcome {
    pub groups_changed: bool,
    /// Per-agent watermark updates to merge atomically into `remote-folder-sync:<project>`.
    pub synced_updates: Vec<(String, Option<RemoteFolder>)>,
    /// `(local_session_id, agent_id, desired_remote_folder)` to push up to Paseo
    /// (e.g. one-time migration of pre-existing desktop folders or newly created drafts in folders).
    pub to_push: Vec<(i64, String, Option<RemoteFolder>)>,
}

/// Reconciles remote Paseo `monocodeFolder` state into local desktop `groups` while preserving
/// local `collapsed` flags, preventing resurrection of remote removals, and migrating legacy
/// unsynced local desktop folders up to Paseo once.
pub fn reconcile_remote_folders(
    groups: &mut Groups,
    legacy_groups: Option<&Groups>,
    synced: &mut HashMap<String, Option<RemoteFolder>>,
    observed: &[(i64, String, u64, Option<RemoteFolder>)],
    now_ms: u64,
) -> ReconcileOutcome {
    let mut outcome = ReconcileOutcome::default();
    if observed.is_empty() {
        return outcome;
    }

    // Converge folder metadata (name/color) across multi-member folders using max
    // `(folder.updatedAt, session.updatedAt, agentId)` to match iOS identically.
    let mut winners: HashMap<&str, ((u64, u64, &str), &RemoteFolder)> = HashMap::new();
    for (_, agent_id, session_updated_at, remote) in observed {
        let Some(rf) = remote.as_ref() else {
            continue;
        };
        let rank = (rf.updated_at, *session_updated_at, agent_id.as_str());
        winners
            .entry(rf.id.as_str())
            .and_modify(|existing| {
                if rank > existing.0 {
                    *existing = (rank, rf);
                }
            })
            .or_insert((rank, rf));
    }

    for (session_id, agent_id, _, remote) in observed {
        match remote {
            Some(rf) => {
                let winner = winners
                    .get(rf.id.as_str())
                    .map(|(_, winning)| (*winning).clone())
                    .unwrap_or_else(|| rf.clone());
                let current_folder_id = groups.folder_of(*session_id).map(|f| f.id.clone());
                let needs_move = current_folder_id.as_deref() != Some(winner.id.as_str());
                if needs_move {
                    for f in &mut groups.folders {
                        if f.id != winner.id {
                            let before_len = f.session_ids.len();
                            f.session_ids.retain(|&id| id != *session_id);
                            if f.session_ids.len() != before_len {
                                outcome.groups_changed = true;
                            }
                        }
                    }
                }
                if let Some(existing) = groups.folder_mut(&winner.id) {
                    if existing.name != winner.name {
                        existing.name = winner.name.clone();
                        outcome.groups_changed = true;
                    }
                    if existing.color_index != winner.color_index {
                        existing.color_index = winner.color_index;
                        outcome.groups_changed = true;
                    }
                    if existing.custom_color != winner.custom_color {
                        existing.custom_color = winner.custom_color.clone();
                        outcome.groups_changed = true;
                    }
                    if !existing.session_ids.contains(session_id) {
                        existing.session_ids.push(*session_id);
                        outcome.groups_changed = true;
                    }
                } else {
                    groups.folders.push(Folder {
                        id: winner.id.clone(),
                        name: winner.name.clone(),
                        session_ids: vec![*session_id],
                        collapsed: false,
                        color_index: winner.color_index,
                        custom_color: winner.custom_color.clone(),
                    });
                    outcome.groups_changed = true;
                }
                let prev_same = synced
                    .get(agent_id)
                    .and_then(|v| v.as_ref())
                    .is_some_and(|prev| prev == &winner);
                if !prev_same {
                    synced.insert(agent_id.clone(), Some(winner.clone()));
                    outcome.synced_updates.push((agent_id.clone(), Some(winner)));
                }
            }
            None => match synced.get(agent_id) {
                Some(Some(_)) => {
                    // Previously synced into a folder, now absent remotely -> remove locally.
                    if groups.folder_of(*session_id).is_some() {
                        groups.remove_sessions(&[*session_id]);
                        outcome.groups_changed = true;
                    }
                    synced.insert(agent_id.clone(), None);
                    outcome.synced_updates.push((agent_id.clone(), None));
                }
                Some(None) => {
                    // Already synced as ungrouped; leave local state untouched so failed offline
                    // local drags are not clobbered before retry.
                }
                None => {
                    // Never synced before: migrate pre-existing local desktop folder (or legacy
                    // unaggregated project folder) up to Paseo once.
                    if let Some(local_folder) = groups.folder_of(*session_id).cloned() {
                        if let Some(rf) = RemoteFolder::from_folder(&local_folder, now_ms) {
                            outcome.to_push.push((*session_id, agent_id.clone(), Some(rf)));
                        }
                    } else if let Some(legacy_folder) =
                        legacy_groups.and_then(|lg| lg.folder_of(*session_id)).cloned()
                    {
                        if let Some(existing) = groups.folder_mut(&legacy_folder.id) {
                            if !existing.session_ids.contains(session_id) {
                                existing.session_ids.push(*session_id);
                                outcome.groups_changed = true;
                            }
                        } else {
                            groups.folders.push(Folder {
                                id: legacy_folder.id.clone(),
                                name: legacy_folder.name.clone(),
                                session_ids: vec![*session_id],
                                collapsed: legacy_folder.collapsed,
                                color_index: legacy_folder.color_index,
                                custom_color: legacy_folder.custom_color.clone(),
                            });
                            outcome.groups_changed = true;
                        }
                        if let Some(rf) = RemoteFolder::from_folder(&legacy_folder, now_ms) {
                            outcome.to_push.push((*session_id, agent_id.clone(), Some(rf)));
                        }
                    } else {
                        synced.insert(agent_id.clone(), None);
                        outcome.synced_updates.push((agent_id.clone(), None));
                    }
                }
            },
        }
    }

    let before_folders = groups.folders.len();
    groups.remove_empty();
    if groups.folders.len() != before_folders {
        outcome.groups_changed = true;
    }
    outcome
}

/// The sidebar's entries, top to bottom: pinned, reminders, folders, then
/// loose sessions. `visible` is already in the list's order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Reminders {
        collapsed: bool,
        sessions: Vec<i64>,
    },
    Folder {
        id: String,
        sessions: Vec<i64>,
    },
    /// Loose pinned sessions, shown as ordinary cards under a Pinned label.
    Pinned {
        sessions: Vec<i64>,
    },
    Session(i64),
}

/// buildSessionList: pins lead, followed by reminders, folders and loose
/// sessions. Reminder membership only changes this view.
pub fn build_list(
    visible: &[i64],
    pinned: impl Fn(i64) -> bool,
    groups: &Groups,
    reminders: &[(i64, u64)],
) -> Vec<Entry> {
    let mut entries = Vec::new();
    let visible_members: HashSet<_> = visible.iter().copied().collect();
    let mut due: Vec<_> = reminders
        .iter()
        .filter(|(id, _)| visible_members.contains(id))
        .copied()
        .collect();
    due.sort_by_key(|&(id, at)| (at, id));
    let reminded: Vec<i64> = due.into_iter().map(|(id, _)| id).collect();
    let reminded_members: HashSet<_> = reminded.iter().copied().collect();
    if !reminded.is_empty() {
        entries.push(Entry::Reminders {
            collapsed: groups.reminders_collapsed,
            sessions: reminded.clone(),
        });
    }
    let mut foldered = HashSet::new();
    for folder in &groups.folders {
        foldered.extend(folder.session_ids.iter().copied());
        let members: HashSet<_> = folder.session_ids.iter().copied().collect();
        let members: Vec<i64> = visible
            .iter()
            .copied()
            .filter(|id| members.contains(id) && !reminded_members.contains(id))
            .collect();
        if !members.is_empty() {
            entries.push(Entry::Folder {
                id: folder.id.clone(),
                sessions: members,
            });
        }
    }
    let loose: Vec<i64> = visible
        .iter()
        .copied()
        .filter(|id| !foldered.contains(id) && !reminded_members.contains(id))
        .collect();
    let (mut pins, loose): (Vec<_>, Vec<_>) = loose.into_iter().partition(|&id| pinned(id));
    if !groups.pinned_order.is_empty() && pins.len() > 1 {
        let rank: HashMap<i64, usize> = groups
            .pinned_order
            .iter()
            .enumerate()
            .map(|(ix, &id)| (id, ix))
            .collect();
        // Pins with an explicit custom order follow it; newly pinned sessions
        // not yet in `pinned_order` lead in their existing `visible` order.
        pins.sort_by_key(|id| match rank.get(id) {
            Some(&ix) => (1usize, ix),
            None => (0usize, 0usize),
        });
    }
    if !pins.is_empty() {
        entries.push(Entry::Pinned { sessions: pins });
    }
    entries.extend(loose.into_iter().map(Entry::Session));
    entries
}

/// sessionListNavigationIds: the sessions as shown, folded groups skipped
/// unless a search has opened them.
pub fn navigation_ids(entries: &[Entry], expand_collapsed: bool) -> Vec<i64> {
    let mut ids = Vec::new();
    for entry in entries {
        match entry {
            Entry::Session(id) => ids.push(*id),
            Entry::Reminders {
                collapsed,
                sessions,
            } => {
                if !collapsed || expand_collapsed {
                    ids.extend(sessions);
                }
            }
            Entry::Folder { sessions, .. } | Entry::Pinned { sessions } => ids.extend(sessions),
        }
    }
    ids
}

pub const REMINDER_PRESETS: [&str; 5] = [
    "reminder:1h",
    "reminder:3h",
    "reminder:evening",
    "reminder:tomorrow",
    "reminder:next-week",
];

/// reminderTime in local wall-clock time; None for a time already past.
pub fn reminder_at(preset: &str, now: NaiveDateTime) -> Option<NaiveDateTime> {
    let nine = NaiveTime::from_hms_opt(9, 0, 0)?;
    let at = match preset {
        "reminder:1h" => return Some(now + Duration::hours(1)),
        "reminder:3h" => return Some(now + Duration::hours(3)),
        "reminder:evening" => now.date().and_time(NaiveTime::from_hms_opt(18, 0, 0)?),
        "reminder:tomorrow" => (now.date() + Duration::days(1)).and_time(nine),
        "reminder:next-week" => {
            // The next Monday, a week out when today is Monday.
            let weekday = now.weekday().num_days_from_sunday() as i64;
            let ahead = match (8 - weekday) % 7 {
                0 => 7,
                days => days,
            };
            (now.date() + Duration::days(ahead)).and_time(nine)
        }
        _ => return None,
    };
    (at > now).then_some(at)
}

/// sessionReminderPresets: id, label and whether it can still be chosen.
pub fn reminder_presets(now: NaiveDateTime) -> Vec<(&'static str, String, bool)> {
    let clock = |hours| {
        reminder_at(hours, now)
            .map(|at| at.format("%-H:%M").to_string())
            .unwrap_or_default()
    };
    vec![
        (
            REMINDER_PRESETS[0],
            format!("In 1 hour ({})", clock(REMINDER_PRESETS[0])),
            true,
        ),
        (
            REMINDER_PRESETS[1],
            format!("In 3 hours ({})", clock(REMINDER_PRESETS[1])),
            true,
        ),
        (
            REMINDER_PRESETS[2],
            "This evening (18:00)".into(),
            reminder_at(REMINDER_PRESETS[2], now).is_some(),
        ),
        (REMINDER_PRESETS[3], "Tomorrow (9:00)".into(), true),
        (REMINDER_PRESETS[4], "Next week (Mon 9:00)".into(), true),
    ]
}

/// formatReminderTime: "Mon, Oct 19, 15:00".
pub fn format_reminder(at: NaiveDateTime) -> String {
    at.format("%a, %b %-d, %-H:%M").to_string()
}

/// session.ts's `LinkedWorkItem`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItem {
    /// "issue" or "pr".
    pub kind: String,
    pub repo: String,
    pub number: u64,
    pub url: String,
}

/// parseGithubWorkItemUrl: the first github.com issue or pull request URL.
pub fn parse_github_work_item(text: &str) -> Option<WorkItem> {
    let name = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    };
    let lower = text.to_ascii_lowercase();
    for (start, _) in lower.match_indices("github.com/") {
        let scheme = &lower[..start];
        if !(scheme.ends_with("https://") || scheme.ends_with("http://")) {
            continue;
        }
        let mut parts = text[start + "github.com/".len()..].splitn(4, '/');
        let (Some(owner), Some(repo), Some(kind), Some(rest)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let kind = match kind.to_ascii_lowercase().as_str() {
            "pull" => "pr",
            "issues" => "issue",
            _ => continue,
        };
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        // `\b` after the number: it must not run on into a word.
        let after = rest[digits.len()..].chars().next();
        if !name(owner) || !name(repo) || after.is_some_and(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let Some(number) = digits.parse::<u64>().ok().filter(|&n| n > 0) else {
            continue;
        };
        let repo = format!("{owner}/{repo}");
        let url = format!(
            "https://github.com/{repo}/{}/{number}",
            if kind == "pr" { "pull" } else { "issues" }
        );
        return Some(WorkItem {
            kind: kind.into(),
            repo,
            number,
            url,
        });
    }
    None
}

fn github_url(repo: &str, kind: &str, number: u64) -> String {
    let path = if kind == "pr" { "pull" } else { "issues" };
    format!("https://github.com/{repo}/{path}/{number}")
}

fn valid_repo(repo: &str) -> bool {
    repo.split_once('/').is_some_and(|(owner, name)| {
        [owner, name].iter().all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        })
    })
}

/// sessionWorkItem.ts's explicitHint: "PR #12", "pull request 12", "issue 7".
fn explicit_work_item_hint(message: &str) -> Option<(&'static str, u64)> {
    static PATTERNS: std::sync::LazyLock<[(&str, regex::Regex); 2]> =
        std::sync::LazyLock::new(|| {
            [
                ("pr", r"(?i)\b(?:pr|pull\s+request)\s*#?\s*(\d+)\b"),
                ("issue", r"(?i)\bissue\s*#?\s*(\d+)\b"),
            ]
            .map(|(kind, re)| (kind, regex::Regex::new(re).unwrap()))
        });
    PATTERNS.iter().find_map(|(kind, re)| {
        let number = re.captures(message)?[1].parse::<u64>().ok()?;
        (number > 0).then_some((*kind, number))
    })
}

fn references_current_pr(message: &str) -> bool {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)\b(?:this|the|current)\s+(?:pr|pull\s+request)\b").unwrap()
    });
    RE.is_match(message)
}

/// resolveLinkedWorkItem: a first message's explicit GitHub context, as one
/// stable identity. A URL wins; then a numbered reference (or the title
/// model's hint) in the working copy's repository; then "this PR", meaning
/// the current branch's pull request. Lookups that fail link nothing.
pub fn resolve_work_item(
    message: &str,
    cwd: &Path,
    generated: Option<&crate::session_title::WorkItemHint>,
) -> Option<WorkItem> {
    if let Some(item) = parse_github_work_item(message) {
        return Some(item);
    }
    let hint = explicit_work_item_hint(message).or_else(|| {
        let hint = generated?;
        let kind = match hint.kind.as_str() {
            "pr" => "pr",
            "issue" => "issue",
            _ => return None,
        };
        (hint.number > 0).then_some((kind, hint.number))
    });
    if let Some((kind, number)) = hint {
        let repo = crate::scm::github_repo(cwd)
            .ok()
            .filter(|r| valid_repo(r))?;
        return Some(WorkItem {
            kind: kind.into(),
            url: github_url(&repo, kind, number),
            repo,
            number,
        });
    }
    if !references_current_pr(message) {
        return None;
    }
    let pr = crate::scm::pr_status(cwd).ok()??;
    let number = u64::try_from(pr.number).ok().filter(|&n| n > 0)?;
    let repo = parse_github_work_item(&pr.url)
        .map(|item| item.repo)
        .or_else(|| crate::scm::github_repo(cwd).ok())
        .filter(|r| valid_repo(r))?;
    let url = if pr.url.is_empty() {
        github_url(&repo, "pr", number)
    } else {
        pr.url
    };
    Some(WorkItem {
        kind: "pr".into(),
        repo,
        number,
        url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, min, 0)
            .unwrap()
    }

    #[test]
    fn folders_move_sessions_and_drop_when_emptied() {
        let mut groups = Groups::default();
        let a = groups.create_folder(&[1, 2, 2], "a".into()).unwrap();
        assert_eq!(groups.folders[0].name, "New folder");
        assert_eq!(groups.folders[0].session_ids, vec![1, 2]);
        let b = groups.create_folder(&[2], "b".into()).unwrap();
        assert_eq!(groups.folders[0].name, "New folder 2");
        assert_eq!(groups.folder(&a).unwrap().session_ids, vec![1]);
        groups.toggle_folder(&a);
        groups.add_to_folder(&a, 2);
        assert!(groups.folder(&b).is_none(), "its last session left");
        let folder = groups.folder(&a).unwrap();
        assert_eq!(folder.session_ids, vec![1, 2]);
        assert!(!folder.collapsed, "adding opens the folder");
        groups.rename_folder(&a, "  ");
        groups.rename_folder(&a, " Work ");
        assert_eq!(groups.folder(&a).unwrap().name, "Work");
        groups.remove_sessions(&[1, 2]);
        assert!(groups.folders.is_empty());
    }

    #[test]
    fn list_orders_reminders_folders_then_pins_and_loose_sessions() {
        let mut groups = Groups::default();
        groups.create_folder(&[2, 3], "f".into());
        let visible = [1, 2, 3, 4, 5, 6];
        let list = build_list(
            &visible,
            |id| id == 5 || id == 3,
            &groups,
            &[(6, 20), (3, 10)],
        );
        assert_eq!(
            list,
            vec![
                Entry::Reminders {
                    collapsed: false,
                    sessions: vec![3, 6]
                },
                Entry::Folder {
                    id: "f".into(),
                    sessions: vec![2]
                },
                Entry::Pinned { sessions: vec![5] },
                Entry::Session(1),
                Entry::Session(4),
            ]
        );
        groups.reminders_collapsed = true;
        let list = build_list(&visible, |id| id == 5, &groups, &[(3, 10)]);
        assert_eq!(navigation_ids(&list, false), vec![2, 5, 1, 4, 6]);
        assert_eq!(navigation_ids(&list, true), vec![3, 2, 5, 1, 4, 6]);
    }

    #[test]
    fn reminder_presets_follow_the_local_clock() {
        let monday_noon = at(2026, 10, 19, 12, 5);
        assert_eq!(
            reminder_at("reminder:1h", monday_noon),
            Some(at(2026, 10, 19, 13, 5))
        );
        assert_eq!(
            reminder_at("reminder:evening", monday_noon),
            Some(at(2026, 10, 19, 18, 0))
        );
        assert_eq!(
            reminder_at("reminder:evening", at(2026, 10, 19, 18, 0)),
            None
        );
        assert_eq!(
            reminder_at("reminder:tomorrow", monday_noon),
            Some(at(2026, 10, 20, 9, 0))
        );
        assert_eq!(
            reminder_at("reminder:next-week", monday_noon),
            Some(at(2026, 10, 26, 9, 0))
        );
        assert_eq!(
            reminder_at("reminder:next-week", at(2026, 10, 25, 22, 0)),
            Some(at(2026, 10, 26, 9, 0))
        );
        let presets = reminder_presets(at(2026, 10, 19, 19, 0));
        assert_eq!(presets[0].1, "In 1 hour (20:00)");
        assert!(!presets[2].2, "this evening has passed");
        assert_eq!(format_reminder(monday_noon), "Mon, Oct 19, 12:05");
    }

    #[test]
    fn github_links_parse_issues_and_pull_requests() {
        assert_eq!(
            parse_github_work_item("see https://github.com/acme/app/pull/123/files"),
            Some(WorkItem {
                kind: "pr".into(),
                repo: "acme/app".into(),
                number: 123,
                url: "https://github.com/acme/app/pull/123".into(),
            })
        );
        assert_eq!(
            parse_github_work_item("HTTP://GitHub.com/a/b/Issues/7")
                .unwrap()
                .url,
            "https://github.com/a/b/issues/7"
        );
        for bad in [
            "https://github.com/acme/app/pull/0",
            "https://github.com/acme/app/commit/1",
            "https://github.com/acme/app/pull/12abc",
            "github.com/acme/app/pull/1",
            "https://gitlab.com/acme/app/pull/1",
        ] {
            assert_eq!(parse_github_work_item(bad), None, "{bad}");
        }
    }

    #[test]
    fn first_messages_link_their_explicit_github_context() {
        // A pasted URL needs no repository lookup, whatever the folder is.
        let none = Path::new("/nonexistent/monocode-test");
        let hint = crate::session_title::WorkItemHint {
            kind: "issue".into(),
            number: 9,
        };
        assert_eq!(
            resolve_work_item(
                "hey lets review this pr\n\nhttps://github.com/acme/app/pull/1142 its for the native one",
                none,
                Some(&hint),
            )
            .map(|item| (item.kind, item.repo, item.number)),
            Some(("pr".into(), "acme/app".into(), 1142))
        );
        assert_eq!(resolve_work_item("Fix the sidebar", none, None), None);

        assert_eq!(
            explicit_work_item_hint("look at PR #42 please"),
            Some(("pr", 42))
        );
        assert_eq!(explicit_work_item_hint("pull request 7"), Some(("pr", 7)));
        assert_eq!(explicit_work_item_hint("see Issue#3"), Some(("issue", 3)));
        for text in ["PR #0", "issue tracker", "approach 12", "prs 5"] {
            assert_eq!(explicit_work_item_hint(text), None, "{text}");
        }
        assert!(references_current_pr("review the current PR"));
        assert!(references_current_pr("land this pull request"));
        assert!(!references_current_pr("open a PR for this"));
    }

    #[test]
    fn remote_folder_json_validation_and_local_diff() {
        let valid = RemoteFolder::from_json(&serde_json::json!({
            "id": " f1 ",
            "name": " 机票 ",
            "colorIndex": 2,
            "customColor": " #ff6600 ",
            "updatedAt": 123456
        }))
        .unwrap();
        assert_eq!(valid.id, "f1");
        assert_eq!(valid.name, "机票");
        assert_eq!(valid.color_index, Some(2));
        assert_eq!(valid.custom_color.as_deref(), Some("#ff6600"));
        assert_eq!(valid.updated_at, 123456);

        assert!(RemoteFolder::from_json(&serde_json::json!({"id": "", "name": "x"})).is_none());
        assert!(RemoteFolder::from_json(&serde_json::json!({"id": "x", "name": "   "})).is_none());
        let out_of_range = RemoteFolder::from_json(&serde_json::json!({
            "id": "f2",
            "name": "文档",
            "colorIndex": 9
        }))
        .unwrap();
        assert_eq!(out_of_range.color_index, None);
        assert_eq!(out_of_range.updated_at, 0);

        let mut before = Groups::default();
        before.create_folder(&[1, 2], "f1".into());
        before.rename_folder("f1", "机票");
        let mut collapsed_only = before.clone();
        collapsed_only.toggle_folder("f1");
        collapsed_only.pinned_collapsed = true;
        assert!(diff_local_group_changes(&before, &collapsed_only, 5000).is_empty());

        let mut renamed = before.clone();
        renamed.rename_folder("f1", "航旅");
        let rename_diff = diff_local_group_changes(&before, &renamed, 5000);
        assert_eq!(rename_diff.len(), 2);
        assert!(rename_diff.iter().all(|(_, rf)| rf.as_ref().unwrap().name == "航旅"));

        let mut dissolved = before.clone();
        dissolved.dissolve("f1");
        let dissolve_diff = diff_local_group_changes(&before, &dissolved, 6000);
        assert_eq!(dissolve_diff, vec![(1, None), (2, None)]);
    }

    #[test]
    fn reconcile_remote_folders_converges_preserves_collapsed_and_migrates_legacy() {
        let mut groups = Groups::default();
        groups.folders.push(Folder {
            id: "f-local".into(),
            name: "机票".into(),
            session_ids: vec![10],
            collapsed: true,
            color_index: Some(3),
            custom_color: None,
        });
        let mut legacy = Groups::default();
        legacy.folders.push(Folder {
            id: "f-legacy".into(),
            name: "文档".into(),
            session_ids: vec![11],
            collapsed: false,
            color_index: None,
            custom_color: None,
        });
        let mut synced = HashMap::new();

        // 1. First sync: unsynced desktop & legacy folders queue migration; remote folder creates locally.
        let ios_old = RemoteFolder {
            id: "f-ios".into(),
            name: "旧名字".into(),
            color_index: Some(1),
            custom_color: None,
            updated_at: 100,
        };
        let ios_new = RemoteFolder {
            id: "f-ios".into(),
            name: "新名字".into(),
            color_index: Some(4),
            custom_color: None,
            updated_at: 200,
        };
        let out = reconcile_remote_folders(
            &mut groups,
            Some(&legacy),
            &mut synced,
            &[
                (10, "ag-10".into(), 1000, None),
                (11, "ag-11".into(), 1000, None),
                (12, "ag-12".into(), 1000, Some(ios_old)),
                (13, "ag-13".into(), 1000, Some(ios_new.clone())),
                (14, "ag-14".into(), 1000, None),
            ],
            9000,
        );
        assert!(out.groups_changed);
        assert_eq!(out.to_push.len(), 2);
        assert_eq!(out.to_push[0].1, "ag-10");
        assert_eq!(out.to_push[0].2.as_ref().unwrap().name, "机票");
        assert_eq!(out.to_push[1].1, "ag-11");
        assert_eq!(out.to_push[1].2.as_ref().unwrap().name, "文档");
        // Multi-member folder converges to highest updatedAt ("新名字", color 4)
        let f_ios = groups.folder("f-ios").unwrap();
        assert_eq!(f_ios.name, "新名字");
        assert_eq!(f_ios.color_index, Some(4));
        assert_eq!(f_ios.session_ids, vec![12, 13]);
        assert_eq!(synced.get("ag-14"), Some(&None));

        // 2. Collapse f-ios locally, then receive remote rename -> preserves collapsed=true.
        groups.toggle_folder("f-ios");
        assert!(groups.folder("f-ios").unwrap().collapsed);
        let ios_renamed = RemoteFolder {
            id: "f-ios".into(),
            name: "重命名".into(),
            color_index: Some(5),
            custom_color: None,
            updated_at: 300,
        };
        let out2 = reconcile_remote_folders(
            &mut groups,
            None,
            &mut synced,
            &[(12, "ag-12".into(), 1000, Some(ios_renamed.clone())), (13, "ag-13".into(), 1000, None)],
            9100,
        );
        assert!(out2.groups_changed);
        let f_ios = groups.folder("f-ios").unwrap();
        assert_eq!(f_ios.name, "重命名");
        assert!(f_ios.collapsed, "remote update must preserve local collapsed state");
        // ag-13 was previously synced in f-ios and is now None remotely -> removed without resurrecting!
        assert_eq!(f_ios.session_ids, vec![12]);
        assert_eq!(groups.folder_of(13), None);
        assert_eq!(synced.get("ag-13"), Some(&None));
        assert!(out2.to_push.is_empty());
    }

    #[test]
    fn pinned_order_reorders_persists_preserves_hidden_and_does_not_push_remote_folders() {
        // Backwards compatibility: missing `pinned_order` deserializes cleanly.
        let legacy: Groups = serde_json::from_str(
            r#"{"folders":[],"pinned_collapsed":false,"reminders_collapsed":false}"#,
        )
        .unwrap();
        assert!(legacy.pinned_order.is_empty());

        let mut groups = Groups::default();
        let before = groups.clone();
        // No-op drop (1 is already immediately before 2).
        assert!(!groups.reorder_pinned(&[1, 2, 3], 1, 2, false));
        assert!(groups.pinned_order.is_empty());

        // Move 3 above 1.
        assert!(groups.reorder_pinned(&[1, 2, 3], 3, 1, false));
        assert_eq!(groups.pinned_order, vec![3, 1, 2]);
        // Reordering pins must not trigger Paseo folder sync pushes.
        assert!(diff_local_group_changes(&before, &groups, 1000).is_empty());

        // Even when `visible` recency changes (2 updated most recently), custom pin order holds.
        let entries = build_list(&[2, 1, 3, 4], |id| id <= 3, &groups, &[]);
        assert_eq!(
            entries,
            vec![
                Entry::Pinned {
                    sessions: vec![3, 1, 2]
                },
                Entry::Session(4),
            ]
        );

        // Newly pinned session 5 leads ahead of previously ordered pins.
        let entries = build_list(&[5, 2, 1, 3], |id| matches!(id, 1 | 2 | 3 | 5), &groups, &[]);
        assert_eq!(
            entries,
            vec![Entry::Pinned {
                sessions: vec![5, 3, 1, 2]
            }]
        );

        // Scoped reorder preserves hidden pinned session (1 is absent from current_pins).
        assert!(groups.reorder_pinned(&[5, 3, 2], 5, 2, true));
        assert_eq!(groups.pinned_order, vec![3, 2, 1, 5]);

        // Unpinning removes from pinned_order; remote folder reconcile preserves remaining pinned_order.
        assert!(groups.remove_pinned(&[2]));
        assert_eq!(groups.pinned_order, vec![3, 1, 5]);
        let mut synced = HashMap::new();
        let _ = reconcile_remote_folders(
            &mut groups,
            None,
            &mut synced,
            &[(99, "ag-99".into(), 1000, None)],
            2000,
        );
        assert_eq!(groups.pinned_order, vec![3, 1, 5]);
    }
}
