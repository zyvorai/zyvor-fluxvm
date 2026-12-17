// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Live host and per-machine numbers for the dashboards, from the daemon's own endpoints and nothing else:
//   GET /v1/stats         one sample of the host and every VM (cumulative counters), polled every 5 s through one shared poller
//   GET /v1/host/history  the daemon's last hour of host memory and per-VM CPU/RSS at 5 s spacing, read once to fill the charts
// CPU and disk/network rates are differences between two samples, so they start with the second one. Host CPU and the
// network and disk rates have no server-side history: those series only cover the time since this page was opened, and
// the UI says so. A small client-side ring buffer holds the last 15 minutes.

import { useSyncExternalStore } from 'react';
import { api, ApiError } from './api';
import { createPoller, type Poller } from './poller';
import type { Point } from './chartMath';

export interface HostStats {
  cpus?: number;
  cpu_busy_ticks?: number | null;
  cpu_total_ticks?: number | null;
  memory_total_mib?: number | null;
  memory_available_mib?: number | null;
  disk_total_bytes?: number | null;
  disk_free_bytes?: number | null;
  vm_count?: number;
  vms_running?: number;
}
export interface VmStat {
  id: string;
  name?: string;
  status?: string;
  backend?: string;
  vcpus?: number;
  memory_mib?: number;
  cpu_seconds_total?: number | null;
  memory_used_bytes?: number | null;
  disk_read_bytes_total?: number | null;
  disk_write_bytes_total?: number | null;
  net_rx_bytes_total?: number | null;
  net_tx_bytes_total?: number | null;
  source?: string;
}
export interface NodeStats {
  ts?: string;
  host: HostStats;
  vms: VmStat[];
}
export interface HistorySample {
  ts: string;
  memory_available_mib?: number | null;
  memory_total_mib?: number | null;
  memory_pressure?: string | null;
  vms?: { vm_id: string; cpu_seconds_total: number; rss_bytes: number }[];
}
export interface HistoryReply {
  interval_seconds?: number;
  items: HistorySample[];
}

export interface VmSeries {
  /** Busy cores (CPU seconds per second); divide by the VM's vCPUs for a percentage of what it was given. */
  cores: Point[];
  /** Resident memory, bytes. */
  mem: Point[];
  /** Guest network, bytes per second (received + sent). */
  net: Point[];
  /** Disk, bytes per second (read + written). */
  disk: Point[];
}

export interface Telemetry {
  state: 'loading' | 'ok' | 'unavailable';
  error: string | null;
  last: NodeStats | null;
  /** Host CPU busy, percent of all cores: since this page was opened. */
  hostCpu: Point[];
  /** Host memory used, percent: the daemon's history where it has one, then live. */
  hostMem: Point[];
  /** Machines running over time (this page only). */
  running: Point[];
  vms: Record<string, VmSeries>;
  /** When this page started collecting (epoch ms). */
  since: number;
  /** Seconds of the memory and per-VM CPU series that came from the daemon's own history. */
  fromDaemon: number;
}

export const WINDOW_MS = 15 * 60_000;
const MAX_POINTS = 400;

const num = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null);

export function hostCpuPct(prev: HostStats | undefined, cur: HostStats): number | null {
  const pb = num(prev?.cpu_busy_ticks), pt = num(prev?.cpu_total_ticks), cb = num(cur.cpu_busy_ticks), ct = num(cur.cpu_total_ticks);
  if (pb === null || pt === null || cb === null || ct === null || ct <= pt || cb < pb) return null;
  return Math.max(0, Math.min(100, ((cb - pb) / (ct - pt)) * 100));
}

export const hostMemPct = (h: { memory_total_mib?: number | null; memory_available_mib?: number | null }): number | null => {
  const t = num(h.memory_total_mib), a = num(h.memory_available_mib);
  return t && a !== null && t > 0 ? Math.max(0, Math.min(100, ((t - a) / t) * 100)) : null;
};

