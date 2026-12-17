// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Machine drawer, "Resources": live CPU and memory resize, the memory balloon, host limits and pinning, what the host really gives
// the machine (NUMA, pressure, memory use, instance type), disk speed limits and CD-ROM eject.
import { useState } from 'react';
import { Disc3 } from 'lucide-react';
import { Card, Field, Hint, KV, Meter, Pill, api, fmtMiB, usePoll, type Vm } from '@fluxvm/ui-core';
import { rowsOf } from '../lib/generic';
import { type LimitsDraft, type MemReport, type ThrottleDraft, EMPTY_LIMITS, EMPTY_THROTTLE, balloonProblem, hotplugCpuProblem, hotplugMemProblem, kib, limitsBody, limitsProblem, throttleBody, throttleProblem } from '../lib/machineTools';
import { AdminButton, ErrLine, RoleNote, useTool } from './ToolKit';
import type { ToolProps } from './MachinePower';

const live = (vm: Vm) => vm.status === 'running';
const hotplugBackend = (vm: Vm) => vm.backend === 'qemu' || vm.backend === 'cloud-hypervisor';

function Hotplug({ vm, notify, admin, refresh }: ToolProps) {
  const t = useTool(notify);
  const [cpu, setCpu] = useState('1');
  const [mem, setMem] = useState('512');
  const cur = vm.request?.vcpus ?? 1;
  const off = !live(vm) || !hotplugBackend(vm);
  const why = !live(vm) ? 'The machine must be running.' : 'Live resize needs a QEMU or Cloud Hypervisor machine.';
  const cp = hotplugCpuProblem(cpu, cur);
  const mp = hotplugMemProblem(mem);
  return (
    <Card title="Add CPU and memory while it runs" action={<Hint text="Hotplug adds capacity to a running guest without a reboot. It can only grow: to shrink, stop the machine and change its size. The guest brings the new CPUs and memory online itself." label="What is hotplug?" />}>
      <KV rows={[['Now', `${cur} vCPU · ${fmtMiB(vm.request?.memory_mib ?? 0)}`]]} />
      <div className="fx-grid cols-2" style={{ marginTop: 12 }}>
        <div>
          <Field label="Add vCPUs">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={cpu} onChange={(e) => setCpu(e.target.value)} />}</Field>
          {cp ? <p className="fx-error" role="alert">{cp}</p> : null}
          <AdminButton admin={admin} busy={t.busy === 'cpu'} disabled={off || !!cp} why={off ? why : cp} onClick={() => t.run('cpu', async () => { const r = await api.post<{ vcpus: number }>(`/v1/vms/${vm.id}/hotplug/cpu`, { add_vcpus: Number(cpu) }); notify(`${vm.name} now has ${r.vcpus} vCPUs`); await refresh(); })}>Add vCPUs</AdminButton>
        </div>
        <div>
          <Field label="Add memory (MiB)">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={mem} onChange={(e) => setMem(e.target.value)} />}</Field>
          {mp ? <p className="fx-error" role="alert">{mp}</p> : null}
          <AdminButton admin={admin} busy={t.busy === 'mem'} disabled={off || !!mp} why={off ? why : mp} onClick={() => t.run('mem', async () => { const r = await api.post<{ memory_mib: number }>(`/v1/vms/${vm.id}/hotplug/memory`, { add_memory_mib: Number(mem) }); notify(`${vm.name} now has ${fmtMiB(r.memory_mib)}`); await refresh(); })}>Add memory</AdminButton>
        </div>
      </div>
      <ErrLine text={t.err} />
    </Card>
  );
}

