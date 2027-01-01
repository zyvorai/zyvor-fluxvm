// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { type ReactNode, useEffect, useMemo, useState } from 'react';
import { Pause, Play, Plus, RotateCw, Square, Trash2 } from 'lucide-react';
import { Button, Card, EmptyState, Hero, Hint, MachineIcon, MiniSpark, Pill, Segmented, Sheet, Skeleton, ago, api, fmtBytes, fmtMiB, fmtPct, fmtRate, navigate, statusTone, useRoute, useTelemetry, type Telemetry, type Vm } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { CreateMachine } from './CreateMachine';
import { MachineDrawer } from './MachineDrawer';
import { labelsMatch, parseQuery } from '../lib/labelFilter';
import { deleteWarnings, filterCounts, inFilter, type Filter } from '../lib/machines';
import { addressCell, describeNetwork } from '../lib/vmNet';
import { vmLive } from '../lib/vmMetrics';
import { useVms } from '../lib/shared';
import { powerCall } from '../lib/machineApi';
import { useIsAdmin } from './ToolKit';
import { useMay } from './agentUi';
import { ImportHibernatedSheet } from './MachineImport';

type Op = 'start' | 'stop' | 'restart' | 'pause' | 'resume';
export type View = 'table' | 'grid';

export const actionsFor = (status: string): Op[] => {
  if (status === 'running') return ['pause', 'restart', 'stop'];
  if (status === 'paused') return ['resume', 'stop'];
  if (status === 'stopped' || status === 'failed') return ['start'];
  return [];
};
/** Published ports as the legacy console showed them: `8080→80`, `guests:` when the forward is for other guests. */
export const portsOf = (vm: Vm): string => {
  const fwd = ((vm.request?.network as { forwards?: { host_port: number; guest_port: number; guests?: boolean }[] } | undefined)?.forwards) ?? [];
  return fwd.map((f) => `${f.guests ? 'guests:' : ''}${f.host_port}→${f.guest_port}`).join(' ');
};

/** VMs sharing the `fluxvm.stack` label, by stack name; the nodes of a `fluxctl kube` cluster (`fluxvm.kube`) group as `kube <cluster>`. */
export const stacksOf = (vms: Vm[]): { name: string; vms: Vm[] }[] => {
  const m = new Map<string, Vm[]>();
  for (const v of vms) {
    const kube = v.labels?.['fluxvm.kube'];
    const n = v.labels?.['fluxvm.stack'] ?? (kube ? `kube ${kube === '1' ? v.name : kube}` : undefined);
    if (n) m.set(n, [...(m.get(n) ?? []), v]);
  }
  return [...m.entries()].sort(([a], [b]) => a.localeCompare(b)).map(([name, list]) => ({ name, vms: list }));
};
const ICON: Record<Op, ReactNode> = { start: <Play size={14} />, stop: <Square size={14} />, restart: <RotateCw size={14} />, pause: <Pause size={14} />, resume: <Play size={14} /> };
/** Operations that end or interrupt what is running in the machine: they ask first. */
export const needsConfirm = (op: Op | 'delete'): boolean => op === 'stop' || op === 'restart' || op === 'delete';

const createdOf = (vm: Vm): string | undefined => (vm as Vm & { created_at?: string }).created_at;
const backendOf = (vm: Vm): string => (vm.request?.apple?.init_config ? 'container' : vm.backend);

/** The address cell: the IP, or the reason there is none, and the forwarded ports. */
function Address({ vm }: { vm: Vm }) {
  const n = describeNetwork(vm);
  const a = addressCell(n, vm.status);
  const ports = portsOf(vm);
  return (
    <div className="fx-addr">
      <span className={a.muted ? 'fx-muted' : 'fx-mono'}>
        {a.text}
        {n.why && vm.status === 'running' ? <Hint text={n.why} label={`Why has ${vm.name} no IP address?`} /> : null}
      </span>
      {ports ? <span className="fx-mono fx-muted" title="Host port → guest port">{ports}</span> : null}
    </div>
  );
}

function Live({ vm, t, kind }: { vm: Vm; t: Telemetry; kind: 'cpu' | 'mem' | 'net' }) {
  const l = vmLive(vm, t);
  if (l.state !== 'ok') return <span className="fx-muted" title={l.why}>{l.state === 'collecting' ? '…' : '—'}</span>;
  if (kind === 'cpu') return <span className="fx-metric"><span>{l.cpu.pct === null ? '…' : fmtPct(l.cpu.pct)}</span><MiniSpark points={l.cpu.series} max={100} tone="info" label={`${vm.name} CPU, percent`} /></span>;
  if (kind === 'mem') return <span className="fx-metric"><span>{l.mem.bytes === null ? '…' : fmtBytes(l.mem.bytes)}</span><MiniSpark points={l.mem.series} max={(vm.request?.memory_mib ?? 0) * 1048576 || undefined} tone="ok" label={`${vm.name} memory`} /></span>;
  return <span className="fx-metric"><span title={l.net.bps === null ? 'Network is a rate: it needs two samples, 5 seconds apart.' : undefined}>{l.net.bps === null ? '…' : fmtRate(l.net.bps)}</span><MiniSpark points={l.net.series} tone="warn" label={`${vm.name} network`} /></span>;
}