/** A rate from two cumulative counters; a counter that went backwards (the machine restarted) has none. */
export function rate(prev: number | null | undefined, cur: number | null | undefined, secs: number): number | null {
  const p = num(prev), c = num(cur);
  if (p === null || c === null || c < p || !(secs > 0)) return null;
  return (c - p) / secs;
}

const sum = (a: number | null, b: number | null): number | null => (a === null && b === null ? null : (a ?? 0) + (b ?? 0));

export function vmRates(prev: VmStat | undefined, cur: VmStat, secs: number): { cores: number | null; mem: number | null; net: number | null; disk: number | null } {
  return {
    cores: prev ? rate(prev.cpu_seconds_total, cur.cpu_seconds_total, secs) : null,
    mem: num(cur.memory_used_bytes),
    net: prev ? sum(rate(prev.net_rx_bytes_total, cur.net_rx_bytes_total, secs), rate(prev.net_tx_bytes_total, cur.net_tx_bytes_total, secs)) : null,
    disk: prev ? sum(rate(prev.disk_read_bytes_total, cur.disk_read_bytes_total, secs), rate(prev.disk_write_bytes_total, cur.disk_write_bytes_total, secs)) : null,
  };
}

/** A VM's CPU as a percentage of the vCPUs it has been given. */
export const cpuPercent = (cores: number, vcpus?: number): number => (cores / Math.max(1, vcpus ?? 1)) * 100;

export const pushPoint = (arr: Point[], p: Point, now: number, windowMs = WINDOW_MS): Point[] => {
  const out = arr.length && arr[arr.length - 1].t >= p.t ? arr : [...arr, p];
  const from = now - windowMs;
  let i = 0;
  while (i < out.length - 1 && out[i].t < from) i++;
  const cut = out.slice(i);
  return cut.length > MAX_POINTS ? cut.slice(cut.length - MAX_POINTS) : cut;
};

const empty = (): VmSeries => ({ cores: [], mem: [], net: [], disk: [] });
export const initial = (now = Date.now()): Telemetry => ({ state: 'loading', error: null, last: null, hostCpu: [], hostMem: [], running: [], vms: {}, since: now, fromDaemon: 0 });

/** Feeds one `/v1/stats` sample into the state. */
export function ingestStats(s: Telemetry, stats: NodeStats, now = Date.now()): Telemetry {
  const t = (() => {
    const p = stats.ts ? Date.parse(stats.ts) : NaN;
    return Number.isFinite(p) ? p : now;
  })();
  const prev = s.last;
  const prevT = prev?.ts ? Date.parse(prev.ts) : NaN;
  const secs = prev ? (t - (Number.isFinite(prevT) ? prevT : t - 5000)) / 1000 : 0;
  const next: Telemetry = { ...s, state: 'ok', error: null, last: stats, vms: { ...s.vms } };
  const cpu = prev ? hostCpuPct(prev.host, stats.host) : null;
  if (cpu !== null) next.hostCpu = pushPoint(s.hostCpu, { t, v: cpu }, now);
  const mem = hostMemPct(stats.host);
  if (mem !== null) next.hostMem = pushPoint(s.hostMem, { t, v: mem }, now);
  next.running = pushPoint(s.running, { t, v: stats.host.vms_running ?? stats.vms.filter((v) => v.status === 'running').length }, now);
  const before = new Map((prev?.vms ?? []).map((v) => [v.id, v]));
  const ids = new Set(stats.vms.map((v) => v.id));
  for (const v of stats.vms) {
    const cur = next.vms[v.id] ?? empty();
    const r = vmRates(before.get(v.id), v, secs);
    next.vms[v.id] = {
      cores: r.cores !== null ? pushPoint(cur.cores, { t, v: r.cores }, now) : cur.cores,
      mem: r.mem !== null ? pushPoint(cur.mem, { t, v: r.mem }, now) : cur.mem,
      net: r.net !== null ? pushPoint(cur.net, { t, v: r.net }, now) : cur.net,
      disk: r.disk !== null ? pushPoint(cur.disk, { t, v: r.disk }, now) : cur.disk,
    };
  }
  for (const id of Object.keys(next.vms)) if (!ids.has(id)) delete next.vms[id];
  return next;
}

