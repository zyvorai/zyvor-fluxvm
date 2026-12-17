// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Words and checks for the smaller Network actions: remote identities in the IP cache (`POST /v1/network/ipcache/remote`, `DELETE
// /v1/network/ipcache/remote/{identity}`), `POST /v1/network/refresh-dns` and `GET /v1/egress/nftables`.

/** A CIDR such as 10.1.0.0/16 or 2001:db8::/32, as written (the daemon checks it again). */
export function isCidr(s: string): boolean {
  const [addr, len, extra] = s.trim().split('/');
  if (extra !== undefined || len === undefined || !/^\d{1,3}$/.test(len)) return false;
  const n = Number(len);
  const m = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(addr);
  if (m) return n <= 32 && m.slice(1).every((x) => Number(x) <= 255);
  return addr.includes(':') && /^[0-9a-f:]+$/i.test(addr) && n <= 128 && (addr.match(/::/g) ?? []).length <= 1 && addr.split(':').length <= 8;
}
export const splitCidrs = (s: string): string[] => s.split(/[\s,]+/).map((x) => x.trim()).filter(Boolean);

export interface RemoteDraft { identity: string; cidrs: string }
export const NO_REMOTE: RemoteDraft = { identity: '', cidrs: '' };
/** Identities are 32-bit numbers; 0 and the reserved low range belong to the host. */
export function remoteProblem(d: RemoteDraft): string {
  if (!/^\d+$/.test(d.identity) || Number(d.identity) < 1 || Number(d.identity) > 4294967295) return 'The identity is a number from 1 to 4294967295.';
  const c = splitCidrs(d.cidrs);
  if (c.length === 0) return 'List at least one CIDR, such as 10.1.0.0/16.';
  const bad = c.find((x) => !isCidr(x));
  return bad ? `${bad} is not a CIDR (address/length, such as 10.1.0.0/16).` : '';
}
export const remoteBody = (d: RemoteDraft): { identity: number; cidrs: string[] } => ({ identity: Number(d.identity), cidrs: splitCidrs(d.cidrs) });
export const identityValid = (s: string): boolean => /^\d+$/.test(s) && Number(s) >= 1 && Number(s) <= 4294967295;

export const REMOTE_WARNING = 'This adds the CIDRs to this node\'s IP cache under that identity, so policies that select the identity apply to them. It does not set up a mesh: traffic between nodes is not routed for you.';
export const REFRESH_DNS_NOTE = 'Re-resolves the DNS names that policies name (toFQDNs) and updates the datapath. Policies refresh on their own as records expire; use this after changing DNS.';

/** The tidy form of a reply `{refreshed: n}` (a number, a list, or a bool). */
export function refreshedWord(r: unknown): string {
  const v = r && typeof r === 'object' ? (r as { refreshed?: unknown }).refreshed : undefined;
  const n = Array.isArray(v) ? v.length : typeof v === 'number' ? v : v === true ? 1 : 0;
  return n === 0 ? 'No DNS-based policy needed an update.' : `${n} DNS-based ${n === 1 ? 'policy was' : 'policies were'} refreshed.`;
}
