// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { daemonRestarting, isUnreachable, markDaemonDown, markDaemonUp, resetRestartState, subscribeRestarting } from './restart';
import { createPoller } from './poller';
import { request, ApiError } from './api';

const res = (status: number, body: unknown = {}) => ({ ok: status < 400, status, statusText: '', headers: { get: () => 'application/json' }, json: async () => body, text: async () => '' }) as unknown as Response;

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('location', { pathname: '/console/' });
  vi.stubGlobal('sessionStorage', { getItem: () => null, setItem: () => {}, removeItem: () => {} });
  const doc = { visibilityState: 'visible', addEventListener() {}, removeEventListener() {} };
  vi.stubGlobal('document', doc);
});
afterEach(() => {
  resetRestartState();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('isUnreachable', () => {
  it('is a failed connection or a proxy 502/503/504, not an ordinary error', () => {
    expect(isUnreachable(new TypeError('Failed to fetch'))).toBe(true);
    expect(isUnreachable(new ApiError(503, 'X', 'x'))).toBe(true);
    expect(isUnreachable(new ApiError(404, 'X', 'x'))).toBe(false);
    expect(isUnreachable(new ApiError(401, 'X', 'x'))).toBe(false);
    expect(isUnreachable(new Error('boom'))).toBe(false);
  });
});

describe('restart detection', () => {
  it('a request that cannot connect marks the daemon restarting; the probe clears it and refreshes pollers', async () => {
    let up = false;
    const fetchMock = vi.fn(async (url: string) => {
      if (!up) throw new TypeError('Failed to fetch');
      return String(url).endsWith('/healthz') ? res(200) : res(200, { n: 1 });
    });
    vi.stubGlobal('fetch', fetchMock);
    const seen: boolean[] = [];
    subscribeRestarting(() => seen.push(daemonRestarting()));

    // A poller that had failed (and would back off) is refreshed as soon as the daemon is back.
    let n = 0;
    const p = createPoller(async () => {
      n++;
      return request('GET', '/v1/vms');
    }, 60_000);
    const stop = p.subscribe(() => {});
    await vi.advanceTimersByTimeAsync(10);
    expect(daemonRestarting()).toBe(true);
    expect(p.getSnapshot().error).toBeTruthy();

    await vi.advanceTimersByTimeAsync(4000); // probes keep failing, still restarting
    expect(daemonRestarting()).toBe(true);
    expect(p.getSnapshot().data).toBeNull();

    up = true;
    await vi.advanceTimersByTimeAsync(6000);
    expect(daemonRestarting()).toBe(false);
    expect(seen).toEqual([true, false]);
    expect(p.getSnapshot().data).toEqual({ n: 1 });
    expect(n).toBeGreaterThanOrEqual(2);
    stop();
  });

  it('a 401 or 404 from a live daemon is not a restart; a successful request clears the flag', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => res(404, { error: 'nope' })));
    await expect(request('GET', '/v1/x')).rejects.toBeInstanceOf(ApiError);
    expect(daemonRestarting()).toBe(false);
    markDaemonDown();
    expect(daemonRestarting()).toBe(true);
    vi.stubGlobal('fetch', vi.fn(async () => res(200, { ok: 1 })));
    await request('GET', '/v1/x');
    expect(daemonRestarting()).toBe(false);
  });

  it('a 503 from a proxy counts as restarting and the probe waits until it stops', async () => {
    let status = 503;
    vi.stubGlobal('fetch', vi.fn(async () => res(status)));
    await expect(request('GET', '/v1/x')).rejects.toBeInstanceOf(ApiError);
    expect(daemonRestarting()).toBe(true);
    await vi.advanceTimersByTimeAsync(5000);
    expect(daemonRestarting()).toBe(true);
    status = 200;
    await vi.advanceTimersByTimeAsync(6000);
    expect(daemonRestarting()).toBe(false);
  });

  it('markDaemonUp when nothing was down does nothing', () => {
    const f = vi.fn();
    subscribeRestarting(f);
    markDaemonUp();
    expect(f).not.toHaveBeenCalled();
  });
});
