// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Machine drawer, "Power and lifecycle": hibernate, freeze, kill, start from a checkpoint, fork, rename and labels, save as template.
import { useState } from 'react';
import { GitFork, Moon, Skull, Snowflake } from 'lucide-react';
import { Button, Card, Field, Hint, KV, Pill, ago, api, usePoll, type Vm } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { rowsOf } from '../lib/generic';
import { type ForkDraft, type ForkPlanLike, type VmOpLike, OP_LABEL, forkBody, forkPlanText, forkProblem, labelLines, nameProblem, opActive, opTone, parseLabels, patchBody, powerOptions, startFromSnapshotBody, templateBody, templateNameProblem } from '../lib/machineTools';
import { type Snap, isAuto, kindLabel } from '../lib/checkpoints';
import { AdminButton, Confirm, ErrLine, RoleNote, TypedConfirm, useTool } from './ToolKit';

export interface ToolProps { vm: Vm; notify: Notify; admin: boolean | null; refresh: () => unknown }

/** Snapshot, restore and backup operations, running or finished, polled while one is running. */
export function OperationsList({ id, title = 'Operations' }: { id: string; title?: string }) {
  const ops = usePoll(async () => rowsOf(await api.get<unknown>(`/v1/vms/${id}/operations`), 'items') as unknown as VmOpLike[], 4000, [id]);
  const list = (ops.data ?? []).slice().sort((a, b) => b.started_at.localeCompare(a.started_at)).slice(0, 8);
  return (
    <Card title={title} action={opActive(list) ? <Pill tone="info">running</Pill> : undefined}>
      {ops.loading && !ops.data ? <p className="fx-muted">Loading…</p> : ops.error && !ops.data ? <p className="fx-error" role="alert">{ops.error.message}</p> : list.length === 0 ? (
        <p className="fx-muted">Nothing has run since the daemon started. Checkpoints, restores and starts from a checkpoint appear here, with how they ended; the daemon keeps the newest 500.</p>
      ) : (
        <ul className="fx-feed">
          {list.map((o) => (
            <li key={o.id}><Pill tone={opTone(o.state)}>{o.state}</Pill><b>{OP_LABEL[o.op] ?? o.op}</b><span className="fx-mono fx-muted">{o.tag}</span><time>{ago(o.started_at)}</time>{o.error ? <span className="fx-error">{o.error}</span> : null}</li>
          ))}
        </ul>
      )}
    </Card>
  );
}

