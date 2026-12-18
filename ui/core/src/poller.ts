// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// One poller per data source, shared by every component that reads it (no polling storms), paused while the tab is hidden
// and backing off while the daemon fails. It runs only while something is subscribed.

import { useCallback, useSyncExternalStore } from 'react';

/** Delay before the next poll: the base interval, doubled for each failure in a row (at most 32x, never over a minute). */
export function nextDelay(base: number, failures: number, cap = 60_000): number {
  if (failures <= 0) return base;
  return Math.min(Math.max(base, cap), base * 2 ** Math.min(failures, 5));
}

export interface PollState<T> {
  data: T | null;
  error: Error | null;
  loading: boolean;
  /** Epoch ms of the last good answer (0 before one). */
  updated: number;
}

export interface Poller<T> {
  subscribe: (fn: () => void) => () => void;
  getSnapshot: () => PollState<T>;
  refresh: () => Promise<void>;
  /** Subscribers right now (for tests and diagnostics). */
  readonly size: number;
}

const registered = new Set<() => Promise<void>>();
/** Polls every running poller now (the daemon is back after a restart; their backoff could be up to a minute). */
export function refreshAllPollers(): void {
  registered.forEach((f) => void f());
}

export function createPoller<T>(fetcher: () => Promise<T>, ms: number, hooks: { onData?: (d: T) => void; onStart?: () => void } = {}): Poller<T> {
  let state: PollState<T> = { data: null, error: null, loading: true, updated: 0 };
  const subs = new Set<() => void>();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let failures = 0;
  let busy: Promise<void> | null = null;
  let live = false;
  const set = (s: Partial<PollState<T>>) => {
    state = { ...state, ...s };
    subs.forEach((f) => f());
  };
  const hidden = () => typeof document !== 'undefined' && document.visibilityState === 'hidden';
  const schedule = () => {
    clearTimeout(timer);
    if (!live || hidden()) return;
    timer = setTimeout(() => void run(), nextDelay(ms, failures));
  };
  const run = (): Promise<void> => {
    if (busy) return busy;
    busy = (async () => {
      try {
        const d = await fetcher();
        failures = 0;
        hooks.onData?.(d);
        set({ data: d, error: null, loading: false, updated: Date.now() });
      } catch (e) {
        failures++;
        set({ error: e as Error, loading: false });
      } finally {
        busy = null;
        schedule();
      }
    })();
    return busy;
  };
  const onVisible = () => {
    if (!live) return;
    if (hidden()) clearTimeout(timer);
    else void run();
  };
  const start = () => {
    live = true;
    hooks.onStart?.();
    registered.add(run);
    document.addEventListener('visibilitychange', onVisible);
    if (!hidden()) void run();
  };
  const stop = () => {
    live = false;
    registered.delete(run);
    clearTimeout(timer);
    document.removeEventListener('visibilitychange', onVisible);
  };
  return {
    subscribe(fn) {
      subs.add(fn);
      if (subs.size === 1) start();
      return () => {
        subs.delete(fn);
        if (subs.size === 0) stop();
      };
    },
    getSnapshot: () => state,
    refresh: run,
    get size() {
      return subs.size;
    },
  };
}

const registry = new Map<string, Poller<unknown>>();

/** The shared poller for `key`, created on first use with this `fetcher` and interval. */
export function sharedPoller<T>(key: string, fetcher: () => Promise<T>, ms: number): Poller<T> {
  let p = registry.get(key);
  if (!p) {
    p = createPoller(fetcher, ms) as Poller<unknown>;
    registry.set(key, p);
  }
  return p as Poller<T>;
}

export function usePoller<T>(p: Poller<T>): PollState<T> & { refresh: () => Promise<void> } {
  const s = useSyncExternalStore(p.subscribe, p.getSnapshot, p.getSnapshot);
  const refresh = useCallback(() => p.refresh(), [p]);
  return { ...s, refresh };
}

/** Components that read the same `key` share one request loop. `fetcher` is only used by the first one. */
export function useShared<T>(key: string, fetcher: () => Promise<T>, ms: number) {
  const p = sharedPoller(key, fetcher, ms);
  return usePoller(p);
}