function Balloon({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const st = usePoll(async () => (live(vm) ? ((await api.get<MemReport['balloon']>(`/v1/vms/${vm.id}/balloon`).catch(() => null)) ?? null) : null), 5000, [vm.id, vm.status]);
  const rep = usePoll(async () => (live(vm) ? await api.get<MemReport>(`/v1/vms/${vm.id}/memory`).catch(() => null) : null), 8000, [vm.id, vm.status]);
  const [mib, setMib] = useState('');
  const configured = vm.request?.memory_mib ?? 0;
  const p = mib === '' ? '' : balloonProblem(mib, configured);
  const b = st.data;
  const r = rep.data;
  return (
    <Card title="Memory balloon" action={<Hint text="The balloon takes memory back from the guest so the host can use it elsewhere. The guest's driver inflates it gradually, so Reached trails Requested. Set 0 to give it all back." label="What is the balloon?" />}>
      {!live(vm) ? <p className="fx-muted">Start the machine to see its memory use and balloon.</p> : !b ? <p className="fx-muted">{st.loading ? 'Loading…' : 'This machine has no balloon device, so memory cannot be taken back while it runs.'}</p> : (
        <>
          <KV rows={[['Configured', fmtMiB(b.memory_mib)], ['Requested to take back', fmtMiB(b.target_mib)], ['Reached so far', fmtMiB(b.actual_mib)]]} />
          <Meter value={b.memory_mib ? (b.actual_mib / b.memory_mib) * 100 : 0} label="Balloon size as a share of the machine's memory" tone="info" />
        </>
      )}
      {r?.usage ? <KV rows={[['Host RSS of the VM process', kib(r.usage.rss_kib)], ['Proportional (PSS)', kib(r.usage.pss_kib)], ['Private / shared', `${kib(r.usage.private_kib)} / ${kib(r.usage.shared_kib)}`], ['Swapped out', kib(r.usage.swap_kib)], ...(r.guest?.total_mib != null ? [['Guest reports (free of total)', `${fmtMiB(r.guest.free_mib ?? 0)} of ${fmtMiB(r.guest.total_mib)}`] as [string, string]] : [])]} /> : null}
      <Field label="Take back (MiB)" hint="0 returns everything to the guest.">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={mib} onChange={(e) => setMib(e.target.value.replace(/\D/g, ''))} disabled={!b} />}</Field>
      {p ? <p className="fx-error" role="alert">{p}</p> : null}
      <AdminButton admin={admin} busy={t.busy === 'balloon'} disabled={!b || mib === '' || !!p} why={!b ? 'The machine has no balloon.' : p || 'Enter an amount.'} onClick={() => t.run('balloon', () => api.post(`/v1/vms/${vm.id}/balloon`, { balloon_mib: Number(mib) }), 'Balloon target set', async () => { await Promise.all([st.refresh(), rep.refresh()]); })}>Set target</AdminButton>
      <ErrLine text={t.err} />
    </Card>
  );
}

function Limits({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const [d, setD] = useState<LimitsDraft>(EMPTY_LIMITS);
  const cpus = usePoll(async () => ((await api.get<{ cpus: number[] }>(`/v1/vms/${vm.id}/cpuset`).catch(() => null))?.cpus ?? null), 10000, [vm.id]);
  const problem = limitsProblem(d);
  const up = (k: keyof LimitsDraft) => (e: React.ChangeEvent<HTMLInputElement>) => setD({ ...d, [k]: e.target.value });
  return (
    <Card title="Host limits and CPU pinning" action={<Hint text="These are cgroup limits on the machine's process on the host, not the size the guest sees. Leave a field empty to keep it as it is." label="What are host limits?" />}>
      <KV rows={[['Pinned to host CPUs', cpus.data == null ? <span className="fx-muted">not readable on this host</span> : cpus.data.length ? <span className="fx-mono">{cpus.data.join(', ')}</span> : 'none (it may use any CPU)']]} />
      <div className="fx-grid cols-2" style={{ marginTop: 12 }}>
        <Field label="CPU quota (% of one core)" hint="100 is one core, 200 is two.">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.cpu} onChange={up('cpu')} />}</Field>
        <Field label="Memory limit (MiB)">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.mem} onChange={up('mem')} />}</Field>
        <Field label="Disk I/O weight" hint="1 to 10000; the default is 100.">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.io} onChange={up('io')} />}</Field>
        <Field label="Process limit">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.pids} onChange={up('pids')} />}</Field>
      </div>
      <Field label="Pin to host CPUs" hint="A list such as 0-3,6.">{(i) => <input id={i} className="fx-input fx-mono" value={d.cpuset} onChange={up('cpuset')} />}</Field>
      {Object.values(d).some((v) => v.trim()) && problem ? <p className="fx-error" role="alert">{problem}</p> : null}
      <AdminButton admin={admin} variant="primary" busy={t.busy === 'limits'} disabled={!!problem} why={problem} onClick={() => t.run('limits', () => api.post(`/v1/vms/${vm.id}/resources`, limitsBody(d)), 'Limits applied', async () => { setD(EMPTY_LIMITS); await cpus.refresh(); })}>Apply</AdminButton>
      <ErrLine text={t.err} />
    </Card>
  );
}

