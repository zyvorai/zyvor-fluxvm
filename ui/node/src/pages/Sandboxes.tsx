// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useEffect, useState } from 'react';
import { Plus, Trash2 } from 'lucide-react';
import { Button, Card, EmptyState, Field, Hero, Pill, Segmented, Sheet, Skeleton, Stat, Tabs, api, left, navigate, statusTone, useRoute, usePoll, type Vm } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { type ExecResult, execFailure, execTone, fmtUnix } from '../lib/exec';
import { rowsOf } from '../lib/generic';
import { changeWords } from '../lib/agentSession';
import { errText, WriteButton } from './agentUi';
import { sandboxNameProblem, ttlProblem } from '../lib/sandboxForm';
import { Confirm, ReadOnlyNote, useMay } from './agentUi';
import { GrantsPanel } from './AgentAccess';
import { BaselineCard, ChangesetSheet, DryRunCard, RuntimeTab, RuntimesCard, SandboxFiles, WarmCard } from './SandboxTools';

interface Density { active_sandboxes?: number; paused_sandboxes?: number; warm_slots_ready?: number; warm_slots_configured?: number; host_pressure_level?: string | null }
type Profile = 'tiny' | 'small' | 'standard';

export function SandboxesPage({ notify }: { notify: Notify }) {
  const list = usePoll(async () => (await api.get<{ items: Vm[] }>('/v1/sandboxes')).items ?? [], 4000);
  const dens = usePoll(() => api.get<Density>('/v1/sandboxes/density').catch(() => null), 8000);
  const [create, setCreate] = useState(false);
  const [name, setName] = useState('');
  const [template, setTemplate] = useState('');
  const [profile, setProfile] = useState<Profile>('small');
  const [ttl, setTtl] = useState('3600');
  const [busy, setBusy] = useState('');
  const [del, setDel] = useState<Vm | null>(null);
  const { may, why } = useMay();
  const templates = usePoll(async () => (await api.get<{ items: { name: string }[] }>('/v1/templates').catch(() => ({ items: [] }))).items, 60000);
  const rows = list.data ?? [];
  const d = dens.data;
  const formProblem = sandboxNameProblem(name) || ttlProblem(ttl);
  const make = async () => {
    if (formProblem) return;
    setBusy('create');
    try {
      const vm = await api.post<Vm>('/v1/sandboxes', { ...(name.trim() ? { name: name.trim() } : {}), ...(template ? { template } : {}), profile, ...(Number(ttl) > 0 ? { ttl_seconds: Number(ttl) } : {}) });
      notify('Sandbox created');
      setCreate(false);
      await list.refresh();
      if (vm?.id) navigate(`/sandboxes/${vm.id}`);
    } catch (e) {
      notify(errText(e), 'bad');
    } finally {
      setBusy('');
    }
  };
  const remove = async (v: Vm) => {
    setBusy(v.id);
    try {
      await api.del(`/v1/vms/${v.id}`);
      notify(`${v.name} deleted`);
      setDel(null);
      await list.refresh();
    } catch (e) {
      notify(errText(e), 'bad');
    } finally {
      setBusy('');
    }
  };
  return (
    <>
      <Hero eyebrow="Agent sandboxes" title="Disposable machines," accent="ready in a blink." lede="Short-lived, isolated machines for agents and experiments, with a warm pool so they start instantly.">
        <Button variant="primary" size="lg" disabled={!may} title={why} onClick={() => setCreate(true)}><Plus size={18} />New sandbox</Button>
      </Hero>
      <ReadOnlyNote />
      <div className="fx-grid cols-4">
        {dens.loading && !d ? [0, 1, 2, 3].map((i) => <Skeleton key={i} h={104} />) : (
          <>
            <Stat label="Active" value={d?.active_sandboxes ?? rows.filter((r) => r.status === 'running').length} tone="ok" />
            <Stat label="Paused" value={d?.paused_sandboxes ?? 0} tone="warn" />
            <Stat label="Warm and ready" value={d?.warm_slots_ready ?? 0} tone="info" hint={d?.warm_slots_configured != null ? `of ${d.warm_slots_configured} configured` : undefined} />
            <Stat label="Host memory pressure" value={d?.host_pressure_level ?? 'normal'} tone={d?.host_pressure_level === 'critical' ? 'bad' : d?.host_pressure_level === 'warn' ? 'warn' : 'idle'} />
          </>
        )}
      </div>
      <div className="fx-section">
        <Card>
          {list.loading && !rows.length ? <Skeleton h={140} /> : rows.length === 0 ? <EmptyState title="No sandboxes" body="Create one to run untrusted code or let an agent loose, then throw it away." action={<Button variant="primary" disabled={!may} title={why} onClick={() => setCreate(true)}>Create a sandbox</Button>} /> : (
            <div className="fx-table-wrap">
              <table className="fx-table">
                <thead><tr><th>Name</th><th>State</th><th>Backend</th><th>Expires</th><th /></tr></thead>
                <tbody>
                  {rows.map((v) => (
                    <tr key={v.id}>
                      <td><a className="vm-name" href={`#/sandboxes/${v.id}`}>{v.name}</a></td>
                      <td><Pill tone={statusTone(v.status)}>{v.status}</Pill></td>
                      <td className="fx-muted">{v.backend}</td>
                      <td className="fx-muted">{left((v as unknown as { expires_at?: string }).expires_at)}</td>
                      <td><span className="fx-row-actions"><Button size="sm" variant="ghost" busy={busy === v.id} aria-label={`Delete ${v.name}`} disabled={!may} title={why} onClick={() => setDel(v)}><Trash2 size={14} /></Button></span></td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </Card>
      </div>
      <div className="fx-section">
        <div className="fx-grid cols-2">
          <WarmCard ready={d?.warm_slots_ready} configured={d?.warm_slots_configured} notify={notify} onDone={() => void dens.refresh()} />
          <RuntimesCard />
        </div>
      </div>
      <Confirm open={!!del} title="Delete this sandbox?" body={<>The sandbox <b>{del?.name}</b> and everything in it are removed. Changesets and grants go with it. This cannot be undone.</>} expect={del?.name} action="Delete sandbox" busy={busy === del?.id} onConfirm={() => del && void remove(del)} onClose={() => setDel(null)} />
      <Sheet open={create} title="New sandbox" onClose={() => setCreate(false)}>
        <Field label="Name" hint="Optional; a name is generated otherwise.">{(i) => <input id={i} className="fx-input" autoFocus value={name} onChange={(e) => setName(e.target.value)} />}</Field>
        <Field label="Template">{(i) => (
          <select id={i} className="fx-input" value={template} onChange={(e) => setTemplate(e.target.value)}>
            <option value="">Default</option>
            {(templates.data ?? []).map((t) => <option key={t.name} value={t.name}>{t.name}</option>)}
          </select>
        )}</Field>
        <Field label="Size">{() => <Segmented label="Size" value={profile} onChange={setProfile} options={[{ value: 'tiny', label: 'Tiny · 1 / 512 MiB' }, { value: 'small', label: 'Small · 1 / 1 GiB' }, { value: 'standard', label: 'Standard · 2 / 2 GiB' }]} />}</Field>
        <Field label="Time to live (seconds)" hint="It is deleted automatically afterwards. 0 keeps it.">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={ttl} onChange={(e) => setTtl(e.target.value)} />}</Field>
        {formProblem ? <p className="fx-error" role="alert">{formProblem}</p> : null}
        <Button variant="primary" busy={busy === 'create'} disabled={!!formProblem} onClick={make}>Create sandbox</Button>
      </Sheet>
    </>
  );
}

/* ---------------------------------------------------------------- detail */
type STab = 'run' | 'changes' | 'files' | 'grants' | 'runtime' | 'logs';
const STABS: STab[] = ['run', 'changes', 'files', 'grants', 'runtime', 'logs'];
export function SandboxDetail({ id, notify }: { id: string; notify: Notify }) {
  const want = useRoute().query.get('tab') as STab | null;
  const [tab, setTab] = useState<STab>(want && STABS.includes(want) ? want : 'run');
  const vm = usePoll(async () => (await api.get<{ items: Vm[] }>('/v1/sandboxes')).items.find((v) => v.id === id) ?? null, 4000, [id]);
  const v = vm.data;
  if (vm.loading && !v) return <Skeleton h={160} />;
  if (!v) return <><a className="fx-back" href="#/sandboxes">‹ Agent sandboxes</a><Card><p className="fx-muted">This sandbox no longer exists.</p></Card></>;
  return (
    <>
      <a className="fx-back" href="#/sandboxes">‹ Agent sandboxes</a>
      <div className="fx-detail-head"><h1>{v.name} <Pill tone={statusTone(v.status)}>{v.status}</Pill></h1></div>
      <Tabs value={tab} onChange={setTab} tabs={[{ value: 'run', label: 'Run' }, { value: 'changes', label: 'Changes' }, { value: 'files', label: 'Files' }, { value: 'grants', label: 'Access grants' }, { value: 'runtime', label: 'Runtime' }, { value: 'logs', label: 'Logs' }]} />
      {tab === 'run' && <RunTab id={id} notify={notify} />}
      {tab === 'changes' && <ChangesTab id={id} notify={notify} />}
      {tab === 'files' && <SandboxFiles id={id} notify={notify} />}
      {tab === 'grants' && <GrantsTab id={id} notify={notify} />}
      {tab === 'runtime' && <RuntimeTab id={id} />}
      {tab === 'logs' && <SandboxLogs id={id} />}
    </>
  );
}

function RunTab({ id, notify }: { id: string; notify: Notify }) {
  const [cmd, setCmd] = useState('ls -la');
  const [res, setRes] = useState<ExecResult | null>(null);
  const [err, setErr] = useState('');
  const [busy, setBusy] = useState(false);
  const run = async () => {
    setBusy(true);
    setErr('');
    setRes(null);
    try {
      const r = await api.post<ExecResult>(`/v1/sandboxes/${id}/process`, { command: cmd, timeout_seconds: 30 });
      const bad = execFailure(r);
      bad ? setErr(bad) : setRes(r);
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="fx-grid">
    <Card title="Run in the sandbox">
      <Field label="Command">{(i) => <input id={i} className="fx-input fx-mono" value={cmd} onChange={(e) => setCmd(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && !busy && run()} />}</Field>
      <WriteButton variant="primary" busy={busy} disabled={!cmd.trim()} onClick={run}>Run</WriteButton>
      {err ? <div className="fx-error" role="alert" style={{ marginTop: 12 }}>{err}</div> : null}
      {res ? <div style={{ marginTop: 16 }}><Pill tone={execTone(res)}>exit {res.exit_code ?? '?'}</Pill>{res.stdout ? <pre className="fx-code" style={{ marginTop: 10 }}>{res.stdout}</pre> : null}{res.stderr ? <pre className="fx-code fx-code-err" style={{ marginTop: 10 }}>{res.stderr}</pre> : null}</div> : null}
    </Card>
    <DryRunCard id={id} notify={notify} />
    </div>
  );
}

interface Changeset { id: string; state: string; command?: string; created_at?: number; changes?: { added?: unknown[]; modified?: unknown[]; deleted?: unknown[] }; error?: string | null }
const csTone = (s: string): 'ok' | 'warn' | 'bad' | 'info' | 'idle' => (s === 'applied' ? 'ok' : s === 'approved' ? 'info' : s === 'pending' ? 'warn' : s === 'failed' ? 'bad' : 'idle');

function ChangesTab({ id, notify }: { id: string; notify: Notify }) {
  const sets = usePoll(async () => (await api.get<{ items: Changeset[] }>(`/v1/sandboxes/${id}/changesets`).catch(() => ({ items: [] }))).items, 4000, [id]);
  const [cmd, setCmd] = useState('');
  const [busy, setBusy] = useState('');
  const [detail, setDetail] = useState<string | null>(null);
  const [applying, setApplying] = useState<Changeset | null>(null);
  const { may, why } = useMay();
  const act = async (key: string, fn: () => Promise<unknown>, ok: string) => {
    setBusy(key);
    try {
      await fn();
      notify(ok);
      await sets.refresh();
      return true;
    } catch (e) {
      notify(errText(e), 'bad');
      return false;
    } finally {
      setBusy('');
    }
  };
  const n = (a?: unknown[]) => a?.length ?? 0;
  return (
    <div className="fx-grid">
      <ReadOnlyNote />
      <Card title="Try a change safely">
        <p className="fx-muted">Runs the command on a copy and records what it would change. Nothing touches the sandbox until you apply it.</p>
        <Field label="Command">{(i) => <input id={i} className="fx-input fx-mono" value={cmd} disabled={!may} title={why} onChange={(e) => setCmd(e.target.value)} placeholder="npm install" />}</Field>
        <Button variant="primary" busy={busy === 'spec'} disabled={!may || !cmd.trim()} title={why} onClick={() => act('spec', () => api.post(`/v1/sandboxes/${id}/speculate`, { command: cmd.trim() }), 'Changeset recorded')}>Speculate</Button>
      </Card>
      <Card title="Changesets">
        {(sets.data ?? []).length === 0 ? <p className="fx-muted">No changesets yet.</p> : (
          <div className="fx-table-wrap"><table className="fx-table">
            <thead><tr><th>Command</th><th>State</th><th>Changes</th><th>Created</th><th /></tr></thead>
            <tbody>{(sets.data ?? []).map((c) => (
              <tr key={c.id}>
                <td className="fx-mono">{c.command}</td>
                <td><Pill tone={csTone(c.state)}>{c.state}</Pill></td>
                <td className="fx-muted">{changeWords({ added: c.changes?.added as string[], modified: c.changes?.modified as string[], deleted: c.changes?.deleted as string[] }) || `+${n(c.changes?.added)} ~${n(c.changes?.modified)} −${n(c.changes?.deleted)}`}</td>
                <td className="fx-muted">{fmtUnix(c.created_at)}</td>
                <td><span className="fx-row-actions">
                  <Button size="sm" onClick={() => setDetail(c.id)}>Details</Button>
                  {c.state === 'pending' ? <><Button size="sm" variant="primary" busy={busy === c.id + 'a'} disabled={!may} title={why} onClick={() => act(c.id + 'a', () => api.post(`/v1/sandboxes/${id}/changesets/${c.id}/approve`), 'Approved')}>Approve</Button><Button size="sm" busy={busy === c.id + 'r'} disabled={!may} title={why} onClick={() => act(c.id + 'r', () => api.post(`/v1/sandboxes/${id}/changesets/${c.id}/reject`), 'Rejected')}>Reject</Button></> : null}
                  {c.state === 'approved' ? <Button size="sm" variant="primary" disabled={!may} title={why} onClick={() => setApplying(c)}>Apply</Button> : null}
                </span></td>
              </tr>))}</tbody></table></div>
        )}
      </Card>
      <BaselineCard id={id} notify={notify} />
      <ChangesetSheet sandbox={id} cs={detail} onClose={() => setDetail(null)} />
      <Confirm open={!!applying} title="Apply this changeset?" body={<>Writes the changes of <code className="fx-mono">{applying?.command}</code> into the sandbox for real. Open the Details first to see which files and which side effects are involved.</>} action="Apply" danger={false} busy={!!applying && busy === applying.id + 'p'} onConfirm={async () => { if (applying && (await act(applying.id + 'p', () => api.post(`/v1/sandboxes/${id}/changesets/${applying.id}/apply`), 'Applied'))) setApplying(null); }} onClose={() => setApplying(null)} />
    </div>
  );
}

function GrantsTab({ id, notify }: { id: string; notify: Notify }) {
  return (
    <GrantsPanel
      what="sandbox"
      scope={id}
      notify={notify}
      load={async () => (await api.get<{ grants: Record<string, unknown>[] }>(`/v1/sandboxes/${id}/grants`)).grants as never}
      create={(b) => api.post(`/v1/sandboxes/${id}/grants`, { secret_ref: b.secret_ref, ...(b.value ? { value: b.value } : {}), hosts: b.hosts, ttl_seconds: b.ttl_seconds, ...(b.methods ? { methods: b.methods } : {}), ...(b.paths ? { paths: b.paths } : {}) })}
      revoke={(g) => api.del(`/v1/sandboxes/${id}/grants/${g}`)}
      revokeAll={() => api.del(`/v1/sandboxes/${id}/grants`)}
    />
  );
}

function SandboxLogs({ id }: { id: string }) {
  const logs = usePoll(() => api.get<{ log?: string }>(`/v1/sandboxes/${id}/logs?lines=300`).catch((e: Error) => ({ log: `Could not read logs: ${e.message}` })), 3000, [id]);
  return <Card title="Logs"><pre className="fx-code" style={{ minHeight: 260 }}>{logs.data?.log || 'No output yet.'}</pre></Card>;
}

export { rowsOf };
