// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Network, Observe and Capture: what the guests' traffic is doing right now (flows, roll-up history, the datapath's own view) and
// bounded packet capture. A capture holds packet bytes, so starting and stopping one are admin actions behind a typed confirmation.
import { useState } from 'react';
import { Camera, Square } from 'lucide-react';
import { Button, Card, EmptyState, Field, KV, Pill, Skeleton, Stat, api, usePoll, type Vm } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { useAct } from '../lib/act';
import { GenericTable, flatten } from '../lib/generic';
import { fmtBytes } from '../lib/hostHw';
import {
  NO_CAPTURE, NO_FILTER, PROTOS, VERDICTS, captureBody, captureProblem, filterProblem, filterWord, flowBytes, flowsOf, flowsQuery, fmtUs, hubbleVerdictTone, leftWord, sessionsOf,
  topPeers, verdictTone, windowTotals, windowsOf, type CaptureDraft, type FlowFilter, type FlowView, type HubbleFlow, type HistoryWindow, type CaptureSession,
} from '../lib/netobs';
import { canChange, denied, useGate } from '../lib/gate';
import { RoleNote, TypedConfirm } from './hw';

const OFF = 'Network observability is off on this host (netobs.enabled = false or FLUXVM_NETOBS=0 in the daemon config). Turn it on and restart the daemon to see flows here.';

function Off() {
  return <EmptyState title="Observability is off" body={OFF} art="network" />;
}

const useVms = () => usePoll(async () => (await api.get<{ items: Vm[] }>('/v1/vms')).items ?? [], 20000);

// ---- Observe ----------------------------------------------------------------------------------------------------------------------

export function FlowTable({ flows, names }: { flows: FlowView[]; names: Record<string, string> }) {
  if (flows.length === 0) return <EmptyState title="No flows match" body="Nothing the guests did matches this filter in the retained window. Closed flows are left out unless you include them." art="network" />;
  return (
    <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>Last seen</th><th>Machine</th><th>Flow</th><th>Verdict</th><th>Application</th><th>Traffic</th></tr></thead><tbody>
      {flows.map((f) => (
        <tr key={f.id}>
          <td className="fx-muted">{fmtUs(f.last_seen_us)}</td>
          <td className="vm-name">{names[f.vm_id] ?? f.vm_id.slice(0, 8)}</td>
          <td className="fx-mono">{f.client.ip}:{f.client.port} {f.direction === 'outbound' ? '→' : '←'} {f.server.ip}:{f.server.port}/{f.proto}</td>
          <td><Pill tone={verdictTone(f.verdict)}>{f.verdict}</Pill>{f.drop_reason ? <span className="fx-muted"> {f.drop_reason}</span> : null}</td>
          <td className="fx-muted">{f.sni ?? f.app ?? '—'}</td>
          <td className="fx-mono fx-muted">{fmtBytes(flowBytes(f))}</td>
        </tr>
      ))}
    </tbody></table></div>
  );
}

