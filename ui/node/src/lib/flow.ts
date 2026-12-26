// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// What the Network page's flow diagram says, worked out from the node's default egress policy, its machines and the
// datapath counters. Pure, so it is tested; the drawing only places these words.

import type { EgressMode, Enforced } from './egress';
import { modeInfo, runningTotal } from './egress';
import { modeOf } from './vmNet';

export interface FlowModel {
  machines: { running: number; total: number; userMode: number; bridged: number };
  policy: { mode: EgressMode | null; label: string; rules: number; blurb: string };
  /** How the edge from policy to the internet is drawn. */
  edge: 'blocked' | 'filtered' | 'recorded' | 'open' | 'unknown';
  edgeLabel: string;
  counters: { flows: number | null; drops: number | null; dns: number | null; bytes: number | null };
}

const numOr = (o: Record<string, unknown> | null | undefined, k: string): number | null => (o && typeof o[k] === 'number' ? (o[k] as number) : null);

export function flowModel(vms: { status: string; backend: string; request?: { network?: unknown } }[], policy: { mode?: string; rules?: unknown[] } | null | undefined, summary: Record<string, unknown> | null | undefined, enforced?: Enforced | null): FlowModel {
  const running = vms.filter((v) => v.status === 'running');
  const modes = running.map((v) => modeOf({ status: v.status, backend: v.backend, request: v.request }));
  const mode = (policy?.mode as EgressMode | undefined) ?? null;
  const known = mode && ['loopback', 'allowlist', 'audit', 'open'].includes(mode) ? mode : null;
  const info = known ? modeInfo(known) : null;
  const rules = Array.isArray(policy?.rules) ? policy!.rules!.length : 0;
  const counters = { flows: numOr(summary, 'flows'), drops: numOr(summary, 'drops'), dns: numOr(summary, 'dns_queries'), bytes: numOr(summary, 'bytes') };
  const { edge, edgeLabel } = edgeOf(known, rules, enforced);
  const unavailable = enforced?.available === false;
  const label = unavailable ? 'Not enforced' : info?.label ?? 'Not reported';
  const blurb = unavailable ? `${enforced?.detail ?? 'This host does not apply a node default.'}.` : info?.blurb ?? 'This daemon did not report a default outbound policy.';
  return {
    machines: { running: running.length, total: vms.length, userMode: modes.filter((m) => m === 'user').length, bridged: modes.filter((m) => m === 'tap' || m === 'macvtap').length },
    policy: { mode: known, label, rules, blurb },
    edge,
    edgeLabel,
    counters,
  };
}

/**
 * The arrow to the internet follows what is enforced on the running machines, not only the default policy.
 * "Nothing leaves" is drawn only when every one of them is reported isolated.
 */
function edgeOf(mode: EgressMode | null, rules: number, enforced: Enforced | null | undefined): { edge: FlowModel['edge']; edgeLabel: string } {
  const c = enforced?.machines ?? {};
  const total = runningTotal(c);
  const allow = `${rules} allowed destination${rules === 1 ? '' : 's'}`;
  if (!enforced) return { edge: 'unknown', edgeLabel: 'Enforcement not reported' };
  if (total === 0) {
    if (!enforced.available) return { edge: 'unknown', edgeLabel: 'Not enforced on this host' };
    if (mode === 'loopback') return { edge: 'blocked', edgeLabel: 'Nothing leaves' };
    if (mode === 'allowlist') return { edge: 'filtered', edgeLabel: allow };
    if (mode === 'audit') return { edge: 'recorded', edgeLabel: 'All allowed, all recorded' };
    if (mode === 'open') return { edge: 'open', edgeLabel: 'Unrestricted' };
    return { edge: 'unknown', edgeLabel: 'Policy not reported' };
  }
  const isolated = c.isolated ?? 0;
  if (isolated === total) return { edge: 'blocked', edgeLabel: 'Nothing leaves' };
  if (c.open) return { edge: 'open', edgeLabel: c.open === total ? 'Unrestricted' : `${c.open} of ${total} unrestricted` };
  if (isolated + (c.allowlist ?? 0) === total) return { edge: 'filtered', edgeLabel: enforced.available && mode === 'allowlist' ? allow : 'Allowed destinations only' };
  if (c.recording === total) return { edge: 'recorded', edgeLabel: 'All allowed, all recorded' };
  return { edge: 'unknown', edgeLabel: 'Not confirmed for every machine' };
}
