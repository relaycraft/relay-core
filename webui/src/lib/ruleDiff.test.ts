import { describe, expect, it } from 'vitest';
import { formatTtlRemaining, summarizeMutationDiff } from './ruleDiff';

describe('ruleDiff helpers', () => {
  it('summarizes no-change and complex mutation diffs', () => {
    expect(
      summarizeMutationDiff({
        flow_id: 'f1',
        dry_run: true,
        has_changes: false,
        terminated: false,
      }),
    ).toBe('No changes under current rules.');

    expect(
      summarizeMutationDiff({
        flow_id: 'f1',
        dry_run: true,
        has_changes: true,
        matched_rules: ['r1', 'r2'],
        terminated: true,
        terminated_by: 'r2',
        termination_reason: 'Mock',
        request: {
          headers_added: [['X-A', '1']],
          body_changed: false,
        },
        response: {
          status_changed: [200, 429],
          body_changed: true,
        },
      }),
    ).toBe('2 rules matched · terminated by r2 (Mock), 1 req header, status 200 → 429, resp body changed');
  });

  it('formats remaining TTL cleanly', () => {
    expect(formatTtlRemaining(null, 1000)).toBe('no expiry');
    expect(formatTtlRemaining(1000, 2000)).toBe('expiring');
    expect(formatTtlRemaining(46_000, 1000)).toBe('45s left');
    expect(formatTtlRemaining(121_000, 1000)).toBe('2m left');
    expect(formatTtlRemaining(126_000, 1000)).toBe('2m 5s left');
  });
});
