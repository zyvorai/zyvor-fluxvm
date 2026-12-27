// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Hand-rolled SVG charts: no chart library, no external requests. Each one has a text alternative (an aria-label that says
// what the numbers are, and a table behind a disclosure for the line chart), shows values on hover and on keyboard focus,
// and says plainly when it has no data.

import { type KeyboardEvent, type ReactNode, useEffect, useId, useState } from 'react';
import { Info } from 'lucide-react';
import { areaPath, fmtPct, linePath, loadTone, nearest, niceCeil, ringDash, spanLabel, summarize, xOf, yOf, type Frame, type Point } from './chartMath';

export type ChartTone = 'ok' | 'warn' | 'bad' | 'info' | 'idle';

/** A small "i" that explains a term on hover and on focus. */
export function Hint({ text, label }: { text: string; label?: string }) {
  const id = useId();
  return (
    <span className="fx-hint">
      <button type="button" className="fx-hint-btn" aria-describedby={id} aria-label={label ?? 'What is this?'}>
        <Info size={13} aria-hidden />
      </button>
      <span role="tooltip" id={id} className="fx-hint-tip">
        {text}
      </span>
    </span>
  );
}

/** A radial gauge. `value` null draws an empty ring with `empty` as the reason. */
export function Ring({ value, max = 100, label, center, sub, tone, size = 132, unit = '%', empty }: { value: number | null; max?: number; label: string; center?: string; sub?: ReactNode; tone?: ChartTone; size?: number; unit?: string; empty?: string }) {
  const r = 52;
  const { c, fill } = ringDash(value ?? 0, max, r);
  const pct = value !== null && max > 0 ? (value / max) * 100 : 0;
  const t: ChartTone = value === null ? 'idle' : (tone ?? loadTone(pct));
  const text = value === null ? '—' : (center ?? (unit === '%' ? fmtPct(value) : `${Math.round(value)}${unit}`));
  return (
    <figure className={`fx-ring fx-tone-${t}`} style={{ width: size }}>
      <svg viewBox="0 0 132 132" width={size} height={size} role="img" aria-label={value === null ? `${label}: no data. ${empty ?? ''}` : `${label}: ${text}`}>
        <circle className="fx-ring-track" cx="66" cy="66" r={r} />
        {value !== null ? <circle className="fx-ring-fill" cx="66" cy="66" r={r} strokeDasharray={`${fill} ${c - fill}`} transform="rotate(-90 66 66)" /> : null}
        <text x="66" y="68" textAnchor="middle" className="fx-ring-num">
          {text}
        </text>
        <text x="66" y="88" textAnchor="middle" className="fx-ring-cap">
          {label}
        </text>
      </svg>
      <figcaption>{value === null ? (empty ?? 'No data') : sub}</figcaption>
    </figure>
  );
}

/** A tiny line for a table row or a card: decoration next to a number that is also written out, so it is hidden from assistive tech unless `label` is given. */
export function MiniSpark({ points, max, tone = 'info', width = 96, height = 28, label }: { points: Point[]; max?: number; tone?: ChartTone; width?: number; height?: number; label?: string }) {
  const ok = points.filter((p) => Number.isFinite(p.v));
  const f: Frame = { w: width, h: height, l: 1, r: 1, t: 2, b: 2 };
  if (ok.length < 2) return <span className="fx-mini-empty" style={{ width, height }} title="Collecting: needs two samples" aria-hidden={label ? undefined : true} />;
  const top = max ?? niceCeil(Math.max(...ok.map((p) => p.v)));
  const t0 = ok[0].t, t1 = ok[ok.length - 1].t;
  const s = summarize(ok)!;
  const a11y = label ? { role: 'img', 'aria-label': `${label}: latest ${s.last.toFixed(1)}, highest ${s.max.toFixed(1)} over ${spanLabel(ok)}` } : { 'aria-hidden': true as const };
  return (
    <svg className={`fx-mini fx-tone-${tone}`} viewBox={`0 0 ${width} ${height}`} width={width} height={height} {...a11y}>
      <path className="fill" d={areaPath(ok, f, t0, t1, top)} />
      <path className="line" d={linePath(ok, f, t0, t1, top)} />
      <circle className="dot" cx={xOf(f, t1, t0, t1)} cy={yOf(f, s.last, top)} r="2" />
    </svg>
  );
}