const named = (v: unknown): string => (v && typeof v === 'object' && 'name' in v ? `${String((v as { name: unknown }).name)}${'version' in v ? ` v${String((v as { version: unknown }).version)}` : ''}` : 'none');
const pressureRow = (name: string, r?: { avg10: number; avg60: number; avg300: number } | null): [string, string] => [name, r ? `${r.avg10.toFixed(1)}% · ${r.avg60.toFixed(1)}% · ${r.avg300.toFixed(1)}%` : 'not reported'];

function Placement({ vm }: { vm: Vm }) {
  const on = live(vm);
  const pr = usePoll(async () => (on ? await api.get<Record<string, { avg10: number; avg60: number; avg300: number } | null>>(`/v1/vms/${vm.id}/pressure`).catch(() => null) : null), 8000, [vm.id, vm.status]);
  const numa = usePoll(async () => (on ? await api.get<{ nodes: { host_node: number; vcpus: number[]; memory_mib: number }[]; vcpus: { vcpu: number; host_node: number; host_cpus: number[] }[] }>(`/v1/vms/${vm.id}/numa`).catch(() => null) : null), 15000, [vm.id, vm.status]);
  const it = usePoll(async () => await api.get<Record<string, unknown>>(`/v1/vms/${vm.id}/instancetype`).catch(() => null), 30000, [vm.id]);
  return (
    <Card title="What the host gives it" action={<Hint text="Pressure is the share of time work waited for a CPU, memory or the disk (the Linux PSI numbers); the three figures are the last 10 seconds, 1 minute and 5 minutes. Needs a Linux host." label="What is pressure?" />}>
      {!on ? <p className="fx-muted">Start the machine to read its pressure and NUMA placement.</p> : (
        <>
          <h3 className="fx-subhead">Pressure (10 s · 1 min · 5 min)</h3>
          {pr.data ? <KV rows={[pressureRow('CPU waiting', pr.data.cpu_some), pressureRow('Memory waiting', pr.data.memory_some), pressureRow('Memory stalled', pr.data.memory_full), pressureRow('Disk waiting', pr.data.io_some), pressureRow('Disk stalled', pr.data.io_full)]} /> : <p className="fx-muted">{pr.loading ? 'Loading…' : 'Pressure is only read on a Linux host with cgroup v2.'}</p>}
          <h3 className="fx-subhead">NUMA placement</h3>
          {numa.data?.nodes?.length ? (
            <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>Host node</th><th>Guest vCPUs</th><th>Memory</th></tr></thead><tbody>{numa.data.nodes.map((n) => <tr key={n.host_node}><td>{n.host_node}</td><td className="fx-mono">{n.vcpus.join(', ')}</td><td>{fmtMiB(n.memory_mib)}</td></tr>)}</tbody></table></div>
          ) : <p className="fx-muted">{numa.loading ? 'Loading…' : 'Not pinned to NUMA nodes. This is normal on a host with one node.'}</p>}
        </>
      )}
      <h3 className="fx-subhead">Instance type</h3>
      {it.data ? <KV rows={[['Resolved', it.data.resolved_at ? new Date(String(it.data.resolved_at)).toLocaleString() : '—'], ['Instance type', named(it.data.instancetype)], ['Preference', named(it.data.preference)], ['Applied', Array.isArray(it.data.applied) && it.data.applied.length ? it.data.applied.join(', ') : 'nothing'], ['Left as asked', Array.isArray(it.data.skipped) && it.data.skipped.length ? (it.data.skipped as { field: string; reason: string }[]).map((x) => `${x.field}: ${x.reason}`).join('; ') : 'none']]} /> : <p className="fx-muted">{it.loading ? 'Loading…' : 'This machine was not created from an instance type or preference, so there is nothing to show.'}</p>}
    </Card>
  );
}

