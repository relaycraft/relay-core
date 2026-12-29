import type { FlowMutationDiff } from '@/types/api';

/** One-line summary of a dry-run rule simulation diff. */
export function summarizeMutationDiff(diff: FlowMutationDiff): string {
  if (!diff.has_changes) {
    return 'No changes under current rules.';
  }
  const parts: string[] = [];
  if (diff.terminated) {
    const by = diff.terminated_by ?? 'rule';
    const reason = diff.termination_reason ?? 'Terminated';
    parts.push(`terminated by ${by} (${reason})`);
  }
  const req = diff.request;
  if (req) {
    if (req.method_changed) parts.push(`method ${req.method_changed[0]} → ${req.method_changed[1]}`);
    if (req.url_changed) parts.push('URL rewritten');
    const reqHdrs =
      (req.headers_added?.length ?? 0) +
      (req.headers_removed?.length ?? 0) +
      (req.headers_changed?.length ?? 0);
    if (reqHdrs > 0) parts.push(`${reqHdrs} req header${reqHdrs === 1 ? '' : 's'}`);
    if (req.body_changed) parts.push('req body changed');
  }
  const res = diff.response;
  if (res) {
    if (res.status_changed) {
      parts.push(`status ${res.status_changed[0] ?? '-'} → ${res.status_changed[1] ?? '-'}`);
    }
    const resHdrs =
      (res.headers_added?.length ?? 0) +
      (res.headers_removed?.length ?? 0) +
      (res.headers_changed?.length ?? 0);
    if (resHdrs > 0) parts.push(`${resHdrs} resp header${resHdrs === 1 ? '' : 's'}`);
    if (res.body_changed) parts.push('resp body changed');
  }
  if ((diff.tags_added?.length ?? 0) > 0) {
    parts.push(`+${diff.tags_added!.length} tag${diff.tags_added!.length === 1 ? '' : 's'}`);
  }
  const matched = diff.matched_rules?.length ?? 0;
  const prefix = matched > 0 ? `${matched} rule${matched === 1 ? '' : 's'} matched` : 'Changed';
  return parts.length > 0 ? `${prefix} · ${parts.join(', ')}` : prefix;
}

/** Human-readable remaining TTL for a temporary rule transaction. */
export function formatTtlRemaining(
  expiresAtMs: number | null | undefined,
  nowMs: number = Date.now(),
): string {
  if (expiresAtMs == null) return 'no expiry';
  const remainingSec = Math.ceil((expiresAtMs - nowMs) / 1000);
  if (remainingSec <= 0) return 'expiring';
  if (remainingSec < 60) return `${remainingSec}s left`;
  const mins = Math.floor(remainingSec / 60);
  const secs = remainingSec % 60;
  return secs > 0 ? `${mins}m ${secs}s left` : `${mins}m left`;
}