export interface ChartSeries {
  name: string;
  points: Point[];
  tone?: ChartTone;
}

/** The width of `el`. It takes the element (from a callback ref), not a ref object: a chart with no data yet has no box, and
 *  the observer must attach when the box appears. */
function useWidth(el: HTMLElement | null, fallback = 600): number {
  const [w, setW] = useState(fallback);
  useEffect(() => {
    if (!el || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(([e]) => setW(Math.max(160, Math.round(e.contentRect.width))));
    ro.observe(el);
    setW(Math.max(160, Math.round(el.clientWidth || fallback)));
    return () => ro.disconnect();
  }, [el, fallback]);
  return w;
}

/**
 * A line/area chart over time. Hover or focus it (arrow keys move, Home/End jump) to read exact values; "Show as table" lists them.
 * `empty` is what to say when there is nothing to draw, and `note` is the honest label for where the data comes from.
 */
export function LineChart({ title, series, format = (v) => v.toFixed(1), max, height = 168, empty, note, unit = '' }: { title: string; series: ChartSeries[]; format?: (v: number) => string; max?: number; height?: number; empty: string; note?: string; unit?: string }) {
  const [box, setBox] = useState<HTMLDivElement | null>(null);
  const w = useWidth(box);
  const [at, setAt] = useState<number | null>(null);
  const uid = useId();
  const all = series.flatMap((s) => s.points).filter((p) => Number.isFinite(p.v));
  const main = series[0]?.points.filter((p) => Number.isFinite(p.v)) ?? [];
  if (all.length < 2) {
    return (
      <figure className="fx-chart is-empty">
        <figcaption>
          <b>{title}</b>
        </figcaption>
        <div className="fx-chart-empty" style={{ minHeight: height }}>
          <p>{empty}</p>
        </div>
      </figure>
    );
  }
  const f: Frame = { w, h: height, l: 44, r: 10, t: 8, b: 20 };
  const t0 = Math.min(...all.map((p) => p.t)), t1 = Math.max(...all.map((p) => p.t));
  const top = max ?? niceCeil(Math.max(...all.map((p) => p.v)) * 1.08);
  const idx = at === null ? null : Math.min(at, main.length - 1);
  const sel = idx === null ? null : main[idx];
  const pick = (clientX: number) => {
    const r = box?.getBoundingClientRect();
    if (!r) return;
    const t = t0 + ((clientX - r.left - f.l) / Math.max(1, w - f.l - f.r)) * (t1 - t0);
    setAt(nearest(main, t));
  };
  const key = (e: KeyboardEvent) => {
    const cur = idx ?? main.length - 1;
    if (e.key === 'ArrowLeft') setAt(Math.max(0, cur - 1));
    else if (e.key === 'ArrowRight') setAt(Math.min(main.length - 1, cur + 1));
    else if (e.key === 'Home') setAt(0);
    else if (e.key === 'End') setAt(main.length - 1);
    else if (e.key === 'Escape') setAt(null);
    else return;
    e.preventDefault();
  };
  const s0 = summarize(main);
  const label = `${title}. ${series.map((s) => { const m = summarize(s.points); return m ? `${s.name}: now ${format(m.last)}${unit}, highest ${format(m.max)}${unit}, average ${format(m.avg)}${unit}` : `${s.name}: no data`; }).join('; ')}, over ${spanLabel(main)}. Use the arrow keys to read each value.`;
  const rel = (t: number) => { const s = Math.round((t1 - t) / 1000); return s < 5 ? 'now' : s < 90 ? `${s}s ago` : `${Math.round(s / 60)}m ago`; };
  return (
    <figure className="fx-chart">
      <figcaption>
        <b>{title}</b>
        {note ? <small>{note}</small> : null}
      </figcaption>
      <div ref={setBox} className="fx-chart-box" style={{ height }}>
        <svg
          width={w}
          height={height}
          viewBox={`0 0 ${w} ${height}`}
          role="img"
          aria-label={label}
          tabIndex={0}
          onPointerMove={(e) => pick(e.clientX)}
          onPointerLeave={() => setAt(null)}
          onKeyDown={key}
          onBlur={() => setAt(null)}
        >
          {[0, 0.5, 1].map((g) => (
            <g key={g}>
              <line className="grid" x1={f.l} x2={w - f.r} y1={yOf(f, top * g, top)} y2={yOf(f, top * g, top)} />
              <text className="axis" x={f.l - 6} y={yOf(f, top * g, top) + 3} textAnchor="end">
                {format(top * g)}
                {unit}
              </text>
            </g>
          ))}
          <text className="axis" x={f.l} y={height - 4}>{rel(t0)}</text>
          <text className="axis" x={w - f.r} y={height - 4} textAnchor="end">now</text>
          {series.map((s, i) => {
            const pts = s.points.filter((p) => Number.isFinite(p.v));
            return (
              <g key={s.name} className={`fx-tone-${s.tone ?? (i ? 'warn' : 'info')}`}>
                {i === 0 ? <path className="fill" d={areaPath(pts, f, t0, t1, top)} /> : null}
                <path className="line" d={linePath(pts, f, t0, t1, top, 30_000)} />
              </g>
            );
          })}
          {sel ? (
            <g>
              <line className="cursor" x1={xOf(f, sel.t, t0, t1)} x2={xOf(f, sel.t, t0, t1)} y1={f.t} y2={height - f.b} />
              {series.map((s, i) => {
                const p = s.points[nearest(s.points, sel.t)];
                return p && Math.abs(p.t - sel.t) < 15_000 ? <circle key={s.name} className={`dot fx-tone-${s.tone ?? (i ? 'warn' : 'info')}`} cx={xOf(f, p.t, t0, t1)} cy={yOf(f, p.v, top)} r="4" /> : null;
              })}
            </g>
          ) : null}
        </svg>
        {sel ? (
          <div className="fx-chart-tip" style={{ left: Math.min(w - 150, Math.max(0, xOf(f, sel.t, t0, t1) - 60)) }} role="status">
            <small>{rel(sel.t)}</small>
            {series.map((s) => {
              const p = s.points[nearest(s.points, sel.t)];
              return p ? (
                <div key={s.name}>
                  {series.length > 1 ? `${s.name} ` : ''}
                  <b>
                    {format(p.v)}
                    {unit}
                  </b>
                </div>
              ) : null;
            })}
          </div>
        ) : null}
      </div>
      <details className="fx-chart-table">
        <summary>Show as table</summary>
        <table>
          <caption className="fx-sr">{title}: last values</caption>
          <thead>
            <tr>
              <th scope="col">When</th>
              {series.map((s) => (
                <th scope="col" key={s.name}>{s.name}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {main.slice(-12).reverse().map((p) => (
              <tr key={p.t}>
                <td>{rel(p.t)}</td>
                {series.map((s) => {
                  const q = s.points[nearest(s.points, p.t)];
                  return <td key={s.name}>{q ? `${format(q.v)}${unit}` : '—'}</td>;
                })}
              </tr>
            ))}
          </tbody>
        </table>
        {s0 ? <p className="fx-muted" id={uid}>Lowest {format(s0.min)}{unit}, highest {format(s0.max)}{unit}, average {format(s0.avg)}{unit} over {spanLabel(main)}.</p> : null}
      </details>
    </figure>
  );
}

/** A segmented bar: the share of each state in a fleet. Segments with no machines are left out; all zero says so. */
export function StackBar({ parts, label, emptyText = 'Nothing here yet' }: { parts: { key: string; label: string; value: number; tone: ChartTone }[]; label: string; emptyText?: string }) {
  const total = parts.reduce((a, p) => a + p.value, 0);
  return (
    <div className="fx-stack">
      <div className="fx-stack-bar" role="img" aria-label={total ? `${label}: ${parts.filter((p) => p.value).map((p) => `${p.value} ${p.label}`).join(', ')}` : `${label}: ${emptyText}`}>
        {total === 0 ? <span className="fx-stack-seg fx-tone-idle" style={{ flexGrow: 1, opacity: 0.35 }} /> : parts.filter((p) => p.value > 0).map((p) => <span key={p.key} className={`fx-stack-seg fx-tone-${p.tone}`} style={{ flexGrow: p.value }} title={`${p.value} ${p.label}`} />)}
      </div>
      <ul className="fx-stack-legend">
        {parts.map((p) => (
          <li key={p.key} className={`fx-tone-${p.tone} ${p.value ? '' : 'is-zero'}`}>
            <i aria-hidden /> <b>{p.value}</b> {p.label}
          </li>
        ))}
      </ul>
    </div>
  );
}

/** Inline-SVG pictures for empty states (no external assets). */
export function Art({ kind }: { kind: 'machines' | 'chart' | 'network' | 'events' | 'alerts' | 'generic' }) {
  const common = { viewBox: '0 0 160 110', width: 160, height: 110, 'aria-hidden': true, className: 'fx-art' } as const;
  if (kind === 'machines')
    return (
      <svg {...common}>
        <rect className="a1" x="26" y="18" width="108" height="64" rx="10" />
        <rect className="a2" x="38" y="30" width="84" height="40" rx="5" />
        <path className="a3" d="M60 92h40M80 82v10" />
        <path className="a4" pathLength={1} d="M52 50l10 8-10 8M70 66h18" />
      </svg>
    );
  if (kind === 'chart')
    return (
      <svg {...common}>
        <rect className="a1" x="20" y="14" width="120" height="78" rx="10" />
        <path className="a3" d="M34 78h92M34 56h92M34 34h92" opacity=".35" />
        <path className="a4" pathLength={1} d="M36 74c14-4 18-22 32-20s16 14 30 8 18-28 28-30" />
        <circle className="a2" cx="126" cy="32" r="4" />
      </svg>
    );
  if (kind === 'network')
    return (
      <svg {...common}>
        <circle className="a2" cx="30" cy="55" r="12" />
        <circle className="a2" cx="130" cy="30" r="12" />
        <circle className="a2" cx="130" cy="80" r="12" />
        <rect className="a1" x="62" y="38" width="36" height="34" rx="8" />
        <path className="a4" pathLength={1} d="M42 55h20M98 48l20-14M98 62l20 14" />
      </svg>
    );
  if (kind === 'alerts')
    return (
      <svg {...common}>
        <path className="a1" d="M80 14l46 16v30c0 26-19 40-46 50-27-10-46-24-46-50V30z" />
        <circle className="a2" cx="80" cy="56" r="18" />
        <path className="a4" pathLength={1} d="M70 57l8 8 15-17" />
      </svg>
    );
  if (kind === 'events')
    return (
      <svg {...common}>
        <path className="a3" d="M40 16v80" />
        {[26, 54, 82].map((y) => (
          <g key={y}>
            <circle className="a2" cx="40" cy={y} r="6" />
            <rect className="a1" x="56" y={y - 8} width={70 - (y % 3) * 6} height="16" rx="6" />
          </g>
        ))}
      </svg>
    );
  return (
    <svg {...common}>
      <circle className="a1" cx="80" cy="55" r="38" />
      <circle className="a2" cx="80" cy="55" r="18" />
      <path className="a4" pathLength={1} d="M80 33v-12M80 89v12M58 55H46M114 55h-12" />
    </svg>
  );
}
