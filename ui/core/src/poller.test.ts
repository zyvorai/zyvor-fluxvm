// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createPoller, nextDelay } from './poller';

describe('nextDelay', () => {
  it('is the base interval until something fails, then backs off and is capped', () => {
    expect(nextDelay(5000, 0)).toBe(5000);
    expect(nextDelay(5000, 1)).toBe(10000);
    expect(nextDelay(5000, 3)).toBe(40000);
    expect(nextDelay(5000, 9)).toBe(60000);
    expect(nextDelay(1000, 9)).toBe(32000);
  });
});

describe('createPoller', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    const doc = { visibilityState: 'visible', listeners: new Set<() => void>(), addEventListener(_: string, f: () => void) { this.listeners.add(f); }, removeEventListener(_: string, f: () => void) { this.listeners.delete(f); } };
    vi.stubGlobal('document', doc);
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('shares one request loop between subscribers and stops when the last one leaves', async () => {
    const fetcher = vi.fn(async () => 1);
    const p = createPoller(fetcher, 1000);
    const a = p.subscribe(() => {});
    const b = p.subscribe(() => {});
    await vi.advanceTimersByTimeAsync(0);
    expect(fetcher).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1000);
    expect(fetcher).toHaveBeenCalledTimes(2);
    a();
    await vi.advanceTimersByTimeAsync(1000);
    expect(fetcher).toHaveBeenCalledTimes(3);
    b();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(fetcher).toHaveBeenCalledTimes(3);
    expect(p.getSnapshot().data).toBe(1);
  });

  it('backs off after errors and recovers', async () => {
    let fail = true;
    const fetcher = vi.fn(async () => {
      if (fail) throw new Error('down');
      return 7;
    });
    const p = createPoller(fetcher, 1000);
    p.subscribe(() => {});
    await vi.advanceTimersByTimeAsync(0);
    expect(p.getSnapshot().error?.message).toBe('down');
    await vi.advanceTimersByTimeAsync(2000); // 1 failure: next try after 2 s
    expect(fetcher).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(3000); // 2 failures: 4 s, so nothing yet
    expect(fetcher).toHaveBeenCalledTimes(2);
    fail = false;
    await vi.advanceTimersByTimeAsync(1000);
    expect(fetcher).toHaveBeenCalledTimes(3);
    expect(p.getSnapshot()).toMatchObject({ data: 7, error: null });
  });

  it('does not poll while the tab is hidden and catches up when it shows again', async () => {
    const fetcher = vi.fn(async () => 1);
    const doc = document as unknown as { visibilityState: string; listeners: Set<() => void> };
    const p = createPoller(fetcher, 1000);
    p.subscribe(() => {});
    await vi.advanceTimersByTimeAsync(0);
    doc.visibilityState = 'hidden';
    doc.listeners.forEach((f) => f());
    await vi.advanceTimersByTimeAsync(30_000);
    expect(fetcher).toHaveBeenCalledTimes(1);
    doc.visibilityState = 'visible';
    doc.listeners.forEach((f) => f());
    await vi.advanceTimersByTimeAsync(0);
    expect(fetcher).toHaveBeenCalledTimes(2);
  });
});
