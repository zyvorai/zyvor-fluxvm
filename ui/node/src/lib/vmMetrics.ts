// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// One machine's live numbers, picked out of the shared telemetry, with the reason when there are none.

import { cpuPercent, type Point, type Telemetry } from '@fluxvm/ui-core';

export type LiveState = 'ok' | 'stopped' | 'collecting' | 'unsupported' | 'unavailable';

export interface VmLive {
  state: LiveState;
  /** Why there are no numbers (empty when there are). */
  why: string;
  cpu: { pct: number | null; series: Point[] };
  mem: { bytes: number | null; series: Point[] };
  net: { bps: number | null; series: Point[] };
  disk: { bps: number | null; series: Point[] };
}

const last = (p: Point[]): number | null => (p.length ? p[p.length - 1].v : null);
const none = (state: LiveState, why: string): VmLive => ({ state, why, cpu: { pct: null, series: [] }, mem: { bytes: null, series: [] }, net: { bps: null, series: [] }, disk: { bps: null, series: [] } });

export function vmLive(vm: { id: string; status: string; request?: { vcpus?: number } }, t: Telemetry): VmLive {
  if (vm.status !== 'running') return none('stopped', 'Not running: a machine has no live numbers until it starts.');
  if (t.state === 'unavailable') return none('unavailable', 'This daemon does not serve /v1/stats. Update FluxVM, or run fluxctl top.');
  const stat = t.last?.vms.find((v) => v.id === vm.id);
  if (t.state === 'ok' && stat && (stat.source === 'none' || (stat.cpu_seconds_total == null && stat.memory_used_bytes == null))) {
    return none('unsupported', `The ${stat.backend || 'this'} backend does not report CPU or memory counters for a machine.`);
  }
  const s = t.vms[vm.id];
  if (!s || (s.cores.length < 2 && s.mem.length < 2)) return none('collecting', 'Collecting: rates need two samples, 5 seconds apart.');
  const vcpus = vm.request?.vcpus ?? stat?.vcpus;
  const cpuSeries = s.cores.map((p) => ({ t: p.t, v: cpuPercent(p.v, vcpus) }));
  return { state: 'ok', why: '', cpu: { pct: last(cpuSeries), series: cpuSeries }, mem: { bytes: last(s.mem), series: s.mem }, net: { bps: last(s.net), series: s.net }, disk: { bps: last(s.disk), series: s.disk } };
}