function PowerCard({ vm, notify, admin, refresh }: ToolProps) {
  const t = useTool(notify);
  const hibernated = !!(vm as Vm & { hibernation?: unknown }).hibernation;
  const o = powerOptions({ status: vm.status, backend: vm.backend, hibernated });
  const frozen = usePoll(async () => (vm.backend === 'qemu' && (vm.status === 'running' || vm.status === 'paused') ? (await api.get<{ frozen: boolean }>(`/v1/vms/${vm.id}/frozen`).catch(() => null))?.frozen ?? null : null), 6000, [vm.id, vm.status]);
  const [ask, setAsk] = useState<'hibernate' | 'discard' | 'kill' | null>(null);
  const done = async () => { setAsk(null); await Promise.all([refresh(), frozen.refresh()]); };
  return (
    <Card title="Power">
      <KV rows={[['State', <Pill tone={vm.status === 'running' ? 'ok' : vm.status === 'failed' ? 'bad' : 'idle'}>{hibernated ? 'hibernated' : vm.status}</Pill>], ['CPU freeze', frozen.data == null ? <span className="fx-muted">{vm.backend === 'qemu' ? 'unknown' : 'not available for this backend'}</span> : frozen.data ? <Pill tone="warn">frozen</Pill> : 'running normally']]} />
      <div className="fx-actions" style={{ marginTop: 12 }}>
        <AdminButton admin={admin} why={o.hibernate.why} disabled={!o.hibernate.ok} onClick={() => { t.clear(); setAsk('hibernate'); }}><Moon size={14} />Hibernate</AdminButton>
        {frozen.data ? <AdminButton admin={admin} busy={t.busy === 'thaw'} onClick={() => t.run('thaw', () => api.post(`/v1/vms/${vm.id}/thaw`), `${vm.name} thawed`, done)}><Snowflake size={14} />Thaw</AdminButton> : <AdminButton admin={admin} why={o.freeze.why} disabled={!o.freeze.ok || vm.backend !== 'qemu'} busy={t.busy === 'freeze'} onClick={() => t.run('freeze', () => api.post(`/v1/vms/${vm.id}/freeze`), `${vm.name} frozen`, done)}><Snowflake size={14} />Freeze</AdminButton>}
        <AdminButton admin={admin} why={o.discard.why} disabled={!o.discard.ok} onClick={() => { t.clear(); setAsk('discard'); }}>Discard saved state</AdminButton>
        <AdminButton admin={admin} variant="danger" why={o.kill.why} disabled={!o.kill.ok} onClick={() => { t.clear(); setAsk('kill'); }}><Skull size={14} />Kill</AdminButton>
      </div>
      <p className="fx-muted" style={{ marginBottom: 0 }}>
        Hibernate saves memory and devices to disk and stops the machine; Start resumes it where it was. Freeze holds every vCPU without telling the guest <Hint text="Uses the host's cgroup freezer: the guest's clock keeps going, so its time jumps when it is thawed. Pause (in the header) is the gentler choice." label="What does freeze do?" />. Kill ends the process with no shutdown.
      </p>
      <ErrLine text={ask ? '' : t.err} />
      <Confirm open={ask === 'hibernate'} title={`Hibernate ${vm.name}`} verb="Hibernate" busy={t.busy === 'hibernate'} error={t.err} onClose={() => setAsk(null)} onConfirm={() => t.run('hibernate', () => api.post(`/v1/vms/${vm.id}/hibernate`), `${vm.name} hibernated`, done)}>
        <p>Save the memory and device state of <b>{vm.name}</b> to disk and stop it. Connections to it are dropped; Start resumes it.</p>
        <p className="fx-muted">A saved state only loads on the same QEMU device model and a compatible CPU.</p>
      </Confirm>
      <Confirm open={ask === 'discard'} title="Discard saved state" verb="Discard" danger busy={t.busy === 'discard'} error={t.err} onClose={() => setAsk(null)} onConfirm={() => t.run('discard', () => api.del(`/v1/vms/${vm.id}/hibernation`), 'Saved state discarded', done)}>
        <p>Throw away the hibernation state of <b>{vm.name}</b>? The next start boots from disk, and whatever was in memory is lost.</p>
      </Confirm>
      <TypedConfirm open={ask === 'kill'} title={`Kill ${vm.name}`} expected={vm.name} verb="Kill now" busy={t.busy === 'kill'} error={t.err} onClose={() => setAsk(null)} onConfirm={() => t.run('kill', () => api.post(`/v1/vms/${vm.id}/kill`), `${vm.name} killed`, done)}>
        <p>End <b>{vm.name}</b>'s process immediately, with no guest shutdown. Unsaved data in the guest is lost and its disk may need a file-system check.</p>
        <p className="fx-muted">Use Stop in the header for a clean shutdown.</p>
      </TypedConfirm>
    </Card>
  );
}

