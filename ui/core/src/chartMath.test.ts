// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { areaPath, fmtBytes, fmtPct, linePath, loadTone, nearest, niceCeil, ringDash, spanLabel, summarize, type Frame, type Point } from './chartMath';

const F: Frame = { w: 100, h: 50, l: 0, r: 0, t: 0, b: 0 };
const pts = (...v: number[]): Point[] => v.map((x, i) => ({ t: i * 1000, v: x }));

describe('summarize', () => {
  it('gives min, max, average and the latest value', () => {
    expect(summarize(pts(2, 4, 9))).toEqual({ min: 2, max: 9, avg: 5, last: 9, count: 3 });
  });
  it('has nothing to say about no data and ignores NaN', () => {
    expect(summarize([])).toBeNull();
    expect(summarize(pts(NaN))).toBeNull();
  });
});

describe('niceCeil', () => {
  it('rounds up to a readable axis top', () => {
    expect(niceCeil(0.7)).toBe(1);
    expect(niceCeil(37)).toBe(50);
    expect(niceCeil(101)).toBe(200);
    expect(niceCeil(2.3)).toBe(2.5);
    expect(niceCeil(0)).toBe(1);
  });
});

describe('linePath and areaPath', () => {
  it('maps time to x and value to an inverted y', () => {
    expect(linePath(pts(0, 100), F, 0, 1000, 100)).toBe('M0.0,50.0L100.0,0.0');
  });
  it('starts a new segment across a gap and skips NaN', () => {
    const p: Point[] = [{ t: 0, v: 10 }, { t: 1000, v: 10 }, { t: 9000, v: 10 }, { t: 10000, v: NaN }];
    expect(linePath(p, F, 0, 10000, 100, 2000)).toBe('M0.0,45.0L10.0,45.0M90.0,45.0');
  });
  it('closes the area to the baseline and is empty for one point', () => {
    expect(areaPath(pts(0, 100), F, 0, 1000, 100)).toBe('M0.0,50.0L100.0,0.0L100.0,50.0L0.0,50.0Z');
    expect(areaPath(pts(5), F, 0, 1000, 100)).toBe('');
  });
  it('clamps a value above the top', () => {
    expect(linePath(pts(500), F, 0, 0, 100)).toBe('M0.0,0.0');
  });
});

describe('nearest, ringDash, tones and labels', () => {
  it('finds the closest sample in time', () => {
    expect(nearest(pts(1, 2, 3), 1400)).toBe(1);
    expect(nearest([], 5)).toBe(-1);
  });
  it('fills a ring in proportion and clamps', () => {
    const r = ringDash(25, 100, 10);
    expect(r.fill / r.c).toBeCloseTo(0.25);
    expect(ringDash(500, 100, 10).fill).toBeCloseTo(ringDash(100, 100, 10).c);
    expect(ringDash(-1, 100, 10).fill).toBe(0);
    expect(ringDash(5, 0, 10).fill).toBe(0);
  });
  it('turns amber and red as load grows', () => {
    expect([10, 80, 95].map((x) => loadTone(x))).toEqual(['ok', 'warn', 'bad']);
  });
  it('formats bytes, percentages and spans', () => {
    expect(fmtBytes(0)).toBe('0 B');
    expect(fmtBytes(1536)).toBe('1.5 KiB');
    expect(fmtBytes(5 * 1024 ** 3)).toBe('5.0 GiB');
    expect(fmtPct(3.14)).toBe('3.1%');
    expect(fmtPct(42.2)).toBe('42%');
    expect(spanLabel(pts(1, 2, 3))).toBe('2 s');
    expect(spanLabel([{ t: 0, v: 1 }, { t: 600_000, v: 1 }])).toBe('10 min');
    expect(spanLabel([])).toBe('');
  });
});