export function Machines({ vms, setVms, notify, q: initialQ }: { vms: Vm[]; setVms: (v: Vm[]) => void; notify: Notify; q: string }) {
  const { may, why } = useMay();
  const route = useRoute();
  const [q, setQ] = useState(initialQ);
  const [filter, setFilter] = useState<Filter>('all');
  const [view, setView] = useState<View>(() => ((typeof localStorage !== 'undefined' && localStorage.getItem('fluxvm-machines-view')) === 'grid' ? 'grid' : 'table'));
  const [confirm, setConfirm] = useState<{ vm: Vm; op: Op | 'delete' } | null>(null);
  const [busy, setBusy] = useState<string>('');
  const [creating, setCreating] = useState(false);
  const [importing, setImporting] = useState(false);
  const admin = useIsAdmin();
  const list = useVms();
  const t = useTelemetry();
  useEffect(() => {
    if (list.data) setVms(list.data.items ?? []);
  }, [list.data, setVms]);
  const setViewKept = (v: View) => {
    setView(v);
    try { localStorage.setItem('fluxvm-machines-view', v); } catch { /* storage blocked */ }
  };
  const openId = route.query.get('vm') ?? '';
  const open = vms.find((v) => v.id === openId) ?? null;

  const shown = useMemo(() => {
    const terms = parseQuery(q);
    return vms
      .filter((v) => inFilter(v.status, filter))
      .filter((v) => labelsMatch(v.labels, terms.labels) && terms.words.every((w) => `${v.name} ${v.id} ${v.guest_ip ?? ''} ${v.backend}`.toLowerCase().includes(w)))
      .sort((a, b) => a.name.localeCompare(b.name));
  }, [vms, q, filter]);

  const run = async (vm: Vm, op: Op | 'delete') => {
    setBusy(vm.id + op);
    try {
      if (op === 'delete') await api.del(`/v1/vms/${vm.id}`);
      else await powerCall(vm.id, op);
      notify(`${vm.name}: ${op} requested`);
      if (op === 'delete' && openId === vm.id) navigate('/machines');
      await list.refresh();
    } catch (e) {
      notify(`${vm.name}: ${(e as Error).message}`, 'bad');
    } finally {
      setBusy('');
      setConfirm(null);
    }
  };
  const ask = (vm: Vm, op: Op | 'delete') => (needsConfirm(op) ? setConfirm({ vm, op }) : void run(vm, op));

  const stackAll = async (name: string, op: 'start' | 'stop', members: Vm[]) => {
    const want = members.filter((v) => (op === 'start' ? v.status === 'stopped' || v.status === 'failed' : v.status === 'running'));
    setBusy(`stack:${name}${op}`);
    let failed = 0;
    for (const v of want) { try { await powerCall(v.id, op); } catch (e) { failed++; notify(`${v.name}: ${(e as Error).message}`, 'bad'); } }
    notify(`Stack ${name}: ${op} requested for ${want.length - failed} of ${want.length}`, failed ? 'bad' : undefined);
    setBusy('');
    await list.refresh();
  };
  const stacks = useMemo(() => stacksOf(vms), [vms]);
  const counts = useMemo(() => filterCounts(vms), [vms]);
  const openVm = (vm: Vm) => navigate(`/machines?vm=${vm.id}`);

  const actions = (vm: Vm) => (
    <span className="fx-row-actions">
      {actionsFor(vm.status).map((op) => (
        <Button key={op} size="sm" variant={op === 'start' || op === 'resume' ? 'primary' : 'secondary'} busy={busy === vm.id + op} disabled={!may} onClick={(e) => { e.stopPropagation(); ask(vm, op); }} aria-label={`${op} ${vm.name}`} title={why ?? `${op[0].toUpperCase()}${op.slice(1)} ${vm.name}`}>{ICON[op]}<span className="fx-sr">{op}</span></Button>
      ))}
      <Button size="sm" variant="ghost" disabled={!may} onClick={(e) => { e.stopPropagation(); ask(vm, 'delete'); }} aria-label={`Delete ${vm.name}`} title={why ?? `Delete ${vm.name}`}><Trash2 size={14} /></Button>
    </span>
  );

  const body = list.loading && vms.length === 0 ? (
    view === 'grid' ? <div className="fx-vm-grid">{[0, 1, 2].map((i) => <Skeleton key={i} h={190} />)}</div> : <Card><Skeleton h={220} /></Card>
  ) : shown.length === 0 ? (
    <Card>
      <EmptyState art="machines" title={vms.length ? 'No machines match' : list.error ? 'Machines could not be loaded' : 'No machines yet'} body={vms.length ? 'Try a different search or filter.' : list.error ? 'The daemon did not answer, so this is not the same as having none. Retry above, or run fluxctl doctor.' : 'Pick an image, a size and a network. Your first machine is a minute away, or run fluxctl create NAME.'} action={vms.length ? <Button onClick={() => { setQ(''); setFilter('all'); }}>Clear search and filter</Button> : list.error ? undefined : <Button variant="primary" disabled={!may} title={why} onClick={() => setCreating(true)}>Create your first machine</Button>} />
    </Card>
  ) : view === 'grid' ? (
    <div className="fx-vm-grid">
      {shown.map((vm) => {
        const a = describeNetwork(vm);
        return (
          <article key={vm.id} className={`fx-vm-card ${vm.status === 'failed' ? 'is-failed' : ''}`} onClick={() => openVm(vm)}>
            <div className="fx-vm-card-head"><b><button className="fx-link-btn" onClick={(e) => { e.stopPropagation(); openVm(vm); }} aria-label={`Open details of ${vm.name}`}><MachineIcon size={16} /> {vm.name}</button></b><span className="fx-status"><Pill tone={statusTone(vm.status)}>{vm.status}</Pill></span></div>
            <div className="fx-vm-meta"><span>{backendOf(vm)}</span><span>{vm.request ? `${vm.request.vcpus} vCPU · ${fmtMiB(vm.request.memory_mib)}` : '—'}</span>{createdOf(vm) ? <span>created {ago(createdOf(vm) as string)}</span> : null}</div>
            {vm.error ? <div className="vm-err">{vm.error}</div> : null}
            <div className="fx-vm-metrics">
              <div className="fx-vm-metric"><small>CPU</small><Live vm={vm} t={t} kind="cpu" /></div>
              <div className="fx-vm-metric"><small>Memory</small><Live vm={vm} t={t} kind="mem" /></div>
            </div>
            <div className="fx-addr"><span className="fx-vm-metric"><small>{a.mode === 'user' ? 'Reach it at' : 'Address'}</small></span><Address vm={vm} /></div>
            <div className="fx-vm-card-foot">{vm.labels?.['fluxvm.stack'] ? <span className="fx-chip">{vm.labels['fluxvm.stack']}</span> : <span />}{actions(vm)}</div>
          </article>
        );
      })}
    </div>
  ) : (
    <Card>
      <div className="fx-table-wrap">
        <table className="fx-table">
          <thead><tr><th>Name</th><th>State</th><th>Backend and size</th><th>Address and ports <Hint text="A running machine on user-mode (NAT) networking has a private address the host cannot see: reach it through its forwarded ports. Hover the i next to a dash for the reason." /></th><th>CPU</th><th>Memory</th><th>Network</th><th>Created</th><th className="fx-col-actions"><span className="fx-sr">Actions</span></th></tr></thead>
          <tbody>
            {shown.map((vm) => (
              <tr key={vm.id} className={`is-clickable ${openId === vm.id ? 'is-open' : ''}`} onClick={() => openVm(vm)}>
                <td><button className="fx-link-btn vm-name" onClick={(e) => { e.stopPropagation(); openVm(vm); }} aria-label={`Open details of ${vm.name}`}><MachineIcon size={16} />{vm.name}</button>{vm.labels?.['fluxvm.stack'] ? <span className="vm-stack">{vm.labels['fluxvm.stack']}</span> : null}{vm.error ? <div className="vm-err">{vm.error}</div> : null}</td>
                <td><span className="fx-status"><Pill tone={statusTone(vm.status)}>{vm.status}</Pill></span></td>
                <td className="fx-muted">{backendOf(vm)}<br />{vm.request ? `${vm.request.vcpus} vCPU · ${fmtMiB(vm.request.memory_mib)}` : '—'}</td>
                <td><Address vm={vm} /></td>
                <td><Live vm={vm} t={t} kind="cpu" /></td>
                <td><Live vm={vm} t={t} kind="mem" /></td>
                <td><Live vm={vm} t={t} kind="net" /></td>
                <td className="fx-muted" title="FluxVM records when a machine was created, not when it last booted, so there is no uptime to show.">{createdOf(vm) ? ago(createdOf(vm) as string) : '—'}</td>
                <td className="fx-col-actions" onClick={(e) => e.stopPropagation()}>{actions(vm)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </Card>
  );

  return (
    <>
      <Hero icon={<MachineIcon tile size={96} />} eyebrow="Machines" title="Every machine," accent="one glance.">
        <Button variant="primary" size="lg" disabled={!may} title={why} onClick={() => setCreating(true)}><Plus size={18} />New machine</Button>
        <Button size="lg" disabled={!may} onClick={() => setImporting(true)} title={why ?? 'Register a machine that was hibernated on another node'}>Import hibernated…</Button>
      </Hero>
      <div className="fx-toolbar">
        <input className="fx-input" placeholder="Search name, id, IP or team=ios…" value={q} onChange={(e) => setQ(e.target.value)} aria-label="Search machines" />
        <Segmented label="Filter by state" value={filter} onChange={setFilter} options={[{ value: 'all', label: `All ${counts.all}` }, { value: 'running', label: `Running ${counts.running}` }, { value: 'stopped', label: `Stopped ${counts.stopped}` }, { value: 'failed', label: `Failed ${counts.failed}` }]} />
        <span className="fx-view-toggle"><Segmented label="View" value={view} onChange={setViewKept} options={[{ value: 'table', label: 'Table' }, { value: 'grid', label: 'Cards' }]} /></span>
      </div>
      {t.state === 'ok' ? <p className="fx-muted" style={{ margin: '-4px 0 12px', fontSize: 12.5 }}>CPU, memory and network are live from the daemon every 5 seconds. Lines cover the time since you opened this page{t.fromDaemon ? ' (memory and CPU also include the daemon\'s own history)' : ''}.</p> : t.state === 'unavailable' ? <p className="fx-note" role="note">Live CPU, memory and network are off: this daemon does not serve /v1/stats. Update FluxVM, or run <code className="fx-mono">fluxctl top</code>.</p> : null}
      {stacks.length ? (
        <div className="fx-toolbar" aria-label="Stacks">
          {stacks.map((st) => (
            <span key={st.name} className="fx-row-actions">
              <b>Stack <code>{st.name}</code></b> <span className="fx-muted">{st.vms.length} VM{st.vms.length === 1 ? '' : 's'}</span>
              <Button size="sm" busy={busy === `stack:${st.name}start`} disabled={!may} title={why} onClick={() => void stackAll(st.name, 'start', st.vms)} aria-label={`Start all in stack ${st.name}`}>Start all</Button>
              <Button size="sm" busy={busy === `stack:${st.name}stop`} disabled={!may} title={why} onClick={() => void stackAll(st.name, 'stop', st.vms)} aria-label={`Stop all in stack ${st.name}`}>Stop all</Button>
            </span>
          ))}
        </div>
      ) : null}
      {list.error ? (
        <p className="fx-error" role="alert">
          Could not reach the daemon to refresh this list{vms.length ? ' (showing the last list it sent)' : ''}: {list.error.message}{' '}
          <Button size="sm" onClick={() => void list.refresh()}>Retry</Button>
        </p>
      ) : null}
      {body}
      <MachineDrawer vm={open} requested={openId} loading={list.loading} notify={notify} onClose={() => navigate('/machines')} onAction={ask} busy={busy} />
      <ImportHibernatedSheet open={importing} admin={admin} notify={notify} onClose={() => setImporting(false)} onDone={(id) => { void list.refresh(); navigate(`/machines?vm=${id}`); }} />
      <CreateMachine open={creating} onClose={() => setCreating(false)} notify={notify} onCreated={() => void list.refresh()} />
      <Sheet open={!!confirm} title={confirm?.op === 'delete' ? 'Delete machine' : `${confirm ? confirm.op[0].toUpperCase() + confirm.op.slice(1) : ''} machine`} onClose={() => setConfirm(null)}>
        {confirm?.op === 'delete' ? <p>Delete <b>{confirm.vm.name}</b>? Its disk is removed and this cannot be undone.</p> : confirm ? <p>{confirm.op === 'stop' ? 'Stop' : 'Restart'} <b>{confirm.vm.name}</b>? Everything running in it is interrupted{confirm.op === 'restart' ? ' while it restarts' : ''}.</p> : null}
        {confirm?.op === 'delete' ? deleteWarnings(confirm.vm).map((w) => <p key={w} className="fx-error">{w}</p>) : null}
        <div className="fx-hero-actions" style={{ justifyContent: 'flex-start' }}>
          <Button variant={confirm?.op === 'delete' ? 'danger' : 'primary'} busy={!!confirm && busy === confirm.vm.id + confirm.op} onClick={() => confirm && run(confirm.vm, confirm.op)}>{confirm?.op === 'delete' ? 'Delete' : confirm?.op === 'stop' ? 'Stop' : 'Restart'}</Button>
          <Button onClick={() => setConfirm(null)}>Cancel</Button>
        </div>
      </Sheet>
    </>
  );
}
