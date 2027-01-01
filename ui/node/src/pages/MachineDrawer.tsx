// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { type ReactElement, useEffect, useState } from 'react';
import { ExternalLink, Pause, Play, RotateCw, Square, Terminal, Trash2 } from 'lucide-react';
import { Breadcrumb, Button, Card, Drawer, EmptyState, Hint, KV, LineChart, Pill, Skeleton, Tabs, ago, api, fmtBytes, fmtMiB, fmtRate, navigate, statusTone, useRoute, useShared, usePoll, useTelemetry, type Vm } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { rowsOf } from '../lib/generic';
import { eventTone } from '../lib/dash';
import type { FeedReply } from '../lib/events';
import { addressCell, describeNetwork } from '../lib/vmNet';
import { vmLive } from '../lib/vmMetrics';
import { NetworkTab } from './tabs';
import { CmdBlock } from './HomeDashboard';
import { actionsFor } from './Machines';
import { useIsAdmin } from './ToolKit';
import { useMay } from './agentUi';
import { type DrawerTab, TAB_HELP, TAB_LABEL, TAB_ORDER, isTab } from '../lib/machineTools';
import { useVms } from '../lib/shared';
import { PowerTab } from './MachinePower';
import { ResourcesTab } from './MachineResources';
import { NetDevices } from './MachineNetDevices';
import { ProtectDrawerTab } from './MachineProtect';
import { GuestToolsTab } from './MachineGuest';
import { SecurityTab } from './MachineSecurity';
import { AdvancedTab } from './MachineAdvanced';

type Tab = DrawerTab;
const TABS: { value: Tab; label: string }[] = TAB_ORDER.map((value) => ({ value, label: TAB_LABEL[value] }));
type Op = 'start' | 'stop' | 'restart' | 'pause' | 'resume';
const ICON: Record<Op, ReactElement> = { start: <Play size={14} />, stop: <Square size={14} />, restart: <RotateCw size={14} />, pause: <Pause size={14} />, resume: <Play size={14} /> };

const noAddress = (n: ReturnType<typeof describeNetwork>, status: string): string => (status === 'running' && n.mode === 'user' ? 'None: the guest is behind NAT' : status === 'running' && n.mode === 'none' ? 'None: no network card' : addressCell(n, status).text);
const createdOf = (vm: Vm): string | undefined => (vm as Vm & { created_at?: string }).created_at;

function Disks({ id }: { id: string }) {
  const disks = usePoll(async () => rowsOf(await api.get<unknown>(`/v1/vms/${id}/disks`), 'items'), 15000, [id]);
  if (disks.loading && !disks.data) return <Skeleton h={48} />;
  const list = disks.data ?? [];
  if (!list.length) return <p className="fx-muted">{disks.error ? `Disks could not be read: ${disks.error.message}` : 'No disks reported for this machine.'}</p>;
  const size = (d: Record<string, unknown>) => (typeof d.size_gib === 'number' ? `${d.size_gib} GiB` : typeof d.size_bytes === 'number' ? fmtBytes(d.size_bytes) : '—');
  return (
    <ul className="fx-feed">
      {list.map((d) => (
        <li key={String(d.name)}>
          <b>{String(d.name)}</b>
          <span className="fx-muted fx-mono">{String(d.path ?? '')}</span>
          <span>{size(d)}</span>
        </li>
      ))}
    </ul>
  );
}

function Overview({ vm }: { vm: Vm }) {
  const n = describeNetwork(vm);
  const labels = Object.entries(vm.labels ?? {});
  return (
    <div className="fx-grid">
      <Card title="Specs">
        <KV rows={[['State', <Pill tone={statusTone(vm.status)}>{vm.status}</Pill>], ['Backend', vm.backend], ['vCPUs', vm.request?.vcpus], ['Memory', vm.request ? fmtMiB(vm.request.memory_mib) : '—'], ['Created', createdOf(vm) ? `${ago(createdOf(vm) as string)} (${new Date(createdOf(vm) as string).toLocaleString()})` : '—'], ['ID', <span className="fx-mono">{vm.id}</span>]]} />
        {vm.error ? <p className="fx-error" style={{ marginTop: 12 }}>{vm.error}</p> : null}
      </Card>
      <Card title="Disks"><Disks id={vm.id} /></Card>
      <Card title="Network interface" action={<Pill tone="info" dot={false} raw>{n.modeLabel}</Pill>}>
        <KV rows={[['Address', n.address ? <span className="fx-mono">{n.address}</span> : <span className="fx-muted">{noAddress(n, vm.status)}</span>], ['Forwarded ports', n.reach.length ? <span className="fx-mono">{n.reach.map((r) => `${r.addr}→${r.to}`).join('  ')}</span> : 'None']]} />
        {n.why ? <p className="fx-muted" style={{ marginBottom: 0 }}>{n.why}</p> : null}
      </Card>
      <Card title="Labels">{labels.length ? <div className="fx-actions">{labels.map(([k, v]) => <span key={k} className="fx-chip fx-mono">{k}={v}</span>)}</div> : <p className="fx-muted">No labels. Add them when creating a machine to group and filter, for example team=ios.</p>}</Card>
    </div>
  );
}

