// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
// @vitest-environment jsdom

import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { LineChart } from './Charts';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
afterEach(() => vi.unstubAllGlobals());

const pts = (...v: number[]) => v.map((x, i) => ({ t: 1_000_000 + i * 5000, v: x }));

describe('LineChart width', () => {
  it('follows its box even when the box only appears once there is data', async () => {
    let resize: ((width: number) => void) | undefined;
    vi.stubGlobal('ResizeObserver', class {
      constructor(cb: (e: { contentRect: { width: number } }[]) => void) { resize = (width) => cb([{ contentRect: { width } }]); }
      observe() {}
      disconnect() {}
    });
    const el = document.createElement('div');
    const root = createRoot(el);
    const chart = (n: number[]) => <LineChart title="CPU" series={[{ name: 'CPU', points: pts(...n) }]} empty="No samples" />;
    await act(async () => root.render(chart([])));
    expect(el.querySelector('svg.lucide, .fx-chart-box svg')).toBeNull();
    await act(async () => root.render(chart([10, 40, 25])));
    expect(resize, 'the box is observed').toBeDefined();
    await act(async () => resize!(320));
    expect(el.querySelector('.fx-chart-box svg')!.getAttribute('width')).toBe('320');
    await act(async () => root.unmount());
  });
});
