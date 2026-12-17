// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The shapes and words of the Network observe and capture pages: `GET /v1/netobs/flows`, `/v1/netobs/history`, `/v1/netobs/capture`
// (with POST and DELETE), `/v1/network/hubble/flows` and `/v1/egress/nftables`. Pure, so it is unit-tested.
import type { Tone } from './kube';

export interface Endpoint { ip: string; port: number }
export interface FlowView {
  id: number; vm_id: string; proto: string; client: Endpoint; server: Endpoint; direction: 'outbound' | 'inbound'; first_seen_us: number; last_seen_us: number;
  packets_c2s: number; packets_s2c: number; bytes_c2s: number; bytes_s2c: number; verdict: string; drop_reason?: string | null; app?: string | null; sni?: string | null; dns_queries?: number;
}
export interface FlowsReply { enabled: boolean; items: FlowView[] }

export const flowsOf = (d: unknown): FlowsReply => {
  const o = (d && typeof d === 'object' ? d : {}) as Partial<FlowsReply>;
  return { enabled: o.enabled !== false, items: Array.isArray(o.items) ? o.items : [] };
};

export const VERDICTS = ['allowed', 'denied', 'dropped'] as const;
export const PROTOS = ['tcp', 'udp', 'icmp', 'icmpv6'] as const;
export const verdictTone = (v: string): Tone => (v === 'allowed' ? 'ok' : v === 'denied' ? 'warn' : v === 'dropped' ? 'bad' : 'idle');

export interface FlowFilter { vm: string; proto: string; port: string; host: string; verdict: string; closed: boolean; limit: string }
export const NO_FILTER: FlowFilter = { vm: '', proto: '', port: '', host: '', verdict: '', closed: false, limit: '200' };

const IPV4 = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/;
/** A literal IPv4 or IPv6 address (the daemon parses the same way and rejects anything else). */
export function isIp(s: string): boolean {
  const m = IPV4.exec(s);
  if (m) return m.slice(1).every((x) => Number(x) <= 255);
  return /^[0-9a-f:]+$/i.test(s) && s.includes(':') && s.split(':').length <= 8 && !/:::/.test(s) && (s.match(/::/g) ?? []).length <= 1;
}
export const isPort = (s: string): boolean => /^\d{1,5}$/.test(s) && Number(s) >= 1 && Number(s) <= 65535;
export const isProto = (s: string): boolean => /^(tcp|udp|icmp|icmpv6|proto\d{1,3})$/.test(s);

/** What is wrong with the filter, in words, or ''. */
export function filterProblem(f: FlowFilter): string {
  if (f.port && !isPort(f.port)) return 'The port is a number from 1 to 65535.';
  if (f.host && !isIp(f.host.trim())) return 'The host is an IP address, such as 10.0.2.15 or 2001:db8::1.';
  if (f.proto && !isProto(f.proto)) return 'The protocol is tcp, udp, icmp or icmpv6.';
  if (f.limit && !(Number.isInteger(Number(f.limit)) && Number(f.limit) >= 1 && Number(f.limit) <= 5000)) return 'The row limit is a whole number from 1 to 5000.';
  return '';
}
/** The query string (no leading `?`); empty fields are left out so the daemon's defaults apply. */
export function flowsQuery(f: FlowFilter): string {
  const q = new URLSearchParams();
  if (f.vm) q.set('vm', f.vm);
  if (f.proto) q.set('proto', f.proto);
  if (f.port) q.set('port', f.port);
  if (f.host.trim()) q.set('host', f.host.trim());
  if (f.verdict) q.set('verdict', f.verdict);
  if (f.closed) q.set('closed', 'true');
  q.set('limit', f.limit || '200');
  return q.toString();
}

export const fmtUs = (us: number): string => (us ? new Date(us / 1000).toLocaleTimeString() : '—');
export const flowBytes = (f: Pick<FlowView, 'bytes_c2s' | 'bytes_s2c'>): number => f.bytes_c2s + f.bytes_s2c;