interface DiskRow { name: string; size_gib?: number }
function DiskSpeed({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const disks = usePoll(async () => rowsOf(await api.get<unknown>(`/v1/vms/${vm.id}/disks`), 'disks') as unknown as DiskRow[], 15000, [vm.id]);
  const [sel, setSel] = useState('');
  const [d, setD] = useState<ThrottleDraft>(EMPTY_THROTTLE);
  const list = disks.data ?? [];
  const name = sel || list[0]?.name || '';
  const problem = throttleProblem(d);
  const up = (k: keyof ThrottleDraft) => (e: React.ChangeEvent<HTMLInputElement>) => setD({ ...d, [k]: e.target.value.replace(/\D/g, '') });
  return (
    <Card title="Disk speed limit" action={<Hint text="Caps a disk's operations per second and throughput so one noisy machine cannot starve the others. A burst allowance lets it exceed the cap briefly. Leave everything empty and apply to remove the limit." label="What is a disk limit?" />}>
      {list.length === 0 ? <p className="fx-muted">{disks.loading ? 'Loading…' : 'No disks reported.'}</p> : (
        <>
          <Field label="Disk">{(i) => <select id={i} className="fx-input" value={name} onChange={(e) => { setSel(e.target.value); setD(EMPTY_THROTTLE); }}>{list.map((x) => <option key={x.name} value={x.name}>{x.name}</option>)}</select>}</Field>
          <div className="fx-grid cols-2">
            <Field label="Operations per second">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.iops} onChange={up('iops')} />}</Field>
            <Field label="Throughput (MiB/s)">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.bps} onChange={up('bps')} />}</Field>
            <Field label="Burst operations per second">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.iopsMax} onChange={up('iopsMax')} />}</Field>
            <Field label="Burst throughput (MiB/s)">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.bpsMax} onChange={up('bpsMax')} />}</Field>
          </div>
          <Field label="Burst lasts (seconds)">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.burst} onChange={up('burst')} />}</Field>
          {problem ? <p className="fx-error" role="alert">{problem}</p> : null}
          <AdminButton admin={admin} variant="primary" busy={t.busy === 'thr'} disabled={!!problem || !name} why={problem} onClick={() => t.run('thr', () => api.put(`/v1/vms/${vm.id}/disks/${encodeURIComponent(name)}/throttle`, throttleBody(d)), Object.keys(throttleBody(d).throttle ?? {}).length ? `Limit set on ${name}` : `Limit removed from ${name}`)}>{Object.values(d).some((v) => v) ? 'Set limit' : 'Remove limit'}</AdminButton>
          <ErrLine text={t.err} />
        </>
      )}
    </Card>
  );
}

function Cdroms({ vm, notify, admin, refresh }: ToolProps) {
  const t = useTool(notify);
  const cds = ((vm.request as { cdroms?: { name: string; path?: string }[] } | undefined)?.cdroms ?? []);
  if (!cds.length) return null;
  return (
    <Card title="CD-ROMs">
      <ul className="fx-feed">
        {cds.map((c) => (
          <li key={c.name}><Disc3 size={14} /><b>{c.name}</b><span className="fx-mono fx-muted">{c.path || 'empty'}</span>
            <AdminButton admin={admin} size="sm" busy={t.busy === c.name} disabled={!c.path} why="Nothing is inserted." onClick={() => t.run(c.name, () => api.post(`/v1/vms/${vm.id}/cdroms/${encodeURIComponent(c.name)}/eject`), `${c.name} ejected`, async () => { await refresh(); })}>Eject</AdminButton></li>
        ))}
      </ul>
      <ErrLine text={t.err} />
    </Card>
  );
}

export function ResourcesTab(p: ToolProps) {
  return (
    <div className="fx-grid">
      <RoleNote admin={p.admin} />
      <Hotplug {...p} />
      <Balloon {...p} />
      <Limits {...p} />
      <Placement vm={p.vm} />
      <DiskSpeed {...p} />
      <Cdroms {...p} />
      <p className="fx-muted"><Pill tone="info" dot={false} raw>Disks</Pill> Add, grow and delete disks on the <a href={`#/machines/${p.vm.id}`}>full machine page</a>, Storage tab.</p>
    </div>
  );
}
