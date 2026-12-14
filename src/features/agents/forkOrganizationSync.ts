/**
 * Fork #1123: upstream's task organization sync (upstream PR 9947) can overwrite a desktop's
 * groups and pins: a desktop that opened a project twice without a list publishes an empty one
 * that wins over another desktop's first migration, and switching projects drops edits still
 * queued behind an unanswered write. Off by default: each desktop keeps its list in its own
 * localStorage as before, as when the host has no `agentOrganize`. Drop once upstream fixes both.
 */
export const forkOrganizationSync = { upstream: false };