function FlowsCard() {
  const vms = useVms();
  const [f, setF] = useState<FlowFilter>(NO_FILTER);
  const problem = filterProblem(f);
  const qs = flowsQuery(f);
  const flows = usePoll(async () => (problem ? null : flowsOf(await api.get<unknown>(`/v1/netobs/flows?${qs}`))), 5000, [qs, problem]);
  const names = Object.fromEntries((vms.data ?? []).map((v) => [v.id, v.name]));
  const set = <K extends keyof FlowFilter>(k: K, v: FlowFilter[K]) => setF((x) => ({ ...x, [k]: v }));
  const r = flows.data;
  return (
    <Card title="Live flows">
      <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', marginBottom: 8 }}>
        <select className="fx-input" aria-label="Machine" value={f.vm} onChange={(e) => set('vm', e.target.value)} style={{ maxWidth: 200 }}><option value="">All machines</option>{(vms.data ?? []).map((v) => <option key={v.id} value={v.id}>{v.name}</option>)}</select>
        <select className="fx-input" aria-label="Protocol" value={f.proto} onChange={(e) => set('proto', e.target.value)} style={{ maxWidth: 120 }}><option value="">Any protocol</option>{PROTOS.map((p) => <option key={p}>{p}</option>)}</select>
        <select className="fx-input" aria-label="Verdict" value={f.verdict} onChange={(e) => set('verdict', e.target.value)} style={{ maxWidth: 130 }}><option value="">Any verdict</option>{VERDICTS.map((p) => <option key={p}>{p}</option>)}</select>
        <input className="fx-input" aria-label="Port" placeholder="Port" inputMode="numeric" value={f.port} onChange={(e) => set('port', e.target.value)} style={{ maxWidth: 90 }} />
        <input className="fx-input" aria-label="Host address" placeholder="Host IP" value={f.host} onChange={(e) => set('host', e.target.value)} style={{ maxWidth: 160 }} />
        <input className="fx-input" aria-label="Row limit" placeholder="Rows" inputMode="numeric" value={f.limit} onChange={(e) => set('limit', e.target.value)} style={{ maxWidth: 80 }} />
        <label className="fx-check" style={{ margin: 0 }}><input type="checkbox" checked={f.closed} onChange={(e) => set('closed', e.target.checked)} /> Include closed</label>
      </div>
      {problem ? <p className="fx-error" role="alert">{problem}</p> : null}
      {flows.error && !r ? <p className="fx-error" role="alert">Could not read flows: {flows.error.message}</p> : !r && !problem ? <Skeleton h={140} /> : r && !r.enabled ? <Off /> : r ? <FlowTable flows={r.items} names={names} /> : null}
    </Card>
  );
}

export function HistoryView({ windows }: { windows: HistoryWindow[] }) {
  const last = windows.slice(-12);
  const peers = topPeers(windows);
  if (windows.length === 0) return <EmptyState title="No history yet" body="The observer keeps roll-up windows of 30 seconds for up to an hour; none has closed yet." art="chart" />;
  return (
    <>
      <div className="fx-table-wrap"><table className="fx-table"><caption className="fx-muted" style={{ textAlign: 'left' }}>The last {last.length} of {windows.length} windows</caption><thead><tr><th>From</th><th>Flows</th><th>Peers</th><th>Bytes</th><th>Drops</th></tr></thead><tbody>
        {[...last].reverse().map((w) => { const t = windowTotals(w); return <tr key={w.start_us}><td className="fx-muted">{fmtUs(w.start_us)}</td><td>{t.flows.toLocaleString()}</td><td>{t.peers}</td><td className="fx-mono">{fmtBytes(t.bytes)}</td><td>{t.drops ? <Pill tone="bad">{t.drops}</Pill> : <span className="fx-muted">0</span>}</td></tr>; })}
      </tbody></table></div>
      <h3>Heaviest peers</h3>
      <GenericTable rows={peers.map((p) => ({ peer: p.peer, port: p.port, proto: p.proto, flows: p.flows, bytes: fmtBytes(p.bytes), drops: p.drops }))} empty="" />
    </>
  );
}

function HistoryCard() {
  const p = usePoll(async () => windowsOf(await api.get<unknown>('/v1/netobs/history')), 15000);
  return (
    <Card title="Roll-up history">
      {p.error && !p.data ? <p className="fx-error" role="alert">Could not read history: {p.error.message}</p> : !p.data ? <Skeleton h={120} /> : !p.data.enabled ? <Off /> : <HistoryView windows={p.data.windows} />}
    </Card>
  );
}

