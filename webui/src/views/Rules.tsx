import { createSignal, createEffect, For, Show } from 'solid-js';
import { store } from '@/lib/store';
import {
  listRules,
  putRule,
  deleteRule,
  quickMock,
  listRuleTransactions,
  rollbackRuleTransaction,
  commitRuleTransaction,
} from '@/lib/api';
import { formatTtlRemaining } from '@/lib/ruleDiff';
import type { Rule, RuleTransactionInfo } from '@/types/api';

const EMPTY_RULE: Rule = {
  id: '',
  name: 'new-rule',
  active: true,
  stage: 'RequestHeaders',
  priority: 0,
  termination: 'Continue',
  filter: { type: 'All' },
  actions: [],
};

export default function RulesView() {
  const [rules, setRules] = createSignal<Rule[]>([]);
  const [transactions, setTransactions] = createSignal<RuleTransactionInfo[]>([]);
  const [selectedId, setSelectedId] = createSignal<string | null>(null);
  const [editorContent, setEditorContent] = createSignal('');
  const [error, setError] = createSignal('');
  const [editingNew, setEditingNew] = createSignal(false);

  // Quick mock form
  const [mockUrl, setMockUrl] = createSignal('');
  const [mockStatus, setMockStatus] = createSignal(200);
  const [mockBody, setMockBody] = createSignal('');

  createEffect(() => {
    if (store.state.activeView === 'rules') {
      refreshRules();
    }
  });

  async function refreshRules() {
    try {
      const [list, txList] = await Promise.all([
        listRules(),
        listRuleTransactions().catch(() => ({ count: 0, transactions: [] })),
      ]);
      setRules(list);
      setTransactions(txList.transactions);
    } catch {}
  }

  async function handleRollbackTx(txId: string) {
    setError('');
    try {
      await rollbackRuleTransaction(txId);
      refreshRules();
    } catch (e: unknown) {
      setError(String(e));
    }
  }

  async function handleCommitTx(txId: string) {
    setError('');
    try {
      await commitRuleTransaction(txId);
      refreshRules();
    } catch (e: unknown) {
      setError(String(e));
    }
  }

  function selectRule(rule: Rule) {
    setSelectedId(rule.id);
    setEditingNew(false);
    setEditorContent(JSON.stringify(rule, null, 2));
    setError('');
  }

  function newRule() {
    setSelectedId(null);
    setEditingNew(true);
    setEditorContent(JSON.stringify(EMPTY_RULE, null, 2));
    setError('');
  }

  async function handleSave() {
    setError('');
    try {
      const rule: Rule = JSON.parse(editorContent());
      if (!rule.id) rule.id = 'rule-' + Math.random().toString(36).slice(2, 10);
      await putRule(rule);
      setEditorContent(JSON.stringify(rule, null, 2));
      setSelectedId(rule.id);
      setEditingNew(false);
      refreshRules();
    } catch (e: unknown) {
      if (e instanceof SyntaxError) {
        setError('Invalid JSON: ' + e.message);
      } else {
        setError(String(e));
      }
    }
  }

  async function handleDelete() {
    const id = selectedId();
    if (!id) return;
    try {
      await deleteRule(id);
      setSelectedId(null);
      setEditorContent('');
      refreshRules();
    } catch (e: unknown) {
      setError(String(e));
    }
  }

  async function handleToggleActive(rule: Rule) {
    try {
      const updated = { ...rule, active: !rule.active };
      await putRule(updated);
      refreshRules();
    } catch {}
  }

  async function handleQuickMock() {
    if (!mockUrl().trim()) return;
    try {
      await quickMock({
        url_pattern: mockUrl().trim(),
        status: mockStatus(),
        body: mockBody() || undefined,
      });
      setMockUrl('');
      setMockBody('');
      refreshRules();
    } catch (e: unknown) {
      setError(String(e));
    }
  }

  function handleKeyDown(e: KeyboardEvent) {
    if ((e.metaKey || e.ctrlKey) && e.key === 's') {
      e.preventDefault();
      handleSave();
    }
  }

  return (
    <div class="h-full flex">
      {/* Left: Rule list */}
      <div class="w-[35%] min-w-[220px] flex flex-col border-r border-border">
        <div class="p-2 border-b border-border flex gap-1">
          <button
            class="flex-1 px-2 py-1 bg-accent/20 text-accent text-xs rounded hover:bg-accent/30 transition-colors"
            onClick={newRule}
          >
            + New Rule
          </button>
        </div>

        {/* Quick Mock */}
        <div class="p-2 border-b border-border space-y-1">
          <span class="text-[12px] text-text-dim font-bold">Quick Mock</span>
          <input
            class="w-full bg-surface border border-border rounded px-2 py-1 text-xs text-text placeholder-text-dim"
            placeholder="URL pattern"
            value={mockUrl()}
            onInput={(e) => setMockUrl(e.currentTarget.value)}
          />
          <div class="flex gap-1">
            <input
              class="w-16 bg-surface border border-border rounded px-2 py-1 text-xs text-text"
              type="number"
              value={mockStatus()}
              onChange={(e) => setMockStatus(parseInt(e.currentTarget.value))}
            />
            <input
              class="flex-1 bg-surface border border-border rounded px-2 py-1 text-xs text-text placeholder-text-dim"
              placeholder="Body (optional)"
              value={mockBody()}
              onInput={(e) => setMockBody(e.currentTarget.value)}
            />
          </div>
          <button
            class="w-full px-2 py-1 rounded bg-accent/20 text-accent text-[13px] font-semibold hover:bg-accent/30 transition-colors disabled:opacity-50"
            disabled={mockUrl().trim() === ''}
            title="Create a rule that answers matching requests with this response"
            onClick={handleQuickMock}
          >
            Mock
          </button>
        </div>

        {/* Active temporary rule transactions */}
        <Show when={transactions().length > 0}>
          <div class="p-2 border-b border-border bg-warn/5 space-y-1.5">
            <div class="flex items-center justify-between text-[12px]">
              <span class="font-bold text-warn">
                Temporary Rules ({transactions().length})
              </span>
              <button
                class="text-[11px] text-text-dim hover:text-text"
                onClick={refreshRules}
              >
                Refresh
              </button>
            </div>
            <For each={transactions()}>
              {(tx) => (
                <div class="rounded border border-warn/30 bg-surface p-1.5 space-y-1 text-[11px]">
                  <div class="flex items-center justify-between gap-1">
                    <span class="font-mono text-text truncate" title={tx.rule_ids.join(', ')}>
                      {tx.rule_ids.join(', ')}
                    </span>
                    <span class="shrink-0 text-warn">
                      {formatTtlRemaining(tx.expires_at_ms)}
                    </span>
                  </div>
                  <Show when={tx.note}>
                    <div class="text-text-dim truncate">{tx.note}</div>
                  </Show>
                  <div class="flex gap-1">
                    <button
                      class="flex-1 px-1.5 py-0.5 rounded bg-accent/20 text-accent hover:bg-accent/30 font-semibold"
                      onClick={() => handleCommitTx(tx.transaction_id)}
                      title="Keep these rules permanently and cancel auto-rollback"
                    >
                      Commit
                    </button>
                    <button
                      class="flex-1 px-1.5 py-0.5 rounded bg-error/20 text-error hover:bg-error/30 font-semibold"
                      onClick={() => handleRollbackTx(tx.transaction_id)}
                      title="Remove these temporary rules and restore prior rules"
                    >
                      Rollback
                    </button>
                  </div>
                </div>
              )}
            </For>
          </div>
        </Show>

        {/* Rule list */}
        <div class="flex-1 overflow-y-auto">
          <Show when={rules().length === 0}>
            <div class="p-3 text-[13px] text-text-dim leading-relaxed">
              No rules yet.
              <br />
              Use <span class="text-accent">+ New Rule</span> for a full rule, or Quick Mock above to
              answer a pattern with a fixed response.
            </div>
          </Show>
          <For each={rules()}>
            {(rule) => (
              <div
                role="button"
                tabIndex={0}
                class={`w-full text-left p-2 border-b border-border/30 text-xs transition-colors cursor-pointer ${
                  selectedId() === rule.id ? 'bg-accent/15 text-text' : 'hover:bg-hover text-text-dim'
                }`}
                onClick={() => selectRule(rule)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault();
                    selectRule(rule);
                  }
                }}
              >
                <div class="flex items-center gap-2">
                  <button
                    type="button"
                    class={`w-2.5 h-2.5 rounded-full shrink-0 ${rule.active ? 'bg-success' : 'bg-text-faint'}`}
                    onClick={(e) => {
                      e.stopPropagation();
                      handleToggleActive(rule);
                    }}
                    title={rule.active ? 'Active — click to disable' : 'Disabled — click to enable'}
                    aria-label={rule.active ? 'Disable rule' : 'Enable rule'}
                  />
                  <span class="font-bold">{rule.name}</span>
                </div>
                <div class="flex gap-2 mt-0.5 text-[12px] text-text-dim">
                  <span>{rule.stage}</span>
                  <span>P:{rule.priority}</span>
                  <span>{rule.termination}</span>
                </div>
              </div>
            )}
          </For>
        </div>
      </div>

      {/* Right: JSON Editor */}
      <div class="flex-1 flex flex-col min-w-0">
        <div class="h-7 flex items-center px-2 bg-surface border-b border-border shrink-0 text-xs gap-2">
          <span class="text-accent font-bold">{editingNew() ? 'New Rule' : selectedId() ?? 'No selection'}</span>
          <div class="flex-1" />
          <Show when={selectedId() && !editingNew()}>
            <button
              class="px-2 py-0.5 text-error/70 hover:text-error text-[12px] transition-colors"
              onClick={handleDelete}
            >
              Delete
            </button>
          </Show>
          <button
            class="px-3 py-0.5 bg-accent/20 text-accent text-[12px] rounded hover:bg-accent/30 transition-colors"
            onClick={handleSave}
          >
            Save (Cmd+S)
          </button>
        </div>

        <textarea
          class="flex-1 bg-transparent text-text font-mono text-xs p-3 resize-none focus:outline-none"
          value={editorContent()}
          onInput={(e) => setEditorContent(e.currentTarget.value)}
          onKeyDown={handleKeyDown}
          placeholder={JSON.stringify(EMPTY_RULE, null, 2)}
          spellcheck={false}
        />

        <Show when={error()}>
          <div class="p-2 bg-error/10 border-t border-error/30 text-error text-xs">{error()}</div>
        </Show>
      </div>
    </div>
  );
}
