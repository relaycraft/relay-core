import { createSignal, createEffect, Show, For } from 'solid-js';
import { store } from '@/lib/store';
import { getPolicy, patchPolicy, listListeners, startListener, stopListener } from '@/lib/api';
import { showTunnels, setShowTunnels } from '@/lib/tunnels';
import type { ListenerStatus, ProxyPolicy } from '@/types/api';
import { verificationIsInsecure, verificationLabel } from '@/lib/policy';

/** Bytes the way a person reads them: `10485760 bytes` is `10 MiB`. */
function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return String(bytes);
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const shown = value >= 10 || Number.isInteger(value) ? Math.round(value) : Number(value.toFixed(1));
  return `${shown} ${units[unit]}`;
}

/** Milliseconds the way a person reads them: `30000 ms` is `30 s`. */
function formatMillis(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return String(ms);
  if (ms < 1000) return `${ms} ms`;
  const seconds = ms / 1000;
  return `${Number.isInteger(seconds) ? seconds : seconds.toFixed(1)} s`;
}

export default function SettingsView() {
  const [tunnels, setTunnels] = createSignal(showTunnels());
  const [policy, setPolicy] = createSignal<ProxyPolicy | null>(null);
  const [error, setError] = createSignal('');
  const [saved, setSaved] = createSignal(false);
  const [loading, setLoading] = createSignal(true);

  // Managed listeners (forward & HTTP/HTTPS reverse proxy)
  const [listeners, setListeners] = createSignal<ListenerStatus[]>([]);
  const [listenerId, setListenerId] = createSignal('api-rev');
  const [listenerPort, setListenerPort] = createSignal('8443');
  const [listenerUpstream, setListenerUpstream] = createSignal('http://127.0.0.1:3000');
  const [listenerTls, setListenerTls] = createSignal(false);
  const [listenerTlsDomain, setListenerTlsDomain] = createSignal('localhost');
  const [listenerPreserveHost, setListenerPreserveHost] = createSignal(false);
  const [listenerBusy, setListenerBusy] = createSignal(false);
  const [listenerMsg, setListenerMsg] = createSignal('');

  createEffect(() => {
    if (store.state.activeView === 'settings') {
      void loadPolicy();
      void refreshListeners();
    }
  });

  async function refreshListeners() {
    try {
      setListeners(await listListeners());
    } catch (e: unknown) {
      setListenerMsg(`Failed to load listeners: ${String(e)}`);
    }
  }

  async function handleStartReverseListener(e: Event) {
    e.preventDefault();
    setListenerBusy(true);
    setListenerMsg('');
    try {
      const port = Number.parseInt(listenerPort(), 10);
      if (!Number.isFinite(port) || port < 0 || port > 65535) {
        throw new Error('Port must be between 0 and 65535');
      }
      const created = await startListener({
        id: listenerId().trim() || `rev-${Date.now()}`,
        port,
        mode: {
          type: 'reverse',
          upstream: listenerUpstream().trim(),
          preserve_host: listenerPreserveHost(),
          tls: listenerTls(),
          tls_domain: listenerTls() ? listenerTlsDomain().trim() || 'localhost' : undefined,
        },
      });
      setListenerMsg(
        `Started ${created.id} on :${created.port} (${listenerTls() ? 'HTTPS' : 'HTTP'} reverse)`,
      );
      await refreshListeners();
    } catch (err: unknown) {
      setListenerMsg(`Error: ${String(err)}`);
    } finally {
      setListenerBusy(false);
    }
  }

  async function handleStopListener(id: string) {
    setListenerBusy(true);
    setListenerMsg('');
    try {
      await stopListener(id);
      setListenerMsg(`Stopped listener ${id}`);
      await refreshListeners();
    } catch (err: unknown) {
      setListenerMsg(`Error: ${String(err)}`);
    } finally {
      setListenerBusy(false);
    }
  }

  async function loadPolicy() {
    setLoading(true);
    setError('');
    try {
      setPolicy(await getPolicy());
    } catch (e: unknown) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }

  /**
   * Show or hide the CONNECT flows that opened tunnels.
   *
   * Hiding is local — the rows are dropped from the list. Showing needs the server, because the rows
   * are not in the client any more; `location.reload()` is deliberately not used, so the reader
   * keeps their place in the app while the list catches up.
   */
  function toggleTunnels() {
    const next = !tunnels();
    setTunnels(next);
    setShowTunnels(next);
    if (next) {
      // The flags ride on the list request, so a reload of the page's flows is what surfaces them.
      store.requestFlowReload();
    } else {
      store.hideTunnels();
    }
  }

  async function toggleRedaction() {
    const p = policy();
    if (!p) return;
    setError('');
    setSaved(false);
    try {
      const updated = await patchPolicy({
        redaction: { enabled: !p.redaction.enabled },
      });
      setPolicy(updated);
      setSaved(true);
    } catch (e: unknown) {
      setError(String(e));
    }
  }

  async function toggleRedactBodies() {
    const p = policy();
    if (!p) return;
    setError('');
    setSaved(false);
    try {
      const updated = await patchPolicy({
        redaction: { redact_bodies: !p.redaction.redact_bodies },
      });
      setPolicy(updated);
      setSaved(true);
    } catch (e: unknown) {
      setError(String(e));
    }
  }

  return (
    <div class="h-full overflow-y-auto p-4 text-[13px] max-w-2xl mx-auto">
      <h2 class="text-accent font-bold mb-3">Proxy Policy</h2>

      <Show when={loading()} fallback={
        <Show when={policy()} fallback={<div class="text-text-dim">Failed to load policy.</div>}>
          {(p) => (
            <div class="space-y-4">
              <section class="border border-border/60 rounded-md overflow-hidden">
                <h3 class="px-2 py-1 text-[12px] font-bold text-text-dim uppercase tracking-wide bg-surface-alt border-b border-border/60">
                  Redaction
                </h3>
                <div class="p-3 space-y-2">
                <label class="flex items-center gap-2 cursor-pointer">
                  <input
                    type="checkbox"
                    class="accent-accent w-3.5 h-3.5"
                    checked={p().redaction.enabled}
                    onChange={toggleRedaction}
                  />
                  <span>Enable header/query redaction</span>
                </label>
                <label class="flex items-center gap-2 cursor-pointer">
                  <input
                    type="checkbox"
                    class="accent-accent w-3.5 h-3.5"
                    checked={p().redaction.redact_bodies}
                    onChange={toggleRedactBodies}
                  />
                  <span>Redact request/response bodies</span>
                </label>
                </div>
              </section>

              <section class="border border-border/60 rounded-md overflow-hidden">
                <h3 class="px-2 py-1 text-[12px] font-bold text-text-dim uppercase tracking-wide bg-surface-alt border-b border-border/60">
                  Flow list
                </h3>
                <div class="p-3 space-y-2">
                  <label class="flex items-center gap-2 cursor-pointer">
                    <input
                      type="checkbox"
                      class="accent-accent w-3.5 h-3.5"
                      checked={tunnels()}
                      onChange={toggleTunnels}
                    />
                    <span>Show CONNECT tunnels</span>
                  </label>
                  <p class="text-text-dim text-[12px]">
                    A tunnel is recorded either way — the requests inside it point back at it — but
                    one row per HTTPS destination is left out of the list unless asked for.
                  </p>
                </div>
              </section>

              <section class="border border-border/60 rounded-md overflow-hidden">
                <h3 class="px-2 py-1 text-[12px] font-bold text-text-dim uppercase tracking-wide bg-surface-alt border-b border-border/60">
                  TLS
                </h3>
                <div class="grid grid-cols-[minmax(0,12rem)_1fr] gap-x-3 gap-y-1 p-3">
                  <span class="text-text-dim">Target verification</span>
                  <span class={verificationIsInsecure(p()) ? 'text-error font-bold' : ''}>
                    {verificationLabel(p())}
                  </span>
                  <span class="text-text-dim">Upstream mTLS certs</span>
                  <span>
                    {(p().upstream_tls?.client_certs?.length ?? 0) > 0
                      ? `${p().upstream_tls!.client_certs!.length} host rule(s): ${p()
                          .upstream_tls!.client_certs!.map((c) => c.host)
                          .join(', ')}`
                      : 'none'}
                  </span>
                </div>
                <Show when={p().upstream_tls?.verification.mode === 'insecure'}>
                  <p class="px-3 pb-3 text-error text-[12px]">
                    Certificate verification is DISABLED
                    {p().upstream_tls?.verification.mode === 'insecure'
                      ? `: ${(p().upstream_tls?.verification as { reason: string }).reason}`
                      : ''}
                    . Any certificate presented by a target is accepted.
                  </p>
                </Show>
              </section>

              <section class="border border-border/60 rounded-md overflow-hidden">
                <h3 class="px-2 py-1 text-[12px] font-bold text-text-dim uppercase tracking-wide bg-surface-alt border-b border-border/60">
                  Runtime
                </h3>
                <div class="grid grid-cols-[minmax(0,12rem)_1fr] gap-x-3 gap-y-1 p-3">
                  <span class="text-text-dim">Max body size</span>
                  <span class="tabular-nums">{formatBytes(p().max_body_size)}</span>
                  <span class="text-text-dim">Body inspect budget</span>
                  <span class="tabular-nums">{formatBytes(p().rule_body_inspect_budget)}</span>
                  <span class="text-text-dim">Request timeout</span>
                  <span class="tabular-nums">{formatMillis(p().request_timeout_ms)}</span>
                  <span class="text-text-dim">Transparent proxy</span>
                  <span>{p().transparent_enabled ? 'enabled' : 'disabled'}</span>
                  <span class="text-text-dim">Upstream</span>
                  <span>{p().upstream?.proxy_url ?? 'none'}</span>
                  <span class="text-text-dim">API Schema</span>
                  <a
                    href="/api/v1/openapi.json"
                    target="_blank"
                    rel="noreferrer"
                    class="text-accent hover:underline font-mono"
                  >
                    /api/v1/openapi.json (OpenAPI 3.1)
                  </a>
                </div>
              </section>

              <section class="border border-border/60 rounded-md overflow-hidden">
                <div class="flex items-center justify-between px-2 py-1 bg-surface-alt border-b border-border/60">
                  <h3 class="text-[12px] font-bold text-text-dim uppercase tracking-wide">
                    Managed Listeners
                  </h3>
                  <button
                    type="button"
                    class="text-[11px] text-accent hover:underline"
                    onClick={() => void refreshListeners()}
                  >
                    Refresh
                  </button>
                </div>
                <div class="p-3 space-y-3">
                  <Show
                    when={listeners().length > 0}
                    fallback={
                      <p class="text-text-dim text-[12px]">
                        No managed reverse/forward listeners running. Start one below to expose an
                        HTTP or HTTPS reverse proxy alongside the primary proxy.
                      </p>
                    }
                  >
                    <div class="divide-y divide-border/40 border border-border/50 rounded">
                      <For each={listeners()}>
                        {(item) => (
                          <div class="flex items-center justify-between gap-2 px-2.5 py-1.5 text-[12px]">
                            <div class="min-w-0">
                              <span class="font-mono font-semibold text-text">{item.id}</span>
                              <span class="mx-1.5 text-text-dim">:{item.port}</span>
                              <span
                                class={`px-1.5 py-0.5 rounded text-[10px] font-semibold ${
                                  item.state === 'running'
                                    ? 'bg-success/15 text-success'
                                    : 'bg-surface-alt text-text-dim'
                                }`}
                              >
                                {item.state}
                              </span>
                              <Show when={item.mode.type === 'reverse'}>
                                {(() => {
                                  const rev = item.mode as Extract<
                                    ListenerStatus['mode'],
                                    { type: 'reverse' }
                                  >;
                                  return (
                                    <span class="ml-1.5 font-mono text-text-dim">
                                      {rev.tls ? 'HTTPS' : 'HTTP'} → {rev.upstream}
                                    </span>
                                  );
                                })()}
                              </Show>
                            </div>
                            <Show when={item.state === 'running'}>
                              <button
                                type="button"
                                disabled={listenerBusy()}
                                class="px-2 py-0.5 rounded border border-error/40 text-error hover:bg-error/10 text-[11px]"
                                onClick={() => void handleStopListener(item.id)}
                              >
                                Stop
                              </button>
                            </Show>
                          </div>
                        )}
                      </For>
                    </div>
                  </Show>

                  <form
                    onSubmit={(e) => void handleStartReverseListener(e)}
                    class="grid grid-cols-2 gap-2 pt-2 border-t border-border/40 text-[12px]"
                  >
                    <label class="space-y-0.5">
                      <span class="text-text-dim">Listener ID</span>
                      <input
                        type="text"
                        value={listenerId()}
                        onInput={(e) => setListenerId(e.currentTarget.value)}
                        class="w-full px-2 py-1 rounded bg-surface border border-border font-mono"
                        placeholder="api-rev"
                      />
                    </label>
                    <label class="space-y-0.5">
                      <span class="text-text-dim">Port (0 = auto)</span>
                      <input
                        type="number"
                        min="0"
                        max="65535"
                        value={listenerPort()}
                        onInput={(e) => setListenerPort(e.currentTarget.value)}
                        class="w-full px-2 py-1 rounded bg-surface border border-border font-mono"
                      />
                    </label>
                    <label class="col-span-2 space-y-0.5">
                      <span class="text-text-dim">Reverse upstream URL</span>
                      <input
                        type="text"
                        value={listenerUpstream()}
                        onInput={(e) => setListenerUpstream(e.currentTarget.value)}
                        class="w-full px-2 py-1 rounded bg-surface border border-border font-mono"
                        placeholder="http://127.0.0.1:3000"
                      />
                    </label>
                    <label class="flex items-center gap-2 cursor-pointer">
                      <input
                        type="checkbox"
                        class="accent-accent w-3.5 h-3.5"
                        checked={listenerTls()}
                        onChange={(e) => setListenerTls(e.currentTarget.checked)}
                      />
                      <span>Inbound HTTPS (Auto-CA)</span>
                    </label>
                    <label class="flex items-center gap-2 cursor-pointer">
                      <input
                        type="checkbox"
                        class="accent-accent w-3.5 h-3.5"
                        checked={listenerPreserveHost()}
                        onChange={(e) => setListenerPreserveHost(e.currentTarget.checked)}
                      />
                      <span>Preserve Host header</span>
                    </label>
                    <Show when={listenerTls()}>
                      <label class="col-span-2 space-y-0.5">
                        <span class="text-text-dim">TLS certificate domain</span>
                        <input
                          type="text"
                          value={listenerTlsDomain()}
                          onInput={(e) => setListenerTlsDomain(e.currentTarget.value)}
                          class="w-full px-2 py-1 rounded bg-surface border border-border font-mono"
                          placeholder="localhost"
                        />
                      </label>
                    </Show>
                    <div class="col-span-2 flex items-center gap-2">
                      <button
                        type="submit"
                        disabled={listenerBusy()}
                        class="px-3 py-1 rounded bg-accent/20 text-accent font-semibold hover:bg-accent/30 disabled:opacity-50"
                      >
                        Start Reverse Listener
                      </button>
                      <Show when={listenerMsg()}>
                        <span class="text-text-dim text-[11px]">{listenerMsg()}</span>
                      </Show>
                    </div>
                  </form>
                </div>
              </section>

              {saved() && <div class="text-success text-xs">Policy saved.</div>}
            </div>
          )}
        </Show>
      }>
        <div class="text-text-dim text-xs">Loading policy...</div>
      </Show>

      {error() && (
        <div class="mt-3 p-2 bg-error/10 border border-error/30 text-error text-xs">{error()}</div>
      )}
    </div>
  );
}
