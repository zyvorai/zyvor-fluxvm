// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { LineChart, MiniSpark, Ring, StackBar } from './Charts';
import { Breadcrumb, StatusPill } from './shell';

const pts = (...v: number[]) => v.map((x, i) => ({ t: 1_000_000 + i * 5000, v: x }));

describe('LineChart', () => {
  const html = renderToStaticMarkup(<LineChart title="CPU" unit="%" series={[{ name: 'CPU', points: pts(10, 40, 25, 60) }]} empty="No samples" note="Since you opened this page" />);
  it('draws the line, an accessible summary and the honest source note', () => {
    expect(html).toContain('<path class="line"');
    expect(html).toContain('role="img"');
    expect(html).toMatch(/aria-label="CPU\. CPU: now 60\.0%, highest 60\.0%, average 33\.8%/);
    expect(html).toContain('Since you opened this page');
    expect(html).toContain('tabindex="0"');
  });
  it('has a table fallback with the values', () => {
    expect(html).toContain('Show as table');
    expect(html).toContain('<th scope="col">CPU</th>');
    expect(html).toContain('60.0%');
  });
  it('says plainly when there is no data, instead of drawing an empty axis', () => {
    const e = renderToStaticMarkup(<LineChart title="CPU" series={[{ name: 'CPU', points: pts(5) }]} empty="CPU needs a second sample." />);
    expect(e).toContain('CPU needs a second sample.');
    expect(e).not.toContain('<svg');
  });
});

describe('Ring', () => {
  it('shows the value and fills in proportion', () => {
    const h = renderToStaticMarkup(<Ring value={42} label="Memory" sub="4 GiB of 8 GiB" />);
    expect(h).toContain('Memory: 42%');
    expect(h).toContain('fx-ring-fill');
    expect(h).toContain('4 GiB of 8 GiB');
  });
  it('without a number it says why, and draws no fill', () => {
    const h = renderToStaticMarkup(<Ring value={null} label="CPU" empty="Needs two samples." />);
    expect(h).toContain('no data');
    expect(h).toContain('Needs two samples.');
    expect(h).not.toContain('fx-ring-fill');
  });
});

describe('MiniSpark, StackBar, shell pieces', () => {
  it('a sparkline with one point is an empty placeholder, hidden from assistive tech', () => {
    expect(renderToStaticMarkup(<MiniSpark points={pts(1)} />)).toContain('fx-mini-empty');
  });
  it('a labelled sparkline carries its numbers in text', () => {
    expect(renderToStaticMarkup(<MiniSpark points={pts(1, 5, 3)} label="web CPU" />)).toMatch(/aria-label="web CPU: latest 3\.0, highest 5\.0/);
  });
  it('the fleet strip names every count, and an empty fleet says so', () => {
    const h = renderToStaticMarkup(<StackBar label="Machines" parts={[{ key: 'r', label: 'running', value: 2, tone: 'ok' }, { key: 'f', label: 'failed', value: 0, tone: 'bad' }]} />);
    expect(h).toContain('Machines: 2 running');
    expect(renderToStaticMarkup(<StackBar label="Machines" emptyText="No machines yet" parts={[{ key: 'r', label: 'running', value: 0, tone: 'ok' }]} />)).toContain('Machines: No machines yet');
  });
  it('the breadcrumb marks the current page and the pill names the host', () => {
    expect(renderToStaticMarkup(<Breadcrumb items={[{ label: 'Home', to: '/' }, { label: 'Machines' }]} />)).toContain('aria-current="page"');
    expect(renderToStaticMarkup(<Breadcrumb items={[{ label: 'Home', to: '/' }]} />)).toBe('');
    const p = renderToStaticMarkup(<StatusPill state="connected" host="127.0.0.1:7788" version="v0.4.35" />);
    expect(p).toContain('Connected · v0.4.35');
    expect(p).toContain('127.0.0.1:7788');
  });
});
