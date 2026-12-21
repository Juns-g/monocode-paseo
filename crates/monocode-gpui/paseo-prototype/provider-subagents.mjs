// Provider-native subagent helpers for Monocode Paseo Prototype.
// Bridges Paseo 0.22.0+ `agent.provider_subagents.*` (Antigravity invoke_subagent,
// Claude Code Agent, Codex collab, OpenCode subagents) into Monocode's descendant
// tree and read-only session sync pipeline without polluting top-level chats.

export const PROVIDER_SUBAGENT_PREFIX = 'paseo-subagent:';

const stamp = value => {
  const n = typeof value === 'number' ? value : Date.parse(value);
  return Number.isFinite(n) ? n : 0;
};

const nonEmpty = value => {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
};

export function formatProviderSubagentId(parentAgentId, subagentId) {
  return `${PROVIDER_SUBAGENT_PREFIX}${parentAgentId}:${subagentId}`;
}

export function parseProviderSubagentId(sessionId) {
  if (typeof sessionId !== 'string' || !sessionId.startsWith(PROVIDER_SUBAGENT_PREFIX)) {
    return null;
  }
  const rest = sessionId.slice(PROVIDER_SUBAGENT_PREFIX.length);
  const split = rest.indexOf(':');
  if (split <= 0 || split >= rest.length - 1) return null;
  const parentAgentId = rest.slice(0, split);
  const subagentId = rest.slice(split + 1);
  return {parentAgentId, subagentId};
}

export function mapProviderSubagentStatus(descriptor) {
  if (descriptor?.archivedAt) return 'archived';
  if (descriptor?.status === 'running') return 'running';
  if (descriptor?.status === 'failed') return 'error';
  return 'done';
}

export function mapProviderSubagentBucket(descriptor) {
  if (descriptor?.status === 'running') return 'running';
  if (descriptor?.status === 'failed') return 'failed';
  return 'done';
}

const GENERIC_SUBAGENT_TITLES = new Set([
  'general-purpose',
  'explore',
  'plan',
  'subagent',
  'agent',
  'task',
]);

export function providerSubagentTitle(descriptor) {
  const title = nonEmpty(descriptor?.title);
  const description = nonEmpty(descriptor?.description);
  if (title && description && GENERIC_SUBAGENT_TITLES.has(title.toLowerCase())) {
    return description;
  }
  return title || description || nonEmpty(descriptor?.subtitle) || 'Subagent';
}

export function providerSubagentSupportsList(client) {
  return typeof client?.listProviderSubagents === 'function';
}

export function providerSubagentSupportsTimeline(client) {
  if (typeof client?.fetchProviderSubagentTimeline !== 'function') return false;
  const info = client.getLastServerInfoMessage?.();
  if (!info?.features) return true;
  return info.features.projectedSubagentTimeline === true;
}

export function normalizeProviderSubagentRows(rows) {
  if (!Array.isArray(rows)) return [];
  return rows.map(row => {
    const seq = Number.isSafeInteger(row?.seq) ? row.seq : 0;
    return {
      ...row,
      seq,
      seqStart: Number.isSafeInteger(row?.seqStart) ? row.seqStart : seq,
      seqEnd: Number.isSafeInteger(row?.seqEnd) ? row.seqEnd : seq,
    };
  });
}

export function buildProviderSubagentSummary({
  parentEntry,
  descriptor,
  serverId,
  projectId,
  harnessName,
}) {
  const parentAgentId = descriptor.parentAgentId || parentEntry.agent.id;
  const syntheticId = formatProviderSubagentId(parentAgentId, descriptor.id);
  const provider = harnessName(descriptor.provider || parentEntry.agent.provider || '');
  const cwd = nonEmpty(descriptor.cwd) || parentEntry.agent.cwd || parentEntry.project.checkout.cwd;
  const running = descriptor.status === 'running';
  return {
    id: syntheticId,
    projectId,
    title: providerSubagentTitle(descriptor),
    harness: provider,
    cwd,
    model: `${provider}:`,
    runtimeMode: 'full-access',
    createdAt: stamp(descriptor.createdAt),
    updatedAt: stamp(descriptor.updatedAt),
    status: running ? 'running' : 'idle',
    needsInput: false,
    pinned: false,
    archived: Boolean(descriptor.archivedAt),
    paseoWorkspaceAnchor: false,
    paseoWorkspaceId: parentEntry.agent.workspaceId ?? null,
    paseoParentAgentId: parentAgentId,
    paseoArchiveParentAgentId: parentAgentId,
    paseoSubagentParentId: parentAgentId,
    paseoSubagentParentServerId: serverId ?? null,
    paseoBucket: mapProviderSubagentBucket(descriptor),
    paseoStatusEnteredAt: stamp(descriptor.updatedAt) || stamp(descriptor.createdAt),
    paseoProviderSubagent: true,
    paseoProviderSubagentId: descriptor.id,
    paseoToolCallId: nonEmpty(descriptor.toolCallId),
    readOnly: true,
    branch: parentEntry.project.checkout.currentBranch,
    providerSessionId: null,
  };
}
