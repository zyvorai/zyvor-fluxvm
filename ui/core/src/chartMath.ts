// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Geometry and number formatting for the hand-rolled SVG charts. Pure, so it is unit tested.

export interface Point {
  /** Epoch milliseconds. */
  t: number;
  v: number;
}

export interface Summary {
  min: number;
  max: number;
  avg: number;
  last: number;
  count: number;
}

export function summarize(points: Point[]): Summary | null {
  const v = points.map((p) => p.v).filter(Number.isFinite);
  if (!v.length) return null;
  const sum = v.reduce((a, b) => a + b, 0);
  return { min: Math.min(...v), max: Math.max(...v), avg: sum / v.length, last: v[v.length - 1], count: v.length };
}

/** A round top for an axis: 1, 2, 2.5, 5 or 10 times a power of ten, at least `max`. */
export function niceCeil(max: number): number {
  if (!(max > 0) || !Number.isFinite(max)) return 1;
  const p = 10 ** Math.floor(Math.log10(max));
  const f = max / p;
  const step = f <= 1 ? 1 : f <= 2 ? 2 : f <= 2.5 ? 2.5 : f <= 5 ? 5 : 10;
  return step * p;
}

export interface Frame {
  w: number;
  h: number;
  /** Plot area padding. */
  l: number;
  r: number;
  t: number;
  b: number;
}

export const xOf = (f: Frame, t: number, t0: number, t1: number): number => f.l + (t1 > t0 ? ((t - t0) / (t1 - t0)) * (f.w - f.l - f.r) : 0);
export const yOf = (f: Frame, v: number, top: number): number => f.t + (1 - Math.max(0, Math.min(v, top)) / (top > 0 ? top : 1)) * (f.h - f.t - f.b);

/** SVG path data for a line through the points, gaps in time (more than `gap` ms) start a new segment so a pause is not drawn as a ramp. */
export function linePath(points: Point[], f: Frame, t0: number, t1: number, top: number, gap = Infinity): string {
  let d = '';
  let prev: Point | null = null;
  for (const p of points) {
    if (!Number.isFinite(p.v)) {
      prev = null;
      continue;
    }
    d += `${prev && p.t - prev.t <= gap ? 'L' : 'M'}${xOf(f, p.t, t0, t1).toFixed(1)},${yOf(f, p.v, top).toFixed(1)}`;
    prev = p;
  }
  return d;
}

/** The same line closed down to the baseline, for the soft fill under it. Empty when there are fewer than two points. */
export function areaPath(points: Point[], f: Frame, t0: number, t1: number, top: number): string {
  const ok = points.filter((p) => Number.isFinite(p.v));
  if (ok.length < 2) return '';
  const base = (f.h - f.b).toFixed(1);
  const line = linePath(ok, f, t0, t1, top);
  return `${line}L${xOf(f, ok[ok.length - 1].t, t0, t1).toFixed(1)},${base}L${xOf(f, ok[0].t, t0, t1).toFixed(1)},${base}Z`;
}

/** Index of the point nearest in time to `t`, or -1 for no points. */
export function nearest(points: Point[], t: number): number {
  let best = -1;
  let d = Infinity;
  points.forEach((p, i) => {
    const x = Math.abs(p.t - t);
    if (x < d) (d = x), (best = i);
  });
  return best;
}

/** Ring gauge geometry: circumference and the filled length for `value` of `max` (clamped to 0..max). */
export function ringDash(value: number, max: number, r: number): { c: number; fill: number } {
  const c = 2 * Math.PI * r;
  const frac = max > 0 ? Math.max(0, Math.min(1, value / max)) : 0;
  return { c, fill: c * frac };
}

/** Severity of a utilisation figure: where it turns amber and red. */
export const loadTone = (pct: number, warn = 75, bad = 90): 'ok' | 'warn' | 'bad' => (pct >= bad ? 'bad' : pct >= warn ? 'warn' : 'ok');

export function fmtBytes(n: number): string {
  if (!Number.isFinite(n)) return '—';
  const u = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  let v = Math.abs(n);
  let i = 0;
  while (v >= 1024 && i < u.length - 1) (v /= 1024), i++;
  return `${i === 0 ? v.toFixed(0) : v >= 100 ? v.toFixed(0) : v.toFixed(1)} ${u[i]}`;
}
export const fmtRate = (bps: number): string => `${fmtBytes(bps)}/s`;
export const fmtPct = (p: number): string => (p >= 100 ? p.toFixed(0) : p.toFixed(p >= 10 ? 0 : 1)) + '%';

/** "5 min", "90 s", "1 h": how long a series spans. */
export function spanLabel(points: Point[]): string {
  if (points.length < 2) return '';
  const s = Math.round((points[points.length - 1].t - points[0].t) / 1000);
  return s < 90 ? `${s} s` : s < 5400 ? `${Math.round(s / 60)} min` : `${(s / 3600).toFixed(1)} h`;
}
