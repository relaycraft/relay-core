/** Row height of the flow list. The virtual window and the row style must use the same number. */
export const ROW_HEIGHT = 32;
/** Extra rows rendered above and below the viewport so a fast scroll does not show a gap. */
export const VISIBLE_BUFFER = 10;

/**
 * Which rows a viewport actually needs.
 *
 * The list can hold thousands of flows. Rendering every row would lay out every one of them on
 * each update, so only the slice that intersects the viewport, plus a small buffer, is mounted.
 */
export function visibleRowRange(
  count: number,
  scrollTop: number,
  viewportHeight: number,
  rowHeight: number,
  buffer: number,
): { start: number; end: number; totalHeight: number } {
  if (count <= 0 || rowHeight <= 0) {
    return { start: 0, end: 0, totalHeight: 0 };
  }
  const start = Math.max(0, Math.floor(scrollTop / rowHeight) - buffer);
  const end = Math.min(count, Math.ceil((scrollTop + viewportHeight) / rowHeight) + buffer);
  return { start, end, totalHeight: count * rowHeight };
}