function StartFromCheckpoint({ vm, notify, admin, refresh }: ToolProps) {
  const t = useTool(notify);
  const snaps = usePoll(async () => rowsOf(await api.get<unknown>(`/v1/vms/${vm.id}/snapshots`), 'items') as unknown as Snap[], 8000, [vm.id]);
  const [tag, setTag] = useState('');
  const list = snaps.data ?? [];
  const stopped = vm.status === 'stopped' || vm.status === 'failed';
  const chosen = tag || list[0]?.tag || '';
  return (
    <Card title="Start from a checkpoint" action={<Hint text="Boots the stopped machine from a saved checkpoint instead of its disk. A checkpoint with memory resumes exactly where it was. It runs in the background: watch it below." label="What is this?" />}>
      {list.length === 0 ? <p className="fx-muted">{snaps.loading ? 'Loading…' : snaps.error ? snaps.error.message : 'No checkpoints yet. Save one on the Snapshots and backups tab.'}</p> : (
        <>
          <Field label="Checkpoint">{(i) => <select id={i} className="fx-input" value={chosen} onChange={(e) => setTag(e.target.value)}>{list.map((s) => <option key={s.tag} value={s.tag}>{s.tag}{kindLabel(s) ? ` (${kindLabel(s)})` : ''}{isAuto(s.tag) ? ' (automatic)' : ''}</option>)}</select>}</Field>
          {!stopped ? <p className="fx-muted">Stop the machine first: this boots it from the checkpoint.</p> : null}
          <AdminButton admin={admin} variant="primary" busy={t.busy === 'sfs'} disabled={!stopped || !chosen} why="The machine must be stopped." onClick={() => t.run('sfs', () => api.post(`/v1/vms/${vm.id}/start-from-snapshot`, startFromSnapshotBody(chosen)), `Starting ${vm.name} from ${chosen}`, async () => { await refresh(); })}>Start from this</AdminButton>
          <ErrLine text={t.err} />
        </>
      )}
    </Card>
  );
}

function ForkCard({ vm, notify, admin, refresh }: ToolProps) {
  const t = useTool(notify);
  const [d, setD] = useState<ForkDraft>({ count: '1', prefix: '', hooks: '' });
  const [plan, setPlan] = useState<ForkPlanLike | null>(null);
  const [made, setMade] = useState<{ id: string; name: string }[]>([]);
  const [confirm, setConfirm] = useState(false);
  const problem = forkProblem(d);
  const set = (p: Partial<ForkDraft>) => { setD({ ...d, ...p }); setPlan(null); };
  const running = vm.status === 'running';
  return (
    <Card title="Fork" action={<Hint text="Starts copies of a running machine from one memory snapshot, each with its identity reset. Check first shows what the daemon would refuse and what it would cost." label="What is a fork?" />}>
      <div className="fx-grid cols-2">
        <Field label="Copies">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.count} onChange={(e) => set({ count: e.target.value })} />}</Field>
        <Field label="Name prefix" hint="Optional.">{(i) => <input id={i} className="fx-input" value={d.prefix} onChange={(e) => set({ prefix: e.target.value })} />}</Field>
      </div>
      <Field label="Run in each copy first" hint="Optional. One command per line, split on spaces, no shell. They run as root through the guest agent; a failing one fails the fork.">{(i) => <textarea id={i} className="fx-input fx-mono" rows={2} value={d.hooks} onChange={(e) => set({ hooks: e.target.value })} placeholder="systemctl restart ssh" />}</Field>
      {!running ? <p className="fx-muted">Only a running machine can be forked.</p> : null}
      {problem ? <p className="fx-error" role="alert">{problem}</p> : null}
      {plan ? <p className={plan.ok ? 'fx-muted' : 'fx-error'} role="status">{forkPlanText(plan)}</p> : null}
      <div className="fx-actions">
        <AdminButton admin={admin} busy={t.busy === 'plan'} disabled={!running || !!problem} why={!running ? 'The machine must be running.' : problem} onClick={() => t.run('plan', async () => setPlan(await api.post<ForkPlanLike>(`/v1/vms/${vm.id}/fork/plan`, forkBody(d))))}>Check first</AdminButton>
        <AdminButton admin={admin} variant="primary" disabled={!running || !!problem || plan?.ok === false} why={!running ? 'The machine must be running.' : problem || 'The check says it would be refused.'} onClick={() => { t.clear(); setConfirm(true); }}><GitFork size={14} />Fork</AdminButton>
      </div>
      <ErrLine text={confirm ? '' : t.err} />
      {made.length ? <p role="status">Started: {made.map((m) => <a key={m.id} href={`#/machines?vm=${m.id}`}>{m.name} </a>)}</p> : null}
      <Confirm open={confirm} title={`Fork ${vm.name}`} verb={`Start ${d.count} ${Number(d.count) === 1 ? 'copy' : 'copies'}`} busy={t.busy === 'fork'} error={t.err} onClose={() => setConfirm(false)} onConfirm={() => t.run('fork', async () => { const r = await api.post<{ items?: { id: string; name: string }[] }>(`/v1/vms/${vm.id}/fork`, forkBody(d)); setMade(r.items ?? []); setConfirm(false); await refresh(); }, 'Fork started')}>
        <p>Start <b>{d.count}</b> {Number(d.count) === 1 ? 'copy' : 'copies'} of <b>{vm.name}</b> from its current memory. The parent is paused for a moment while the snapshot is taken.</p>
        {plan ? <p className="fx-muted">{forkPlanText(plan)}</p> : <p className="fx-muted">You have not run Check first.</p>}
      </Confirm>
    </Card>
  );
}

