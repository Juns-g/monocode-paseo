use std::path::PathBuf;

/// Sent by Conversation when the user sends a prompt with 2..=4 models selected via Shift-click.
#[derive(Clone, Debug)]
pub(crate) struct FanOutPrompt {
    pub(crate) source_session_id: i64,
    pub(crate) cwd: String,
    pub(crate) source_workspace_id: Option<String>,
    pub(crate) source_worktree_cwd: Option<String>,
    pub(crate) replace_source_with_first: bool,
    pub(crate) prompt: String,
    pub(crate) attachments: Vec<PathBuf>,
    pub(crate) targets: Vec<crate::pickers::FanOutTarget>,
    pub(crate) per_model_worktree: bool,
    pub(crate) fork_context: Option<ForkContextSeed>,
}

/// Seed payload attached to a newly forked session (non-destructive).
#[derive(Clone, Debug)]
pub(crate) struct ForkContextSeed {
    pub(crate) title: Option<String>,
    pub(crate) text: String,
    pub(crate) item_count: usize,
    pub(crate) source_provider: String,
    pub(crate) is_remote_paseo: bool,
}

/// Sent by Conversation when the user chooses "Fork from here" on a turn.
#[derive(Clone, Debug)]
pub(crate) struct ForkSessionRequest {
    pub(crate) source_session_id: i64,
    pub(crate) cwd: String,
    pub(crate) source_workspace_id: Option<String>,
    pub(crate) provider: String,
    pub(crate) model: Option<String>,
    pub(crate) new_worktree: bool,
    pub(crate) seed: ForkContextSeed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ArchiveSubagentTarget {
    pub(crate) server_id: Option<String>,
    pub(crate) agent_id: String,
}

/// Sent by the subagent popover "Archive finished" action.
#[derive(Clone, Debug)]
pub(crate) struct ArchiveSubagentsRequest {
    pub(crate) targets: Vec<ArchiveSubagentTarget>,
}
