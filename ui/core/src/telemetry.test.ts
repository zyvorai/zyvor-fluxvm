// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { cpuPercent, hostCpuPct, hostMemPct, ingestHistory, ingestStats, initial, pushPoint, rate, vmRates, type NodeStats } from './telemetry';

const T0 = Date.parse('2026-12-17T10:00:00Z');
const stat = (sec: number, o: { busy: number; total: number; cpuS: number; rx?: number; vms?: number }): NodeStats => ({
  ts: new Date(T0 + sec * 1000).toISOString(),
  host: { cpus: 8, cpu_busy_ticks: o.busy, cpu_total_ticks: o.total, memory_total_mib: 16000, memory_available_mib: 4000, disk_total_bytes: 1000, disk_free_bytes: 400, vm_count: 1, vms_running: o.vms ?? 1 },
  vms: [{ id: 'a', name: 'web', status: 'running', vcpus: 2, memory_mib: 2048, cpu_seconds_total: o.cpuS, memory_used_bytes: 512 << 20, net_rx_bytes_total: o.rx ?? 0, net_tx_bytes_total: 0, disk_read_bytes_total: 0, disk_write_bytes_total: 0 }],
});

describe('derived numbers', () => {
  it('host CPU is the busy share of the ticks between two samples', () => {
    expect(hostCpuPct({ cpu_busy_ticks: 100, cpu_total_ticks: 1000 }, { cpu_busy_ticks: 150, cpu_total_ticks: 1100 })).toBe(50);
    expect(hostCpuPct(undefined, { cpu_busy_ticks: 1, cpu_total_ticks: 2 })).toBeNull();
    expect(hostCpuPct({ cpu_busy_ticks: 100, cpu_total_ticks: 1000 }, { cpu_busy_ticks: 100, cpu_total_ticks: 1000 })).toBeNull();
    expect(hostCpuPct({}, {})).toBeNull();
  });
  it('memory is used percent, and absent without totals', () => {
    expect(hostMemPct({ memory_total_mib: 16000, memory_available_mib: 4000 })).toBe(75);
    expect(hostMemPct({})).toBeNull();
  });
  it('rates need two samples and a counter that did not go backwards', () => {
    expect(rate(100, 300, 2)).toBe(100);
    expect(rate(300, 100, 2)).toBeNull();
    expect(rate(null, 5, 2)).toBeNull();
    expect(rate(1, 2, 0)).toBeNull();
  });
  it('a VM has no rates on its first sample, then busy cores and bytes per second', () => {
    const a = stat(0, { busy: 0, total: 0, cpuS: 10 }).vms[0];
    const b = stat(5, { busy: 0, total: 0, cpuS: 15, rx: 5000 }).vms[0];
    expect(vmRates(undefined, a, 5)).toEqual({ cores: null, mem: 512 << 20, net: null, disk: null });
    expect(vmRates(a, b, 5)).toMatchObject({ cores: 1, net: 1000, disk: 0 });
    expect(cpuPercent(1, 2)).toBe(50);
  });
});

describe('ingestStats', () => {
  it('builds series as samples arrive and drops machines that are gone', () => {
    let s = initial(T0);
    s = ingestStats(s, stat(0, { busy: 0, total: 100, cpuS: 0 }), T0);
    expect(s.state).toBe('ok');
    expect(s.hostCpu).toHaveLength(0); // needs two samples
    expect(s.hostMem).toHaveLength(1);
    s = ingestStats(s, stat(5, { busy: 40, total: 200, cpuS: 5 }), T0 + 5000);
    expect(s.hostCpu).toEqual([{ t: T0 + 5000, v: 40 }]);
    expect(s.vms.a.cores).toEqual([{ t: T0 + 5000, v: 1 }]);
    expect(s.running).toHaveLength(2);
    s = ingestStats(s, { ...stat(10, { busy: 50, total: 300, cpuS: 6 }), vms: [] }, T0 + 10000);
    expect(s.vms.a).toBeUndefined();
  });
  it('keeps only the last 15 minutes', () => {
    let arr = [{ t: 0, v: 1 }];
    arr = pushPoint(arr, { t: 20 * 60_000, v: 2 }, 20 * 60_000);
    expect(arr).toEqual([{ t: 20 * 60_000, v: 2 }]);
    expect(pushPoint(arr, { t: 20 * 60_000, v: 3 }, 20 * 60_000)).toEqual(arr); // not newer: ignored
  });
});

describe('ingestHistory', () => {
  const hist = (n: number, start: number) => ({
    items: Array.from({ length: n }, (_, i) => ({
      ts: new Date(start + i * 5000).toISOString(),
      memory_total_mib: 16000,
      memory_available_mib: 8000,
      vms: [{ vm_id: 'a', cpu_seconds_total: i * 2.5, rss_bytes: 1000 + i }, { vm_id: 'gone', cpu_seconds_total: 1, rss_bytes: 1 }],
    })),
  });
  it('back-fills memory and per-VM CPU older than the live series, and ignores deleted machines', () => {
    let s = ingestStats(initial(T0), stat(0, { busy: 0, total: 100, cpuS: 0 }), T0);
    s = ingestHistory(s, hist(12, T0 - 60_000), T0);
    expect(s.hostMem.length).toBe(13);
    expect(s.hostMem[0].v).toBe(50);
    expect(s.vms.a.cores).toHaveLength(11);
    expect(s.vms.a.cores[0].v).toBeCloseTo(0.5);
    expect(s.vms.gone).toBeUndefined();
    expect(s.fromDaemon).toBe(60);
  });
  it('does nothing for an empty history (a daemon that just started)', () => {
    const s = ingestStats(initial(T0), stat(0, { busy: 0, total: 100, cpuS: 0 }), T0);
    expect(ingestHistory(s, { items: [] }, T0)).toBe(s);
  });
});
