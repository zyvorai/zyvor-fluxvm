// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { NO_CAPTURE, NO_FILTER, captureBody, captureProblem, filterProblem, filterWord, flowsOf, flowsQuery, isIp, leftWord, sessionsOf, topPeers, windowTotals, windowsOf, type HistoryWindow } from './netobs';

const row = (peer: string, bytes: number, drops = 0) => ({ vm_id: 'vm-0', peer, port: 443, proto: 'tcp', direction: 'outbound', red: { flows: 1, packets: 2, bytes, drops, dns_queries: 0 } });

describe('netobs filters', () => {
  it('accepts addresses the daemon parses and rejects the rest', () => {
    for (const ok of ['10.0.2.15', '255.255.255.255', '2001:db8::1', '::1']) expect(isIp(ok), ok).toBe(true);
    for (const bad of ['', '256.1.1.1', '10.0.2', 'example.com', '1:2:3:4:5:6:7:8:9', 'a::b::c']) expect(isIp(bad), bad).toBe(false);
  });
  it('names the field that is wrong', () => {
    expect(filterProblem(NO_FILTER)).toBe('');
    expect(filterProblem({ ...NO_FILTER, port: '70000' })).toMatch(/port/);
    expect(filterProblem({ ...NO_FILTER, host: 'web' })).toMatch(/host/);
    expect(filterProblem({ ...NO_FILTER, proto: 'sctp' })).toMatch(/protocol/);
    expect(filterProblem({ ...NO_FILTER, limit: '0' })).toMatch(/limit/);
  });
  it('builds a query with only what is set', () => {
    expect(flowsQuery(NO_FILTER)).toBe('limit=200');
    expect(flowsQuery({ ...NO_FILTER, proto: 'tcp', port: '443', verdict: 'dropped', closed: true, host: ' 10.0.0.1 ' })).toBe('proto=tcp&port=443&host=10.0.0.1&verdict=dropped&closed=true&limit=200');
  });
  it('reads a disabled or odd reply as empty, not as an error', () => {
    expect(flowsOf({ enabled: false, items: [] })).toEqual({ enabled: false, items: [] });
    expect(flowsOf(null)).toEqual({ enabled: true, items: [] });
    expect(windowsOf({ windows: 5 }).windows).toEqual([]);
    expect(sessionsOf(undefined).sessions).toEqual([]);
  });
});

describe('history', () => {
  const ws: HistoryWindow[] = [{ start_us: 1, end_us: 2, rows: [row('1.1.1.1', 100), row('2.2.2.2', 900, 3)] }, { start_us: 2, end_us: 3, rows: [row('1.1.1.1', 500)] }];
  it('totals a window', () => expect(windowTotals(ws[0])).toEqual({ flows: 2, bytes: 1000, drops: 3, peers: 2 }));
  it('ranks peers across windows by bytes', () => {
    const t = topPeers(ws);
    expect(t.map((x) => [x.peer, x.bytes])).toEqual([['2.2.2.2', 900], ['1.1.1.1', 600]]);
    expect(topPeers(ws, 1)).toHaveLength(1);
  });
});

describe('capture', () => {
  const ok = { ...NO_CAPTURE, vm: 'vm-0', port: '443' };
  it('refuses a capture with no filter, as the daemon does', () => {
    expect(captureProblem({ ...NO_CAPTURE, vm: 'vm-0' })).toMatch(/at least one/);
    expect(captureProblem(NO_CAPTURE)).toMatch(/Choose the machine/);
    expect(captureProblem(ok)).toBe('');
    expect(captureProblem({ ...ok, ttl: '0' })).toMatch(/lifetime/);
    expect(captureProblem({ ...ok, host: 'x' })).toMatch(/host/);
  });
  it('builds the body the daemon reads', () => {
    expect(captureBody({ ...ok, host: '10.0.2.15', proto: 'tcp' })).toEqual({ vm: 'vm-0', ttl_secs: 60, filter: { host: '10.0.2.15', port: 443, proto: 'tcp' } });
  });
  it('words a session', () => {
    expect(filterWord({ port: 443, proto: 'tcp' })).toBe('port 443 · tcp');
    expect(filterWord({})).toBe('no filter');
    expect(leftWord((Date.now() + 30000) * 1000)).toMatch(/s left/);
    expect(leftWord(1)).toBe('ended');
  });
});