function HubbleCard() {
  const [verdict, setVerdict] = useState('all');
  const p = usePoll(async () => (await api.get<{ items?: HubbleFlow[] }>(`/v1/network/hubble/flows?limit=100&verdict=${verdict}`)).items ?? [], 8000, [verdict]);
  const rows = p.data ?? [];
  return (
    <Card title="Datapath flows (Hubble view)" action={<select className="fx-input" aria-label="Verdict" value={verdict} onChange={(e) => setVerdict(e.target.value)}>{['all', 'forwarded', 'dropped', 'audit'].map((v) => <option key={v}>{v}</option>)}</select>}>
      <p className="fx-muted" style={{ marginTop: 0 }}>What the dataplane itself forwarded or dropped, in the same words <code className="fx-mono">hubble observe</code> uses.</p>
      {p.error && !p.data ? <p className="fx-error" role="alert">{p.error.message}</p> : !p.data ? <Skeleton h={120} /> : rows.length === 0 ? <EmptyState title="No datapath flows" body="The dataplane has not seen traffic yet, or this host does not run the packet-flow datapath." art="network" /> : (
        <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>Time</th><th>From</th><th>To</th><th>Verdict</th><th>Summary</th></tr></thead><tbody>
          {rows.slice(0, 100).map((f, i) => <tr key={i}><td className="fx-muted">{f.time ? new Date(f.time).toLocaleTimeString() : '—'}</td><td className="fx-mono">{f.ip?.source ?? '—'}</td><td className="fx-mono">{f.ip?.destination ?? '—'}{f.l4?.destination_port ? `:${f.l4.destination_port}` : ''}</td><td><Pill tone={hubbleVerdictTone(f.verdict)}>{f.verdict ?? '—'}</Pill></td><td className="fx-muted">{f.drop_reason_desc ?? f.summary ?? ''}</td></tr>)}
        </tbody></table></div>
      )}
    </Card>
  );
}

function ObserveCard() {
  const p = usePoll(() => api.get<unknown>('/v1/network/observe'), 10000);
  const rows = flatten(p.data);
  return (
    <Card title="Datapath summary">
      {p.error && !p.data ? <p className="fx-muted">{p.error.message}</p> : !p.data ? <Skeleton h={80} /> : rows.length ? <KV rows={rows} /> : <p className="fx-muted">The datapath reports nothing to observe.</p>}
    </Card>
  );
}

export function ObserveTab() {
  const sum = usePoll(() => api.get<{ enabled?: boolean; flows_active?: number; counters?: Record<string, number> }>('/v1/netobs/summary').catch(() => null), 8000);
  const s = sum.data;
  return (
    <>
      {s ? <div className="fx-grid cols-4" style={{ marginBottom: 16 }}>
        <Stat label="Active flows" value={s.flows_active ?? 0} tone="info" />
        {Object.entries(s.counters ?? {}).slice(0, 3).map(([k, v]) => <Stat key={k} label={k.replace(/_/g, ' ')} value={typeof v === 'number' ? v.toLocaleString() : String(v)} />)}
      </div> : null}
      <FlowsCard />
      <div className="fx-section"><HistoryCard /></div>
      <div className="fx-grid cols-2 fx-section"><HubbleCard /><ObserveCard /></div>
    </>
  );
}

// ---- Capture ----------------------------------------------------------------------------------------------------------------------

export function SessionTable({ sessions, names, allowed, busy, onStop }: { sessions: CaptureSession[]; names: Record<string, string>; allowed: boolean; busy: string; onStop: (s: CaptureSession) => void }) {
  if (sessions.length === 0) return <EmptyState title="No capture running" body="Start one for a single machine, with a host, port or protocol filter. It stops by itself when its time is up." art="network" />;
  return (
    <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>Machine</th><th>Filter</th><th>State</th><th>Captured</th><th /></tr></thead><tbody>
      {sessions.map((s) => (
        <tr key={s.vm}>
          <td className="vm-name">{names[s.vm] ?? s.vm.slice(0, 8)}</td>
          <td className="fx-mono">{filterWord(s.filter)}</td>
          <td><Pill tone={s.active ? 'ok' : 'idle'}>{s.active ? leftWord(s.expires_us) : 'finished'}</Pill></td>
          <td className="fx-muted">{s.packets.toLocaleString()} packets · {fmtBytes(s.bytes)}{s.overwritten ? ` · ${s.overwritten.toLocaleString()} overwritten` : ''}</td>
          <td><span className="fx-row-actions"><Button size="sm" variant="ghost" disabled={!allowed} title={denied(allowed ? 'admin' : 'read-only')} busy={busy === s.vm} onClick={() => onStop(s)}><Square size={14} /> Stop</Button></span></td>
        </tr>
      ))}
    </tbody></table></div>
  );
}