// ---- history -------------------------------------------------------------------------------------------------------------------
export interface RedRow { vm_id: string; peer: string; port: number; proto: string; direction: string; red: { flows: number; packets: number; bytes: number; drops: number; dns_queries: number } }
export interface HistoryWindow { start_us: number; end_us: number; rows: RedRow[] }
export const windowsOf = (d: unknown): { enabled: boolean; windows: HistoryWindow[] } => {
  const o = (d && typeof d === 'object' ? d : {}) as { enabled?: boolean; windows?: HistoryWindow[] };
  return { enabled: o.enabled !== false, windows: Array.isArray(o.windows) ? o.windows : [] };
};
export const windowTotals = (w: HistoryWindow): { flows: number; bytes: number; drops: number; peers: number } => ({
  flows: w.rows.reduce((n, r) => n + (r.red?.flows ?? 0), 0), bytes: w.rows.reduce((n, r) => n + (r.red?.bytes ?? 0), 0),
  drops: w.rows.reduce((n, r) => n + (r.red?.drops ?? 0), 0), peers: new Set(w.rows.map((r) => r.peer)).size,
});
/** The heaviest peers across all windows, by bytes. */
export function topPeers(ws: HistoryWindow[], n = 8): { peer: string; port: number; proto: string; bytes: number; flows: number; drops: number }[] {
  const m = new Map<string, { peer: string; port: number; proto: string; bytes: number; flows: number; drops: number }>();
  for (const w of ws) for (const r of w.rows) {
    const k = `${r.peer}|${r.port}|${r.proto}`;
    const x = m.get(k) ?? { peer: r.peer, port: r.port, proto: r.proto, bytes: 0, flows: 0, drops: 0 };
    x.bytes += r.red?.bytes ?? 0; x.flows += r.red?.flows ?? 0; x.drops += r.red?.drops ?? 0;
    m.set(k, x);
  }
  return [...m.values()].sort((a, b) => b.bytes - a.bytes).slice(0, n);
}

// ---- capture -------------------------------------------------------------------------------------------------------------------
export interface CaptureSession { vm: string; filter: { host?: string | null; port?: number | null; proto?: string | null }; active: boolean; started_us: number; expires_us: number; snaplen: number; packets: number; bytes: number; matched: number; overwritten: number }
export const sessionsOf = (d: unknown): { enabled: boolean; sessions: CaptureSession[] } => {
  const o = (d && typeof d === 'object' ? d : {}) as { enabled?: boolean; sessions?: CaptureSession[] };
  return { enabled: o.enabled !== false, sessions: Array.isArray(o.sessions) ? o.sessions : [] };
};
export const filterWord = (f: CaptureSession['filter']): string => [f.host && `host ${f.host}`, f.port && `port ${f.port}`, f.proto && f.proto].filter(Boolean).join(' · ') || 'no filter';

export interface CaptureDraft { vm: string; host: string; port: string; proto: string; ttl: string }
export const NO_CAPTURE: CaptureDraft = { vm: '', host: '', port: '', proto: '', ttl: '60' };
/** A capture needs a machine and at least one of host, port, protocol: the daemon refuses a capture of the whole interface. */
export function captureProblem(d: CaptureDraft): string {
  if (!d.vm) return 'Choose the machine to capture.';
  if (!d.host.trim() && !d.port && !d.proto) return 'Give at least one of host, port or protocol: capturing a whole interface is refused.';
  if (d.host.trim() && !isIp(d.host.trim())) return 'The host is an IP address, such as 10.0.2.15.';
  if (d.port && !isPort(d.port)) return 'The port is a number from 1 to 65535.';
  if (d.proto && !isProto(d.proto)) return 'The protocol is tcp, udp, icmp or icmpv6.';
  if (!(Number.isInteger(Number(d.ttl)) && Number(d.ttl) >= 1 && Number(d.ttl) <= 3600)) return 'The lifetime is a whole number of seconds from 1 to 3600 (the daemon may cap it lower).';
  return '';
}
export const captureBody = (d: CaptureDraft): Record<string, unknown> => ({
  vm: d.vm, ttl_secs: Number(d.ttl),
  filter: { ...(d.host.trim() ? { host: d.host.trim() } : {}), ...(d.port ? { port: Number(d.port) } : {}), ...(d.proto ? { proto: d.proto } : {}) },
});
export const leftWord = (expires_us: number, now = Date.now()): string => {
  const s = Math.round((expires_us / 1000 - now) / 1000);
  return s <= 0 ? 'ended' : s < 90 ? `${s} s left` : `${Math.round(s / 60)} min left`;
};

// ---- Hubble-style flows --------------------------------------------------------------------------------------------------------
export interface HubbleFlow { time?: string; verdict?: string; summary?: string; ip?: { source?: string; destination?: string }; l4?: { protocol?: string; destination_port?: number }; traffic_direction?: string; bytes?: number; drop_reason_desc?: string | null }
export const hubbleVerdictTone = (v: string | undefined): Tone => (v === 'FORWARDED' ? 'ok' : v === 'DROPPED' ? 'bad' : v === 'AUDIT' ? 'warn' : 'idle');