/** Back-fills the memory and per-VM CPU/RSS series from the daemon's own ring (older than anything seen live). */
export function ingestHistory(s: Telemetry, h: HistoryReply, now = Date.now()): Telemetry {
  const items = (h.items ?? []).map((x) => ({ ...x, t: Date.parse(x.ts) })).filter((x) => Number.isFinite(x.t) && x.t > now - WINDOW_MS).sort((a, b) => a.t - b.t);
  if (!items.length) return s;
  const firstLive = Math.min(s.hostMem[0]?.t ?? Infinity, ...Object.values(s.vms).map((v) => v.mem[0]?.t ?? Infinity));
  const older = items.filter((x) => x.t < firstLive);
  if (!older.length) return s;
  const hostMem = older.flatMap((x) => {
    const m = hostMemPct(x);
    return m === null ? [] : [{ t: x.t, v: m }];
  });
  const hist: Record<string, { cores: Point[]; mem: Point[] }> = {};
  const lastCpu = new Map<string, { t: number; c: number }>();
  for (const x of older) {
    for (const v of x.vms ?? []) {
      const h = (hist[v.vm_id] ??= { cores: [], mem: [] });
      const p = lastCpu.get(v.vm_id);
      if (p && x.t > p.t && v.cpu_seconds_total >= p.c) h.cores.push({ t: x.t, v: (v.cpu_seconds_total - p.c) / ((x.t - p.t) / 1000) });
      lastCpu.set(v.vm_id, { t: x.t, c: v.cpu_seconds_total });
      h.mem.push({ t: x.t, v: v.rss_bytes });
    }
  }
  // The daemon's ring also holds machines that have since been deleted: keep only the ones that exist.
  const known = s.last ? new Set(s.last.vms.map((v) => v.id)) : null;
  const vms: Record<string, VmSeries> = { ...s.vms };
  for (const [id, h] of Object.entries(hist)) {
    if (known && !known.has(id)) continue;
    const cur = vms[id] ?? empty();
    vms[id] = { ...cur, cores: [...h.cores, ...cur.cores], mem: [...h.mem, ...cur.mem] };
  }
  return { ...s, hostMem: [...hostMem, ...s.hostMem], vms, fromDaemon: Math.round((Math.min(firstLive, now) - older[0].t) / 1000) };
}

export function createTelemetry(fetchStats: () => Promise<NodeStats>, fetchHistory: () => Promise<HistoryReply>) {
  let state = initial();
  const subs = new Set<() => void>();
  const set = (n: Telemetry) => {
    state = n;
    subs.forEach((f) => f());
  };
  const poller: Poller<NodeStats> = createPoller(fetchStats, 5000, {
    onData: (d) => set(ingestStats(state, d)),
    onStart: () => {
      state = { ...initial(), state: state.state };
      void fetchHistory().then((h) => set(ingestHistory(state, h)), () => undefined);
    },
  });
  // A daemon with no /v1/stats (older, or a build without it) is "unavailable", not an error to retry loudly.
  const watchError = () => {
    const e = poller.getSnapshot().error;
    if (e && state.state !== 'ok') {
      const missing = e instanceof ApiError && (e.status === 404 || e.status === 501);
      set({ ...state, state: missing ? 'unavailable' : state.state, error: e.message });
    }
  };
  return {
    subscribe(fn: () => void) {
      subs.add(fn);
      const off = poller.subscribe(watchError);
      return () => {
        subs.delete(fn);
        off();
      };
    },
    getSnapshot: () => state,
    ingestStats: (d: NodeStats, now?: number) => set(ingestStats(state, d, now)),
  };
}

export const telemetry = createTelemetry(
  () => api.get<NodeStats>('/v1/stats'),
  () => api.get<HistoryReply>('/v1/host/history'),
);

export const useTelemetry = (): Telemetry => useSyncExternalStore(telemetry.subscribe, telemetry.getSnapshot, telemetry.getSnapshot);
