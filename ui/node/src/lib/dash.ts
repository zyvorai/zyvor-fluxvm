// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The numbers behind the Home dashboard, worked out from what the daemon reports and nothing else. Where the daemon gives
// no figure the result is null and the card says what is missing and how to get it.

import { fmtBytes } from '@fluxvm/ui-core';
import { copyFor, type ClusterHealth, type HealthItem, type Severity } from './health';

export interface FleetCounts {
  running: number;
  stopped: number;
  paused: number;
  failed: number;
  other: number;
  total: number;
}

export function fleetCounts(vms: { status: string }[]): FleetCounts {
  const c: FleetCounts = { running: 0, stopped: 0, paused: 0, failed: 0, other: 0, total: vms.length };
  for (const v of vms) {
    if (v.status === 'running') c.running++;
    else if (v.status === 'stopped') c.stopped++;
    else if (v.status === 'paused' || v.status === 'hibernated') c.paused++;
    else if (v.status === 'failed') c.failed++;
    else c.other++;
  }
  return c;
}

export interface Gauge {
  value: number | null;
  /** Words under the ring. */
  sub: string;
  /** Why there is no number, and how to get one. */
  empty: string;
}

export interface HostLike {
  memory_total_mib?: number | null;
  memory_available_mib?: number | null;
  disk_total_bytes?: number | null;
  disk_free_bytes?: number | null;
  cpus?: number;
}

export function memoryGauge(h: HostLike | undefined): Gauge {
  const t = h?.memory_total_mib, a = h?.memory_available_mib;
  if (!t || a == null) return { value: null, sub: '', empty: 'This host did not report its memory. Update the daemon, or run fluxctl top.' };
  const used = t - a;
  return { value: (used / t) * 100, sub: `${fmtBytes(used * 1048576)} of ${fmtBytes(t * 1048576)} in use`, empty: '' };
}

export function diskGauge(h: HostLike | undefined): Gauge {
  const t = h?.disk_total_bytes, f = h?.disk_free_bytes;
  if (!t || f == null) return { value: null, sub: '', empty: 'This host did not report disk space for the state directory. Run fluxctl doctor for a disk check.' };
  return { value: ((t - f) / t) * 100, sub: `${fmtBytes(f)} free of ${fmtBytes(t)}`, empty: '' };
}

export function cpuGauge(cpu: number | null, cpus: number | undefined, haveHistory: boolean): Gauge {
  if (cpu === null) return { value: null, sub: '', empty: haveHistory ? 'Needs a second sample: a few seconds.' : 'CPU is a rate, so it needs two samples 5 s apart from /v1/stats. This daemon does not serve it; run fluxctl top.' };
  return { value: cpu, sub: cpus ? `across ${cpus} cores` : 'across all cores', empty: '' };
}

/** VM capacity: running machines against the room the daemon says is left. */
export function capacityGauge(running: number, room: number | null | undefined, summary?: string): Gauge & { room: number | null } {
  if (room == null) return { value: null, room: null, sub: '', empty: 'This host did not say how many more machines fit. fluxctl cluster status shows the capacity it can see.' };
  const total = running + room;
  return { value: total > 0 ? (running / total) * 100 : 0, room, sub: room === 0 ? 'No room for another machine' : `Room for ${room} more machine${room === 1 ? '' : 's'}${summary ? '' : ''}`, empty: '' };
}

export interface Nba {
  tone: 'ok' | 'warn' | 'bad';
  severity: string;
  title: string;
  why: string;
  command: string | null;
  safe: boolean;
  machine: string | null;
  more: number;
}

const rank: Record<Severity, number> = { fail: 2, warn: 1, ok: 0 };

export function allItems(d: ClusterHealth): HealthItem[] {
  return [...d.items, ...d.machines.flatMap((m) => m.items)];
}

/** The next best action, with how serious it is, why it matters, and the exact command. */
export function nextAction(d: ClusterHealth): Nba {
  const items = allItems(d).sort((a, b) => rank[b.severity] - rank[a.severity]);
  const top = d.next_action.machine ? (items.find((i) => i.machine === d.next_action.machine && i.severity !== 'ok') ?? items[0]) : items[0];
  const sev: Severity = top && top.severity !== 'ok' ? top.severity : d.light;
  const command = d.next_action.command ?? (top ? copyFor(top) : null);
  return {
    tone: sev === 'ok' ? 'ok' : sev === 'warn' ? 'warn' : 'bad',
    severity: sev === 'ok' ? 'All clear' : sev === 'warn' ? 'Worth doing soon' : 'Needs attention now',
    title: d.next_action.text,
    why: top ? (top.cause ?? top.message) : 'Nothing is wrong. Every check passed, so there is nothing to do right now.',
    command,
    safe: d.next_action.safe,
    machine: d.next_action.machine,
    more: Math.max(0, items.filter((i) => i.severity !== 'ok').length - 1),
  };
}

export interface EventLike {
  ts: string;
  source: string;
  event: string;
  summary: string;
  level: string;
  target?: string;
}

export const eventTone = (l: string): 'ok' | 'warn' | 'bad' | 'info' => (l === 'error' ? 'bad' : l === 'warn' ? 'warn' : 'info');