function NameAndLabels({ vm, notify, admin, refresh }: ToolProps) {
  const t = useTool(notify);
  const [name, setName] = useState(vm.name);
  const [labels, setLabels] = useState(labelLines(vm.labels));
  const parsed = parseLabels(labels);
  const problem = nameProblem(name) || parsed.problem;
  const body = problem ? null : patchBody(vm, { name, labelsText: labels });
  const sys = Object.keys(vm.labels ?? {}).filter((k) => k.startsWith('fluxvm.'));
  return (
    <Card title="Name and labels">
      <Field label="Name">{(i) => <input id={i} className="fx-input" value={name} onChange={(e) => setName(e.target.value)} />}</Field>
      <Field label="Labels" hint="One key=value per line. Delete a line to remove the label.">{(i) => <textarea id={i} className="fx-input fx-mono" rows={4} value={labels} onChange={(e) => setLabels(e.target.value)} placeholder="team=ios" />}</Field>
      {sys.length ? <p className="fx-muted">Labels starting with <code>fluxvm.</code> ({sys.join(', ')}) are set by FluxVM features such as stacks; removing one detaches the machine from that feature.</p> : null}
      {problem ? <p className="fx-error" role="alert">{problem}</p> : null}
      <AdminButton admin={admin} variant="primary" busy={t.busy === 'patch'} disabled={!body} why={problem || 'Nothing has changed.'} onClick={() => body && t.run('patch', () => api.patch(`/v1/vms/${vm.id}`, body), 'Saved', async () => { await refresh(); })}>Save</AdminButton>
      <ErrLine text={t.err} />
    </Card>
  );
}

function SaveTemplate({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const [name, setName] = useState('');
  const [desc, setDesc] = useState('');
  const [replace, setReplace] = useState(false);
  const [saved, setSaved] = useState('');
  const problem = templateNameProblem(name);
  return (
    <Card title="Save as a template" action={<Hint text="Stores this machine's creation settings (CPU, memory, image, network) under a name, so Images, then Templates can stamp out copies. It does not copy the disk's contents." label="What is saved?" />}>
      <Field label="Template name">{(i) => <input id={i} className="fx-input" value={name} onChange={(e) => { setName(e.target.value); setSaved(''); }} placeholder="web-small" />}</Field>
      <Field label="Description" hint="Optional.">{(i) => <input id={i} className="fx-input" value={desc} onChange={(e) => setDesc(e.target.value)} />}</Field>
      <label className="fx-check"><input type="checkbox" checked={replace} onChange={(e) => setReplace(e.target.checked)} /> Replace a template of that name</label>
      {name && problem ? <p className="fx-error" role="alert">{problem}</p> : null}
      <AdminButton admin={admin} variant="primary" busy={t.busy === 'tpl'} disabled={!!problem} why={problem} onClick={() => t.run('tpl', () => api.post('/v1/vm-templates', templateBody(vm, name, desc, replace)), `Template ${name.trim()} saved`, async () => setSaved(name.trim()))}>Save template</AdminButton>
      <ErrLine text={t.err} />
      {saved ? <p role="status">Saved. It is on <a href="#/images">Images, Templates</a>.</p> : null}
    </Card>
  );
}

export function PowerTab(p: ToolProps) {
  return (
    <div className="fx-grid">
      <RoleNote admin={p.admin} />
      <PowerCard {...p} />
      <StartFromCheckpoint {...p} />
      <OperationsList id={p.vm.id} title="Starts and restores" />
      <ForkCard {...p} />
      <NameAndLabels {...p} />
      <SaveTemplate {...p} />
    </div>
  );
}