export function CaptureTab({ notify }: { notify: Notify }) {
  const role = useGate();
  const allowed = canChange(role);
  const vms = useVms();
  const p = usePoll(async () => sessionsOf(await api.get<unknown>('/v1/netobs/capture')), 4000);
  const { busy, run } = useAct(notify);
  const [draft, setDraft] = useState<CaptureDraft | null>(null);
  const [stop, setStop] = useState<CaptureSession | null>(null);
  const names = Object.fromEntries((vms.data ?? []).map((v) => [v.id, v.name]));
  const problem = draft ? captureProblem(draft) : '';
  const set = <K extends keyof CaptureDraft>(k: K, v: string) => setDraft((d) => (d ? { ...d, [k]: v } : d));
  return (
    <>
      <Card title="Packet capture" action={<Button size="sm" disabled={!allowed || p.data?.enabled === false} title={denied(role)} onClick={() => setDraft(NO_CAPTURE)}><Camera size={14} /> Start capture</Button>}>
        <RoleNote allowed={allowed} />
        <p className="fx-muted" style={{ marginTop: 0 }}>A capture keeps packet bytes in the daemon's memory, bounded in time, packets and size. Download the result with <code className="fx-mono">fluxctl netobs capture download --vm NAME -O file.pcap</code>; Studio does not save raw packets through the browser.</p>
        {p.error && !p.data ? <p className="fx-error" role="alert">Could not read capture sessions: {p.error.message}</p> : !p.data ? <Skeleton h={100} /> : !p.data.enabled ? <Off /> : <SessionTable sessions={p.data.sessions} names={names} allowed={allowed} busy={busy} onStop={setStop} />}
      </Card>
      <TypedConfirm open={!!draft} title="Start a packet capture" expect={draft ? (names[draft.vm] ?? '') : ''} verb="Start capture" danger={false} busy={busy === 'start'} onClose={() => setDraft(null)} onConfirm={async () => {
        if (draft && (await run('start', () => api.post('/v1/netobs/capture', captureBody(draft)), 'Capture started', p.refresh))) setDraft(null);
      }}>
        {draft ? (
          <>
            <Field label="Machine">{(id) => <select id={id} className="fx-input" value={draft.vm} onChange={(e) => set('vm', e.target.value)}><option value="">Choose a machine</option>{(vms.data ?? []).map((v) => <option key={v.id} value={v.id}>{v.name}</option>)}</select>}</Field>
            <Field label="Host address" hint="Only packets to or from this address.">{(id) => <input id={id} className="fx-input" value={draft.host} onChange={(e) => set('host', e.target.value)} placeholder="10.0.2.15" />}</Field>
            <Field label="Port">{(id) => <input id={id} className="fx-input" inputMode="numeric" value={draft.port} onChange={(e) => set('port', e.target.value)} placeholder="443" />}</Field>
            <Field label="Protocol">{(id) => <select id={id} className="fx-input" value={draft.proto} onChange={(e) => set('proto', e.target.value)}><option value="">Any</option>{PROTOS.map((x) => <option key={x}>{x}</option>)}</select>}</Field>
            <Field label="Lifetime (seconds)" hint="The daemon caps it.">{(id) => <input id={id} className="fx-input" inputMode="numeric" value={draft.ttl} onChange={(e) => set('ttl', e.target.value)} />}</Field>
            {problem && draft.vm ? <p className="fx-error" role="alert">{problem}</p> : null}
            <p className="fx-muted">The capture holds the payload of what it matches, which can include secrets. Only start one you need.</p>
          </>
        ) : null}
      </TypedConfirm>
      <TypedConfirm open={!!stop} title="Stop and discard the capture" expect={stop ? (names[stop.vm] ?? stop.vm) : ''} verb="Stop and discard" busy={busy === stop?.vm} onClose={() => setStop(null)} onConfirm={async () => {
        if (stop && (await run(stop.vm, () => api.del(`/v1/netobs/capture?vm=${encodeURIComponent(stop.vm)}`), 'Capture stopped', p.refresh))) setStop(null);
      }}>
        <p>Stop the capture of <b>{stop ? (names[stop.vm] ?? stop.vm) : ''}</b>? What it captured ({stop ? `${stop.packets.toLocaleString()} packets` : ''}) is discarded.</p>
      </TypedConfirm>
    </>
  );
}
