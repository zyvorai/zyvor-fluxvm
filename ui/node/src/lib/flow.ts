// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// What the Network page's flow diagram says, worked out from the node's default egress policy, its machines and the
// datapath counters. Pure, so it is tested; the drawing only places these words.

import type { EgressMode } from './egress';
import { modeInfo } from './egress';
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

export function flowModel(vms: { status: string; backend: string; request?: { network?: unknown } }[], policy: { mode?: string; rules?: unknown[] } | null | undefined, summary: Record<string, unknown> | null | undefined): FlowModel {
  const running = vms.filter((v) => v.status === 'running');
  const modes = running.map((v) => modeOf({ status: v.status, backend: v.backend, request: v.request }));
  const mode = (policy?.mode as EgressMode | undefined) ?? null;
  const known = mode && ['loopback', 'allowlist', 'audit', 'open'].includes(mode) ? mode : null;
  const info = known ? modeInfo(known) : null;
  const rules = Array.isArray(policy?.rules) ? policy!.rules!.length : 0;
  const counters = { flows: numOr(summary, 'flows'), drops: numOr(summary, 'drops'), dns: numOr(summary, 'dns_queries'), bytes: numOr(summary, 'bytes') };
  const edge: FlowModel['edge'] = known === 'loopback' ? 'blocked' : known === 'allowlist' ? 'filtered' : known === 'audit' ? 'recorded' : known === 'open' ? 'open' : 'unknown';
  const edgeLabel = { blocked: 'Nothing leaves', filtered: `${rules} allowed destination${rules === 1 ? '' : 's'}`, recorded: 'All allowed, all recorded', open: 'Unrestricted', unknown: 'Policy not reported' }[edge];
  return {
    machines: { running: running.length, total: vms.length, userMode: modes.filter((m) => m === 'user').length, bridged: modes.filter((m) => m === 'tap' || m === 'macvtap').length },
    policy: { mode: known, label: info?.label ?? 'Not reported', rules, blurb: info?.blurb ?? 'This daemon did not report a default outbound policy.' },
    edge,
    edgeLabel,
    counters,
  };
}
