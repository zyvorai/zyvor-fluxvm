// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { badge, type AlertsReply } from './alerts';
import type { FleetCounts, Gauge } from './dash';

export type TileTone = 'ok' | 'warn' | 'bad' | 'info' | 'idle';

/** One summary tile at the top of Home: a number, a sentence under it and the page it opens. */
export interface Tile {
  key: 'machines' | 'memory' | 'disk' | 'backups' | 'alerts';
  label: string;
  value: string;
  sub: string;
  tone: TileTone;
  href: string;
  /** Which telemetry series draws the sparkline, if any. */
  spark: 'running' | 'mem' | null;
}

const pct = (v: number): string => `${Math.round(v)}%`;
const byLoad = (v: number, warn: number, bad: number): TileTone => (v >= bad ? 'bad' : v >= warn ? 'warn' : 'ok');

export function machinesTile(c: FleetCounts): Tile {
  const tone: TileTone = c.failed > 0 ? 'bad' : c.total === 0 ? 'idle' : c.paused > 0 ? 'warn' : 'ok';
  const rest = [c.stopped ? `${c.stopped} stopped` : '', c.paused ? `${c.paused} paused` : '', c.failed ? `${c.failed} failed` : '', c.other ? `${c.other} starting` : ''].filter(Boolean);
  return {
    key: 'machines',
    label: 'Machines',
    value: c.total === 0 ? '0' : `${c.running}`,
    sub: c.total === 0 ? 'None yet. Create one.' : rest.length ? `running · ${rest.join(', ')}` : c.running === 1 ? 'running' : 'all running',
    tone,
    href: '#/machines',
    spark: 'running',
  };
}

export function memoryTile(g: Gauge): Tile {
  if (g.value === null) return { key: 'memory', label: 'Memory', value: '—', sub: 'Not reported by this host', tone: 'idle', href: '#/host', spark: 'mem' };
  return { key: 'memory', label: 'Memory', value: pct(g.value), sub: g.sub, tone: byLoad(g.value, 80, 92), href: '#/host', spark: 'mem' };
}

export function diskTile(g: Gauge): Tile {
  if (g.value === null) return { key: 'disk', label: 'Disk', value: '—', sub: 'Not reported by this host', tone: 'idle', href: '#/host', spark: null };
  return { key: 'disk', label: 'Disk', value: pct(g.value), sub: g.sub, tone: byLoad(g.value, 80, 92), href: '#/host', spark: null };
}

/** `last_backup` is the daemon's own sentence ("never", "2 hours ago"); anything that says there is none is a warning. */
export function backupsTile(machines: { last_backup: string }[]): Tile {
  const none = (s: string) => !s || /\b(never|none|no backup|nothing)\b/i.test(s);
  if (machines.length === 0) return { key: 'backups', label: 'Backups', value: '—', sub: 'Not reported', tone: 'idle', href: '#/backups', spark: null };
  const missing = machines.filter((m) => none(m.last_backup)).length;
  if (missing === 0) return { key: 'backups', label: 'Backups', value: 'OK', sub: `Last backup ${machines[0].last_backup}`, tone: 'ok', href: '#/backups', spark: null };
  return { key: 'backups', label: 'Backups', value: 'None', sub: machines.length === 1 ? 'No machine has a disk backup yet' : `${missing} of ${machines.length} hosts have no machine backup`, tone: 'warn', href: '#/backups', spark: null };
}

export function alertsTile(r: Pick<AlertsReply, 'errors' | 'warnings'> | null | undefined): Tile {
  if (!r) return { key: 'alerts', label: 'Alerts', value: '—', sub: 'Reading alerts…', tone: 'idle', href: '#/alerts', spark: null };
  const b = badge(r);
  return { key: 'alerts', label: 'Alerts', value: String(b.count), sub: b.count === 0 ? 'Nothing needs attention' : b.label, tone: b.tone ?? 'ok', href: '#/alerts', spark: null };
}

/** "37%" -> { n: 37, rest: "%" }: the part of a tile value that can count up, and the part that cannot. Words like "OK" or "—" give null. */
export function splitCount(v: string): { n: number; rest: string } | null {
  const m = /^(\d+)(%?)$/.exec(v.trim());
  return m ? { n: Number(m[1]), rest: m[2] } : null;
}