function Metrics({ vm }: { vm: Vm }) {
  const t = useTelemetry();
  const l = vmLive(vm, t);
  if (l.state !== 'ok') {
    return <EmptyState art="chart" title={l.state === 'collecting' ? 'Collecting samples' : l.state === 'stopped' ? 'Not running' : 'No live metrics'} body={l.why} />;
  }
  const limit = (vm.request?.memory_mib ?? 0) * 1048576;
  const note = 'Since you opened this page' + (t.fromDaemon ? ', plus the daemon\'s own history for CPU and memory' : '');
  return (
    <div className="fx-grid">
      <Card><LineChart title="CPU" unit="%" max={100} format={(v) => v.toFixed(0)} series={[{ name: 'CPU', points: l.cpu.series, tone: 'info' }]} note={`Share of its ${vm.request?.vcpus ?? 1} vCPU. ${note}`} empty="CPU is a rate: the line starts with the second sample." /></Card>
      <Card><LineChart title="Memory" max={limit || undefined} format={(v) => fmtBytes(v)} series={[{ name: 'Memory', points: l.mem.series, tone: 'ok' }]} note={`Resident memory of ${fmtMiB(vm.request?.memory_mib ?? 0)} allotted. ${note}`} empty="No memory samples yet." /></Card>
      <Card><LineChart title="Guest network" format={(v) => fmtRate(v)} series={[{ name: 'Network', points: l.net.series, tone: 'warn' }]} note="Received plus sent, bytes per second. Since you opened this page" empty="Network is a rate: the line starts with the second sample, and stays flat for an idle guest." /></Card>
      <Card><LineChart title="Disk I/O" format={(v) => fmtRate(v)} series={[{ name: 'Disk', points: l.disk.series, tone: 'info' }]} note="Read plus written, bytes per second. Since you opened this page" empty="Disk I/O is a rate: the line starts with the second sample." /></Card>
    </div>
  );
}

function NetworkPane({ vm, notify, admin, refresh }: { vm: Vm; notify: Notify; admin: boolean | null; refresh: () => unknown }) {
  const n = describeNetwork(vm);
  return (
    <div className="fx-grid">
      <Card title="How it is connected" action={<Hint text={n.modeHelp} label="What does this mode mean?" />}>
        <p style={{ marginTop: 0 }}><b>{n.modeLabel}.</b> <span className="fx-muted">{n.modeHelp}</span></p>
        <KV rows={[['Guest address', n.address ? <span className="fx-mono">{n.address}</span> : <span className="fx-muted">{noAddress(n, vm.status)}</span>]]} />
        {n.why ? <p className="fx-note" style={{ marginTop: 12 }}><b>Why no IP?</b> {n.why}</p> : null}
      </Card>
      <Card title="Forwarded ports">
        {n.reach.length === 0 ? <p className="fx-muted" style={{ margin: 0 }}>{n.mode === 'user' ? 'None. With user-mode networking, ports are forwarded to the host when the machine is created; without one, nothing outside can reach the guest.' : 'None. This machine is reached at its own address.'}</p> : (
          <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>Reach it at (host)</th><th>Guest port</th><th>Service</th><th>Who can connect</th></tr></thead><tbody>
            {n.reach.map((r) => <tr key={r.addr}><td className="fx-mono">{r.addr}</td><td className="fx-mono">{r.to}</td><td>{r.service || '—'}</td><td className="fx-muted">{r.exposure === 'host-only' ? 'This host only' : r.exposure === 'other-guests' ? 'Other guests (via the host)' : 'Anyone who can reach this host'}</td></tr>)}
          </tbody></table></div>
        )}
        {n.ssh ? <><p className="fx-muted" style={{ marginBottom: 0 }}>Open a shell through the forwarded ssh port from the host:</p><CmdBlock cmd={n.ssh} notify={notify} /></> : null}
      </Card>
      <NetworkTab vm={vm} notify={notify} />
      <NetDevices vm={vm} notify={notify} admin={admin} refresh={refresh} />
    </div>
  );
}

function Logs({ vm }: { vm: Vm }) {
  const logs = usePoll(() => api.get<string>(`/v1/vms/${vm.id}/logs?lines=200`, { text: true }).catch((e) => `Could not read logs: ${(e as Error).message}`), 4000, [vm.id]);
  if (logs.loading && logs.data === null) return <Skeleton h={220} />;
  const text = (logs.data ?? '').trim();
  return (
    <>
      {text ? <pre className="fx-code" tabIndex={0} aria-label={`Last 200 log lines of ${vm.name}`}>{text}</pre> : <EmptyState art="events" title="No log output yet" body="The machine has not written to its log. Boot messages appear here once it starts." />}
      <p className="fx-muted" style={{ fontSize: 13 }}>The last 200 lines, refreshed every few seconds. For a live shell or the screen open the <a href={`#/machines/${vm.id}`}>full page</a>, or run <code className="fx-mono">fluxctl logs {vm.name}</code>.</p>
    </>
  );
}

