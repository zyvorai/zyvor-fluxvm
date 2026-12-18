// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// A daemon restart makes it unreachable for a few seconds. Instead of a dead page or a generic error, the API client marks the
// daemon as "restarting", probes `/healthz` every couple of seconds, and when it answers refreshes every poller so the page
// recovers on its own (the pollers alone would wait out their backoff, up to a minute).

import { useSyncExternalStore } from 'react';
import { refreshAllPollers } from './poller';

export const RESTARTING_TEXT = 'FluxVM is restarting, retrying...';

let down = false;
let timer: ReturnType<typeof setTimeout> | undefined;
const subs = new Set<() => void>();
const emit = () => subs.forEach((f) => f());

/** What a request that hits a restarting daemon throws: the connection fails, or a proxy in front answers 502/503/504. */
export const isUnreachable = (e: unknown): boolean => e instanceof TypeError || (typeof e === 'object' && e !== null && 'status' in e && [502, 503, 504].includes((e as { status: number }).status));

export const daemonRestarting = (): boolean => down;
export const subscribeRestarting = (fn: () => void): (() => void) => {
  subs.add(fn);
  return () => subs.delete(fn);
};

/** Where the probe asks. Injected by api.ts so this file does not import it. */
let probeUrl = () => '/healthz';
export const setProbeUrl = (f: () => string): void => {
  probeUrl = f;
};

/** A request failed to reach the daemon. Starts the probe loop (once). */
export function markDaemonDown(): void {
  if (down) return;
  down = true;
  delay = 1500;
  emit();
  schedule(delay);
}

/** The daemon answered. Ends the banner and refreshes the pages that had given up. */
export function markDaemonUp(): void {
  if (!down) return;
  down = false;
  clearTimeout(timer);
  timer = undefined;
  emit();
  refreshAllPollers();
}

let delay = 1500;
function schedule(ms: number) {
  clearTimeout(timer);
  timer = setTimeout(probe, ms);
}

async function probe() {
  if (!down) return;
  try {
    const r = await fetch(probeUrl(), { cache: 'no-store' });
    // Any real answer from the daemon (even 401) means it is back; a proxy's 502/503/504 means it is not yet.
    if (![502, 503, 504].includes(r.status)) return markDaemonUp();
  } catch {
    /* still down */
  }
  delay = Math.min(Math.round(delay * 1.5), 5000);
  schedule(delay);
}

export function useDaemonRestarting(): boolean {
  return useSyncExternalStore(subscribeRestarting, daemonRestarting, daemonRestarting);
}

/** Test hook: back to the initial state. */
export function resetRestartState(): void {
  down = false;
  clearTimeout(timer);
  timer = undefined;
  delay = 1500;
  emit();
}
