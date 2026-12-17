// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The smaller Network pieces: the detail view of one virtual network, security group or Cilium policy, remote identities in the IP
// cache, the DNS refresh, and the nftables snippet that redirects outbound traffic. Each reads what the daemon says and shows it
// as it is; the changing ones are admin actions behind a typed confirmation.
import { useState, type ReactNode } from 'react';
import { Copy, RefreshCw } from 'lucide-react';
import { Button, Card, EmptyState, Field, KV, Sheet, Skeleton, api, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { useAct } from '../lib/act';
import { type SecurityGroup, type VnetStatus, describePolicy } from '../lib/network';
import { NO_REMOTE, REFRESH_DNS_NOTE, REMOTE_WARNING, identityValid, refreshedWord, remoteBody, remoteProblem, type RemoteDraft } from '../lib/netExtra';
import { canChange, denied, useGate } from '../lib/gate';
import { RoleNote, TypedConfirm } from './hw';

function Detail<T>({ title, onClose, load, deps, children }: { title: string; onClose: () => void; load: () => Promise<T>; deps: unknown[]; children: (d: T) => ReactNode }) {
  const p = usePoll(load, 10000, deps);
  return (
    <Sheet open title={title} onClose={onClose}>
      {p.error && !p.data ? <p className="fx-error" role="alert">{p.error.message}</p> : !p.data ? <Skeleton h={120} /> : children(p.data)}
    </Sheet>
  );
}

export function VnetDetail({ vni, onClose }: { vni: number; onClose: () => void }) {
  return (
    <Detail<VnetStatus> title={`Network ${vni}`} onClose={onClose} deps={[vni]} load={() => api.get<VnetStatus>(`/v1/network/vnets/${vni}`)}>
      {(v) => (
        <>
          <KV rows={[['Network', v.config.cidr], ['Gateway', `${v.config.gateway} (${v.gateway_mac || 'no MAC yet'})`], ['Uplink', v.config.uplink ?? 'none: guests cannot reach out'], ['SNAT address', v.config.snat_address ?? '—'], ['Remote endpoints', v.remote_endpoints ?? 0]]} />
          <h3>Guests on this node</h3>
          {v.local_endpoints?.length ? <ul>{v.local_endpoints.map((ip) => <li key={ip} className="fx-mono">{ip}</li>)}</ul> : <p className="fx-muted">No guest is attached.</p>}
          <h3>Floating IPs</h3>
          {v.config.floating_ips?.length ? <ul>{v.config.floating_ips.map((f) => <li key={f.address} className="fx-mono">{f.address} → {f.ip}</li>)}</ul> : <p className="fx-muted">None.</p>}
        </>
      )}
    </Detail>
  );
}

export function GroupDetail({ name, onClose }: { name: string; onClose: () => void }) {
  return (
    <Detail<SecurityGroup> title={`Group ${name}`} onClose={onClose} deps={[name]} load={() => api.get<SecurityGroup>(`/v1/network/groups/${encodeURIComponent(name)}`)}>
      {(g) => (
        <>
          <KV rows={[['Policy', describePolicy(g.policy)], ['Identity', g.identity ?? '—'], ['Priority', g.priority ?? 0], ['Labels', g.labels?.length ? g.labels.join(', ') : 'matches by name only'], ['Description', g.description ?? '—']]} />
          <h3>Allowed destinations</h3>
          {g.policy?.allow_cidrs?.length || g.policy?.allow_ports?.length ? <p className="fx-mono">{[...(g.policy?.allow_cidrs ?? []), ...(g.policy?.allow_ports ?? [])].join('  ')}</p> : <p className="fx-muted">No allow list.</p>}
          {g.policy?.deny_cidrs?.length ? <><h3>Denied</h3><p className="fx-mono">{g.policy.deny_cidrs.join('  ')}</p></> : null}
        </>
      )}
    </Detail>
  );
}

export function PolicyDetail({ name, onClose }: { name: string; onClose: () => void }) {
  return (
    <Detail<Record<string, unknown>> title={`Policy ${name}`} onClose={onClose} deps={[name]} load={() => api.get<Record<string, unknown>>(`/v1/network/cnp/${encodeURIComponent(name)}`)}>
      {(p) => <pre className="fx-code" aria-label="Policy as stored">{JSON.stringify(p, null, 2)}</pre>}
    </Detail>
  );
}

/** Remote identities: CIDRs another node's identity owns, so policies that select the identity apply to them here. */
export function RemoteIdentities({ notify }: { notify: Notify }) {
  const role = useGate();
  const allowed = canChange(role);
  const { busy, run } = useAct(notify);
  const [draft, setDraft] = useState<RemoteDraft | null>(null);
  const [del, setDel] = useState('');
  const problem = draft ? remoteProblem(draft) : '';
  return (
    <>
      <Card title="Remote identities" action={<Button size="sm" disabled={!allowed} title={denied(role)} onClick={() => setDraft(NO_REMOTE)}>Add or update</Button>}>
        <RoleNote allowed={allowed} />
        <p className="fx-muted" style={{ marginTop: 0 }}>{REMOTE_WARNING} The IP cache above shows the result.</p>
        <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
          <input className="fx-input" aria-label="Identity to remove" placeholder="Identity number" inputMode="numeric" value={del} onChange={(e) => setDel(e.target.value)} style={{ maxWidth: 180 }} />
          <TypedRemove id={del} disabled={!allowed || !identityValid(del)} title={denied(role)} notify={notify} onDone={() => setDel('')} />
        </div>
      </Card>
      <Sheet open={!!draft} title="Add or update a remote identity" onClose={() => setDraft(null)}>
        {draft ? (
          <>
            <Field label="Identity" hint="The number the other node gave this group.">{(id) => <input id={id} className="fx-input" inputMode="numeric" value={draft.identity} onChange={(e) => setDraft({ ...draft, identity: e.target.value })} />}</Field>
            <Field label="CIDRs" hint="Separated by spaces or commas. These replace the identity's earlier list.">{(id) => <textarea id={id} className="fx-input fx-mono" rows={3} value={draft.cidrs} onChange={(e) => setDraft({ ...draft, cidrs: e.target.value })} />}</Field>
            {(draft.identity || draft.cidrs) && problem ? <p className="fx-error" role="alert">{problem}</p> : null}
            <div className="fx-actions"><Button variant="primary" disabled={!!problem} busy={busy === 'add'} onClick={async () => {
              if (await run('add', () => api.post('/v1/network/ipcache/remote', remoteBody(draft)), `Identity ${draft.identity} saved`)) setDraft(null);
            }}>Save</Button><Button onClick={() => setDraft(null)}>Cancel</Button></div>
          </>
        ) : null}
      </Sheet>
    </>
  );
}

function TypedRemove({ id, disabled, title, notify, onDone }: { id: string; disabled: boolean; title?: string; notify: Notify; onDone: () => void }) {
  const { busy, run } = useAct(notify);
  const [ask, setAsk] = useState(false);
  return (
    <>
      <Button size="sm" variant="danger" disabled={disabled} title={title ?? (disabled ? 'Enter the identity number first' : undefined)} onClick={() => setAsk(true)}>Remove identity</Button>
      <TypedConfirm open={ask} title="Remove a remote identity" expect={id} verb="Remove" busy={busy === 'rm'} onClose={() => setAsk(false)} onConfirm={async () => {
        if (await run('rm', () => api.del<{ deleted?: unknown }>(`/v1/network/ipcache/remote/${encodeURIComponent(id)}`), `Identity ${id} removed`)) { setAsk(false); onDone(); }
      }}>
        <p>Remove the remote CIDRs of identity <b className="fx-mono">{id}</b> from this node's IP cache? Policies that select it stop matching them.</p>
      </TypedConfirm>
    </>
  );
}

export function RefreshDns({ notify }: { notify: Notify }) {
  const role = useGate();
  const { busy, run } = useAct(notify);
  const [result, setResult] = useState('');
  return (
    <Card title="DNS-based policies">
      <p className="fx-muted" style={{ marginTop: 0 }}>{REFRESH_DNS_NOTE}</p>
      <Button size="sm" disabled={!canChange(role)} title={denied(role)} busy={busy === 'dns'} onClick={() => void run('dns', async () => setResult(refreshedWord(await api.post('/v1/network/refresh-dns'))))}><RefreshCw size={14} /> Refresh DNS names</Button>
      {result ? <p role="status">{result}</p> : null}
    </Card>
  );
}

/** `GET /v1/egress/nftables`: the rule snippet that sends a user-mode guest's outbound traffic to the egress proxy. Text, read only. */
export function NftablesCard({ notify }: { notify: Notify }) {
  const p = usePoll(() => api.get<string>('/v1/egress/nftables', { text: true }), 600000);
  const text = p.data ?? '';
  return (
    <Card title="Outbound redirect rules (nftables)" action={text ? <Button size="sm" variant="ghost" onClick={() => void navigator.clipboard.writeText(text).then(() => notify('Rules copied'), () => notify('Copy blocked by the browser', 'bad'))}><Copy size={14} /> Copy</Button> : undefined}>
      <p className="fx-muted" style={{ marginTop: 0 }}>For a host that wants outbound web traffic of its guests to pass through the egress proxy. Studio never applies these: add them to the host's firewall yourself.</p>
      {p.error && !p.data ? <p className="fx-error" role="alert">{p.error.message}</p> : !p.data ? <Skeleton h={80} /> : text.trim() ? <pre className="fx-code" aria-label="nftables snippet">{text}</pre> : <EmptyState title="Nothing to show" body="The daemon returned no rules." />}
    </Card>
  );
}