function Events({ vm }: { vm: Vm }) {
  const ev = useShared('events-vm', () => api.get<FeedReply>('/v1/events?source=vm&limit=200'), 10000);
  if (ev.loading && !ev.data) return <Skeleton h={160} />;
  const mine = (ev.data?.items ?? []).filter((e) => e.vm_id === vm.id || e.target === vm.name || e.summary.includes(vm.name));
  if (!mine.length) return <EmptyState art="events" title={ev.error ? 'Events could not be read' : 'No events for this machine'} body={ev.error ? ev.error.message : 'Starts, stops and crashes of this machine are listed here when they happen. Nothing has been recorded since the daemon started.'} />;
  return (
    <ul className="fx-timeline">
      {mine.slice(0, 40).map((e) => (
        <li key={`${e.ts}${e.event}${e.summary}`} className={`fx-tone-${eventTone(e.level)}`}>
          <b>{e.summary || e.event}</b>
          <time dateTime={e.ts}>{ago(e.ts)}</time>
          <small>{e.event}</small>
        </li>
      ))}
    </ul>
  );
}

/** A machine's details beside the list: overview, live metrics, network, logs and events. */
export function MachineDrawer({ vm, requested, loading, notify, onClose, onAction, busy }: { vm: Vm | null; requested: string; loading: boolean; notify: Notify; onClose: () => void; onAction: (vm: Vm, op: Op | 'delete') => void; busy: string }) {
  const route = useRoute();
  const wanted = route.query.get('tab');
  const [tab, setTabState] = useState<Tab>(isTab(wanted) ? wanted : 'overview');
  // The tab is part of the link (#/machines?vm=ID&tab=guest), so a tool can be shared and the palette can open it.
  useEffect(() => setTabState(isTab(wanted) ? wanted : 'overview'), [requested, wanted]);
  const setTab = (t: Tab) => { setTabState(t); navigate(`/machines?vm=${encodeURIComponent(requested)}${t === 'overview' ? '' : `&tab=${t}`}`); };
  const admin = useIsAdmin();
  const { may, why } = useMay();
  const vms = useVms();
  const refresh = () => vms.refresh();
  if (!requested) return null;
  if (!vm) {
    return (
      <Drawer open title={loading ? 'Loading machine' : 'Machine not found'} onClose={onClose}>
        {loading ? <Skeleton h={160} /> : <EmptyState art="machines" title="This machine is gone" body="It may have been deleted, or the link is old. The list behind this panel shows what exists now." action={<Button onClick={onClose}>Close</Button>} />}
      </Drawer>
    );
  }
  return (
    <Drawer
      open
      wide
      onClose={onClose}
      title={vm.name}
      subtitle={
        <>
          <Pill tone={statusTone(vm.status)}>{vm.status}</Pill>
          <span>{vm.backend}</span>
          <span className="fx-actions">
            {actionsFor(vm.status).map((op) => <Button key={op} size="sm" variant={op === 'start' || op === 'resume' ? 'primary' : 'secondary'} busy={busy === vm.id + op} disabled={!may} title={why} onClick={() => onAction(vm, op)}>{ICON[op]}{op}</Button>)}
            <a className="fx-btn fx-btn-sm fx-btn-secondary" href={`#/machines/${vm.id}`}><Terminal size={14} /> Console and more <ExternalLink size={12} /></a>
            <Button size="sm" variant="ghost" className="fx-danger-text" disabled={!may} title={why} onClick={() => onAction(vm, 'delete')} aria-label={`Delete ${vm.name}`}><Trash2 size={14} /></Button>
          </span>
        </>
      }
    >
      <Breadcrumb items={[{ label: 'Machines', to: '/machines' }, { label: vm.name, to: `/machines?vm=${vm.id}` }, ...(tab === 'overview' ? [] : [{ label: TAB_LABEL[tab] }])]} />
      <Tabs value={tab} tabs={TABS} onChange={setTab} />
      {TAB_HELP[tab] ? <p className="fx-muted" style={{ marginTop: 0 }}>{TAB_HELP[tab]}.</p> : null}
      {tab === 'overview' ? <Overview vm={vm} /> : tab === 'metrics' ? <Metrics vm={vm} /> : tab === 'network' ? <NetworkPane vm={vm} notify={notify} admin={admin} refresh={refresh} />
        : tab === 'resources' ? <ResourcesTab key={vm.id} vm={vm} notify={notify} admin={admin} refresh={refresh} /> : tab === 'guest' ? <GuestToolsTab key={vm.id} vm={vm} notify={notify} admin={admin} refresh={refresh} />
        : tab === 'protect' ? <ProtectDrawerTab key={vm.id} vm={vm} notify={notify} admin={admin} refresh={refresh} /> : tab === 'power' ? <PowerTab key={vm.id} vm={vm} notify={notify} admin={admin} refresh={refresh} />
        : tab === 'security' ? <SecurityTab key={vm.id} vm={vm} notify={notify} admin={admin} refresh={refresh} /> : tab === 'advanced' ? <AdvancedTab key={vm.id} vm={vm} notify={notify} admin={admin} refresh={refresh} />
        : tab === 'logs' ? <Logs vm={vm} /> : <Events vm={vm} />}
    </Drawer>
  );
}
