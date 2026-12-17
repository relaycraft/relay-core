import { describe, expect, it } from 'vitest';
import { ROW_HEIGHT, VISIBLE_BUFFER, visibleRowRange } from './flowWindow';

describe('visibleRowRange', () => {
  it('mounts only the viewport window of a ten-thousand-row list', () => {
    const count = 10_000;
    const viewport = 600;
    const top = visibleRowRange(count, 0, viewport, ROW_HEIGHT, VISIBLE_BUFFER);
    const budget = Math.ceil(viewport / ROW_HEIGHT) + VISIBLE_BUFFER * 2;

    expect(top.totalHeight).toBe(count * ROW_HEIGHT);
    expect(top.end - top.start).toBeLessThanOrEqual(budget);
    expect(top.end - top.start).toBeGreaterThan(0);
    expect(top.end).toBeLessThan(100);

    const scrolled = visibleRowRange(
      count,
      top.totalHeight - viewport,
      viewport,
      ROW_HEIGHT,
      VISIBLE_BUFFER,
    );
    expect(scrolled.end - scrolled.start).toBeLessThanOrEqual(budget);
    expect(scrolled.end).toBe(count);
    expect(scrolled.start).toBeGreaterThan(count - budget - 1);
  });
});
