import { createMemo, For, Show, createSignal, onMount, onCleanup } from 'solid-js';
import { store } from '@/lib/store';
import { filterFlows, orderedFlows } from '@/lib/flowFilter';
import { flowTargetParts } from '@/lib/flowSummary';
import { formatDurationMs, formatFlowTime } from '@/lib/format';
import { copyCurlForFlow, replayFlowById } from '@/lib/flowActions';
import { importFlowsHar } from '@/lib/api';
import { isEditingTarget } from '@/lib/editing';
import type { FlowSummary } from '@/types/api';
import { ROW_HEIGHT, VISIBLE_BUFFER, visibleRowRange } from '@/lib/flowWindow';
import FlowDetail from './FlowDetail';

export default function FlowsView() {
  const [scrollTop, setScrollTop] = createSignal(0);
  const [containerHeight, setContainerHeight] = createSignal(600);
  const [importNotice, setImportNotice] = createSignal('');
  let containerRef!: HTMLDivElement;
  let harFileInput!: HTMLInputElement;

  async function handleHarFileChange(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file) return;
    setImportNotice('Importing HAR…');
    try {
      const text = await file.text();
      const parsed = JSON.parse(text);
      const res = await importFlowsHar(parsed);
      setImportNotice(`Imported ${res.imported} flow(s)${res.skipped ? ` (${res.skipped} skipped)` : ''}`);
      store.requestFlowReload();
      setTimeout(() => setImportNotice(''), 4000);
    } catch (err: unknown) {
      setImportNotice(`HAR import failed: ${String(err)}`);
    }
  }

  const filteredFlows = createMemo(() =>
    filterFlows(orderedFlows(store.state.flowOrder, store.state.flows), store.state.filterText),
  );

  const visibleFlows = createMemo(() => {
    const items = filteredFlows();
    const range = visibleRowRange(
      items.length,
      scrollTop(),
      containerHeight(),
      ROW_HEIGHT,
      VISIBLE_BUFFER,
    );
    return {
      items: items.slice(range.start, range.end),
      startIndex: range.start,
      total: items.length,
      totalHeight: range.totalHeight,
    };
  });

  function scrollToIndex(index: number) {
    if (!containerRef) return;
    const top = index * ROW_HEIGHT;
    containerRef.scrollTop = top;
    setScrollTop(top);
  }

  function selectByOffset(offset: number) {
    const items = filteredFlows();
    if (items.length === 0) return;

    const currentId = store.state.selectedFlowId;
    let index = currentId ? items.findIndex((f) => f.id === currentId) : -1;
    if (index < 0) index = offset > 0 ? -1 : items.length;

    index = Math.max(0, Math.min(items.length - 1, index + offset));
    store.selectFlow(items[index].id);
    scrollToIndex(index);
  }

  function selectAbsolute(index: number) {
    const items = filteredFlows();
    if (items.length === 0) return;
    const i = Math.max(0, Math.min(items.length - 1, index));
    store.selectFlow(items[i].id);
    scrollToIndex(i);
  }

  function focusFilter() {
    document.getElementById('flow-filter')?.focus();
  }

  function handleFlowsKeyDown(e: KeyboardEvent) {
    if (store.state.activeView !== 'flows') return;
    if (isEditingTarget(e.target)) return;

    switch (e.key) {
      case 'j':
      case 'ArrowDown':
        e.preventDefault();
        selectByOffset(1);
        break;
      case 'k':
      case 'ArrowUp':
        e.preventDefault();
        selectByOffset(-1);
        break;
      case 'g':
        e.preventDefault();
        selectAbsolute(0);
        break;
      case 'G':
      case 'End':
        e.preventDefault();
        selectAbsolute(filteredFlows().length - 1);
        break;
      case 'Home':
        e.preventDefault();
        selectAbsolute(0);
        break;
      case '/':
        e.preventDefault();
        focusFilter();
        break;
      case 'Enter':
        if (!store.state.selectedFlowId && filteredFlows().length > 0) {
          e.preventDefault();
          selectAbsolute(0);
        }
        break;
      case 'r':
        if (store.state.selectedFlowId) {
          e.preventDefault();
          void replayFlowById(store.state.selectedFlowId);
        }
        break;
      case 'c':
        if (store.state.selectedFlowId) {
          e.preventDefault();
          void copyCurlForFlow(store.state.selectedFlowId);
        }
        break;
      case 'x':
        e.preventDefault();
        store.clearFlows();
        break;
    }
  }

  onMount(() => {
    document.addEventListener('keydown', handleFlowsKeyDown);
    if (containerRef) {
      setContainerHeight(containerRef.clientHeight);
    }
  });

  onCleanup(() => {
    document.removeEventListener('keydown', handleFlowsKeyDown);
  });

  function handleScroll() {
    setScrollTop(containerRef.scrollTop);
  }

  function handleResize() {
    setContainerHeight(containerRef.clientHeight);
  }

  function statusClass(status: number | null): string {
    if (status === null) return 'text-text-dim';
    if (status < 300) return 'text-success';
    if (status < 400) return 'text-info';
    if (status < 500) return 'text-warn';
    return 'text-error';
  }

  function methodClass(method: string): string {
    switch (method.toUpperCase()) {
      case 'GET':
        return 'text-success';
      case 'POST':
        return 'text-accent';
      case 'PUT':
        return 'text-info';
      case 'DELETE':
        return 'text-error';
      case 'PATCH':
        return 'text-warn';
      default:
        return 'text-text-dim';
    }
  }

  return (
    <div class="h-full flex flex-col min-[760px]:flex-row">
      <div class="h-[42%] min-h-0 min-[760px]:h-full min-[760px]:w-[45%] min-[760px]:min-w-[280px] flex flex-col border-b min-[760px]:border-b-0 min-[760px]:border-r border-border">
        <div
          ref={containerRef}
          class="flex-1 overflow-y-auto font-mono"
          onScroll={handleScroll}
          onResize={handleResize}
        >
          <div style={{ height: `${visibleFlows().totalHeight}px`, position: 'relative' }}>
            <For each={visibleFlows().items}>
              {(flow, idx) => {
                const i = () => visibleFlows().startIndex + idx();
                const isSelected = () => store.state.selectedFlowId === flow.id;
                // Derived once per change rather than once per column: `flowTargetParts` parses the
                // URL, and both halves are read on every render of the row.
                const target = createMemo(() => flowTargetParts(flow));
                return (
                  <div
                    // A flow row has two possible origins — summarised in the browser from the SSE
                    // `Flow`, or loaded as a server-side summary — and the harness compares the two
                    // renderings of the same id. Without an identity on the row it can only match on
                    // text, which is how it once reported an ordering defect that did not exist.
                    data-flow-id={flow.id}
                    class={`absolute left-0 right-0 flex items-center h-[32px] px-2 gap-3 cursor-pointer text-[13px] border-b border-border/30 transition-colors ${
                      isSelected() ? 'bg-accent/15 text-text' : 'hover:bg-hover text-text-dim'
                    } ${i() % 2 === 0 ? '' : 'bg-surface/50'}`}
                    style={{ top: `${i() * ROW_HEIGHT}px` }}
                    onClick={() => store.selectFlow(flow.id)}
                  >
                    {/* Fixed widths sized for the current type scale, with `tabular-nums` so the
                        digits line up and the column cannot reflow as the time changes. Without a
                        width that fits the timestamp the column overflows into the method, which is
                        how `01:27:30GET` happened. */}
                    <span class="w-[72px] shrink-0 tabular-nums text-text-dim/70">
                      {formatFlowTime(flow.start_time_ms)}
                    </span>
                    <span class={`w-[52px] shrink-0 truncate font-bold ${methodClass(flow.method)}`}>
                      {flow.method}
                    </span>
                    <span
                      class={`w-[38px] shrink-0 tabular-nums font-bold ${statusClass(flow.status)}`}
                    >
                      {flow.status ?? '---'}
                    </span>
                    {/* `min-w-0` is what lets the truncation work inside a flex row. The target is
                        read from `url` (see `flowTargetParts`), not from `host` + `path`, because
                        those two are the values the filter language matches on and deliberately drop
                        the port and the query string. */}
                    <span class="flex-1 min-w-0 truncate">
                      {target().host}
                      <span class="text-text-dim/50">{target().path}</span>
                    </span>
                    <span class="w-[64px] shrink-0 whitespace-nowrap tabular-nums text-right text-text-dim/70">
                      {flow.duration_ms != null ? formatDurationMs(flow.duration_ms) : ''}
                    </span>
                    {flow.grpc_status != null && (
                      <span
                        class={`ml-1 text-[12px] tabular-nums ${
                          flow.grpc_status === 0 ? 'text-text-dim' : 'text-error'
                        }`}
                      >
                        g{flow.grpc_status}
                      </span>
                    )}
                    {flow.tags?.includes('stream-reset') && (
                      <span class="ml-1 text-error text-[12px]">RST</span>
                    )}
                    {flow.has_error && flow.grpc_status == null && !flow.tags?.includes('stream-reset') && (
                      <span class="ml-1 text-error text-[12px]">ERR</span>
                    )}
                    {flow.is_websocket && <span class="ml-1 text-info text-[12px]">WS</span>}
                    {/* Paused by a breakpoint, from the live event stream rather than a poll: a flow
                        waiting on the reader is the one row that must not need a refresh to notice. */}
                    {store.state.pausedFlowIds.includes(flow.id) && (
                      <span class="ml-1 text-accent text-[12px] font-bold">PAUSED</span>
                    )}
                  </div>
                );
              }}
            </For>
          </div>
          <Show when={filteredFlows().length === 0}>
            <div class="flex items-center justify-center h-full text-text-dim text-sm">
              {/* `sseConnected` is only true while the event stream is open, so this distinguishes
                  "the engine has seen nothing" from "the interface stopped hearing about it". */}
              {store.state.sseConnected
                ? 'No flows captured yet. Start browsing through the proxy.'
                : 'Not receiving flow events — reconnecting…'}
            </div>
          </Show>
        </div>
        <div class="h-6 flex items-center justify-between px-2 bg-surface border-t border-border text-[12px] text-text-dim/60 gap-2">
          <div class="truncate">
            {filteredFlows().length} flows · <span class="ml-1 opacity-70">j/k navigate · / filter · r replay · c cURL</span>
            <Show when={importNotice()}>
              <span class="ml-2 text-accent">{importNotice()}</span>
            </Show>
          </div>
          <div class="shrink-0">
            <input
              ref={harFileInput}
              type="file"
              accept=".har,.json,application/json"
              class="hidden"
              onChange={(e) => void handleHarFileChange(e)}
            />
            <button
              type="button"
              class="px-1.5 py-0.5 rounded text-[11px] text-accent hover:bg-accent/15 transition-colors"
              onClick={() => harFileInput.click()}
              title="Import HTTP flows from a HAR 1.2 archive"
            >
              Import HAR
            </button>
          </div>
        </div>
      </div>

      <div class="flex-1 flex flex-col min-w-0">
        <Show when={store.state.selectedFlowId} fallback={<EmptyDetail />}>
          <FlowDetail flowId={store.state.selectedFlowId!} />
        </Show>
      </div>
    </div>
  );
}

function EmptyDetail() {
  return (
    <div class="flex-1 flex items-center justify-center text-text-dim text-sm">
      Select a flow to inspect
    </div>
  );
}
