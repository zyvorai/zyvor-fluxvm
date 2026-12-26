// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { Card, Hint, Skeleton, api, fmtBytes, useShared } from '@fluxvm/ui-core';
import type { EgressView } from '../lib/egress';
import { flowModel } from '../lib/flow';
import { useVms } from '../lib/shared';

const n = (v: number | null): string => (v === null ? 'not reported' : v.toLocaleString());

/** Machines, the outbound policy and the internet as one picture, with the datapath's own counters on the arrows. */
export function NetworkFlow() {
  const vms = useVms();
  const pol = useShared('net-egress-default', () => api.get<EgressView>('/v1/network/egress/defaults').catch(() => null), 10000);
  const sum = useShared('netobs', () => api.get<Record<string, unknown>>('/v1/netobs/summary').catch(() => null), 8000);
  if ((vms.loading && !vms.data) || (pol.loading && pol.data === null)) return <Card title="How traffic leaves"><Skeleton h={190} /></Card>;
  const m = flowModel(vms.data?.items ?? [], pol.data?.policy, sum.data, pol.data?.enforced);
  const stroke = m.edge === 'blocked' ? 'deny' : m.edge === 'unknown' ? '' : 'live';
  const counters = m.counters;
  const text = `${m.machines.running} of ${m.machines.total} machines running (${m.machines.userMode} on user-mode NAT, ${m.machines.bridged} bridged) have this outbound result: ${m.edgeLabel}. Node default policy: ${m.policy.label}. Datapath counters: ${n(counters.flows)} flows, ${n(counters.drops)} drops, ${n(counters.dns)} DNS queries.`;
  return (
    <Card title={<>How traffic leaves <Hint text="Egress policy is the node-wide rule for what machines may reach on the internet. The datapath is the part of the host's network stack (eBPF on Linux) that applies the rule and counts the packets." label="What do egress policy and datapath mean?" /></>}>
      <svg className="fx-flow" viewBox="0 30 760 140" role="img" aria-label={text}>
        <defs>
          <marker id="fx-arrow-blue" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto"><path d="M0 0L10 5L0 10z" className="ah-blue" /></marker>
          <marker id="fx-arrow-red" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto"><path d="M0 0L10 5L0 10z" className="ah-red" /></marker>
        </defs>
        <rect className="node" x="10" y="55" width="190" height="100" rx="16" />
        <text className="t1" x="105" y="95" textAnchor="middle">Machines</text>
        <text className="t2" x="105" y="116" textAnchor="middle">{m.machines.running} running of {m.machines.total}</text>
        <text className="t2" x="105" y="134" textAnchor="middle">{m.machines.userMode} NAT · {m.machines.bridged} bridged</text>
        <path className={`edge ${stroke}`} d="M200 105H285" markerEnd="url(#fx-arrow-blue)" />
        <text className="t2" x="242" y="95" textAnchor="middle">{n(counters.flows)} flows</text>
        <rect className="node policy" x="285" y="45" width="190" height="120" rx="16" />
        <text className="t1" x="380" y="85" textAnchor="middle">Egress policy</text>
        <text className="t2" x="380" y="106" textAnchor="middle">node default: {m.policy.label}</text>
        <text className="t2" x="380" y="126" textAnchor="middle">{m.policy.mode === 'allowlist' && m.edge === 'filtered' ? `${m.policy.rules} rule${m.policy.rules === 1 ? '' : 's'}` : m.edgeLabel}</text>
        <path className={`edge ${stroke}`} d="M475 105H560" markerEnd={m.edge === 'blocked' ? 'url(#fx-arrow-red)' : 'url(#fx-arrow-blue)'} />
        <text className="t2" x="517" y="95" textAnchor="middle">{m.edge === 'blocked' ? `${n(counters.drops)} dropped` : counters.bytes !== null ? fmtBytes(counters.bytes) : ''}</text>
        <rect className="node net" x="560" y="55" width="190" height="100" rx="16" />
        <text className="t1" x="655" y="95" textAnchor="middle">Internet</text>
        <text className="t2" x="655" y="116" textAnchor="middle">{m.edge === 'blocked' ? 'unreachable from machines' : m.edge === 'filtered' ? 'allowed destinations only' : m.edge === 'unknown' ? 'not confirmed' : 'reachable'}</text>
        <text className="t2" x="655" y="134" textAnchor="middle">{n(counters.dns)} DNS queries</text>
      </svg>
      <p className="fx-muted" style={{ margin: '8px 0 0', fontSize: 13 }}>{m.policy.blurb} Machines can override the node default; see Outbound below. Counters come from the datapath and are totals, not a time series.</p>
    </Card>
  );
}
