// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Machine drawer, Network tab: published ports (host forwards), a network card added or removed while the machine runs, and a host
// folder shared into a running guest. Outbound rules and traffic are in the cards above this one.
import { useState } from 'react';
import { Plus, Trash2 } from 'lucide-react';
import { Card, Field, Hint, Segmented, api, type Vm } from '@fluxvm/ui-core';
import { type Forward, type ForwardDraft, absPathProblem, bridgeProblem, draftsOf, forwardsBody, forwardsProblem, macProblem } from '../lib/machineTools';
import { AdminButton, Confirm, ErrLine, RoleNote, useTool } from './ToolKit';
import type { ToolProps } from './MachinePower';

function Forwards({ vm, notify, admin, refresh }: ToolProps) {
  const t = useTool(notify);
  const net = vm.request?.network as { mode?: string; forwards?: Forward[] } | undefined;
  const [rows, setRows] = useState<ForwardDraft[]>(() => draftsOf(net?.forwards ?? []));
  const user = vm.backend === 'qemu' && (net?.mode === 'user' || net?.mode === undefined);
  const problem = forwardsProblem(rows);
  const set = (i: number, p: Partial<ForwardDraft>) => setRows(rows.map((r, j) => (j === i ? { ...r, ...p } : r)));
  return (
    <Card title="Published ports" action={<Hint text="With user-mode (NAT) networking nothing outside can reach the guest until a host port is forwarded to a guest port. Applying replaces the whole list; on a running machine it takes effect at once." label="What is a forward?" />}>
      {!user ? <p className="fx-muted">Forwards exist only for a QEMU machine on user-mode networking. This one is {vm.backend === 'qemu' ? `on ${net?.mode ?? 'another'} networking` : `a ${vm.backend} machine`}.</p> : (
        <>
          {rows.length === 0 ? <p className="fx-muted">No ports are published. Add one to reach a service inside the guest.</p> : null}
          {rows.map((r, i) => (
            <div key={i} className="fx-actions" style={{ alignItems: 'flex-end', marginBottom: 8 }}>
              <Field label={i === 0 ? 'Host port' : 'Host port '}>{(id) => <input id={id} className="fx-input" style={{ width: 96 }} inputMode="numeric" value={r.host} onChange={(e) => set(i, { host: e.target.value.replace(/\D/g, '') })} aria-label={`Host port, row ${i + 1}`} />}</Field>
              <Field label="Guest port">{(id) => <input id={id} className="fx-input" style={{ width: 96 }} inputMode="numeric" value={r.guest} onChange={(e) => set(i, { guest: e.target.value.replace(/\D/g, '') })} aria-label={`Guest port, row ${i + 1}`} />}</Field>
              <Segmented label={`Protocol, row ${i + 1}`} value={r.protocol} onChange={(protocol) => set(i, { protocol })} options={[{ value: 'tcp', label: 'TCP' }, { value: 'udp', label: 'UDP' }]} />
              <label className="fx-check"><input type="checkbox" checked={r.localOnly} onChange={(e) => set(i, { localOnly: e.target.checked })} /> This host only</label>
              <AdminButton admin={admin} size="sm" variant="ghost" aria-label={`Remove forward ${r.host}`} onClick={() => setRows(rows.filter((_, j) => j !== i))}><Trash2 size={14} /></AdminButton>
            </div>
          ))}
          {problem ? <p className="fx-error" role="alert">{problem}</p> : null}
          <div className="fx-actions">
            <AdminButton admin={admin} onClick={() => setRows([...rows, { host: '', guest: '', protocol: 'tcp', localOnly: false }])}><Plus size={14} />Add a port</AdminButton>
            <AdminButton admin={admin} variant="primary" busy={t.busy === 'fwd'} disabled={!!problem} why={problem} onClick={() => t.run('fwd', async () => { const r = await api.put<{ applied_live?: boolean }>(`/v1/vms/${vm.id}/network/forwards`, forwardsBody(rows)); notify(r?.applied_live === false ? 'Saved: they apply at the next start' : 'Ports published'); await refresh(); })}>Apply</AdminButton>
          </div>
          <ErrLine text={t.err} />
        </>
      )}
    </Card>
  );
}

function NicCard({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const [bridge, setBridge] = useState('');
  const [mac, setMac] = useState('');
  const [rm, setRm] = useState<{ by: 'mac' | 'tap'; value: string }>({ by: 'mac', value: '' });
  const [confirm, setConfirm] = useState(false);
  const qemu = vm.backend === 'qemu';
  const why = qemu ? '' : 'Network cards can be added live to a QEMU machine only.';
  const bp = bridge ? bridgeProblem(bridge) : 'Name a host bridge, for example br0.';
  const mp = macProblem(mac);
  const rp = rm.by === 'mac' ? (rm.value.trim() && !macProblem(rm.value) ? '' : 'Enter the card\'s MAC address.') : rm.value.trim() ? '' : 'Enter the tap device name.';
  return (
    <Card title="Network cards" action={<Hint text="Adds a card attached to a host bridge, or removes one, without restarting the guest. The guest sees it as a PCI hotplug." label="What is NIC hotplug?" />}>
      <div className="fx-grid cols-2">
        <Field label="Host bridge">{(i) => <input id={i} className="fx-input fx-mono" value={bridge} onChange={(e) => setBridge(e.target.value)} placeholder="br0" />}</Field>
        <Field label="MAC address" hint="Optional: leave empty to generate one.">{(i) => <input id={i} className="fx-input fx-mono" value={mac} onChange={(e) => setMac(e.target.value)} placeholder="52:54:00:12:34:56" />}</Field>
      </div>
      {bridge && (bp || mp) ? <p className="fx-error" role="alert">{bp || mp}</p> : null}
      <AdminButton admin={admin} busy={t.busy === 'nic'} disabled={!qemu || !!bp || !!mp} why={why || bp || mp} onClick={() => t.run('nic', () => api.post(`/v1/vms/${vm.id}/hotplug/nic`, { bridge: bridge.trim(), ...(mac.trim() ? { mac: mac.trim() } : {}) }), 'Network card added', async () => setBridge(''))}>Add a card</AdminButton>
      <h3 className="fx-subhead">Remove a card</h3>
      <div className="fx-actions" style={{ alignItems: 'flex-end' }}>
        <Segmented label="Identify the card by" value={rm.by} onChange={(by) => setRm({ by, value: '' })} options={[{ value: 'mac', label: 'MAC address' }, { value: 'tap', label: 'Tap device' }]} />
        <Field label={rm.by === 'mac' ? 'MAC address' : 'Tap device'}>{(i) => <input id={i} className="fx-input fx-mono" value={rm.value} onChange={(e) => setRm({ ...rm, value: e.target.value })} />}</Field>
        <AdminButton admin={admin} variant="danger" disabled={!qemu || !!rp} why={why || rp} onClick={() => { t.clear(); setConfirm(true); }}>Remove</AdminButton>
      </div>
      <ErrLine text={confirm ? '' : t.err} />
      <Confirm open={confirm} title="Remove a network card" verb="Remove card" danger busy={t.busy === 'unplug'} error={t.err} onClose={() => setConfirm(false)} onConfirm={() => t.run('unplug', () => api.post(`/v1/vms/${vm.id}/hotplug/nic/unplug`, rm.by === 'mac' ? { mac: rm.value.trim() } : { tap: rm.value.trim() }), 'Network card removed', async () => { setConfirm(false); setRm({ ...rm, value: '' }); })}>
        <p>Remove the card <b className="fx-mono">{rm.value}</b> from <b>{vm.name}</b>? Connections through it drop at once. If it is the only card the guest loses its network.</p>
      </Confirm>
    </Card>
  );
}

function ShareCard({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const [path, setPath] = useState('');
  const [ro, setRo] = useState(true);
  const [tag, setTag] = useState('');
  const ok = vm.status === 'running' && (vm.backend === 'qemu' || vm.backend === 'cloud-hypervisor');
  const p = path ? absPathProblem(path) : 'Enter the folder on the host.';
  return (
    <Card title="Share a host folder" action={<Hint text="Exposes a directory of this host inside the running guest (virtio-fs). The guest mounts it by the tag shown afterwards. Anything the guest writes there lands on the host unless the share is read-only." label="What does sharing do?" />}>
      <Field label="Folder on the host">{(i) => <input id={i} className="fx-input fx-mono" value={path} onChange={(e) => setPath(e.target.value)} placeholder="/srv/data" />}</Field>
      <label className="fx-check"><input type="checkbox" checked={ro} onChange={(e) => setRo(e.target.checked)} /> Read-only for the guest</label>
      {path && p ? <p className="fx-error" role="alert">{p}</p> : null}
      <AdminButton admin={admin} busy={t.busy === 'share'} disabled={!ok || !!p} why={!ok ? 'The machine must be running on QEMU or Cloud Hypervisor.' : p} onClick={() => t.run('share', async () => { const r = await api.post<{ tag: string }>(`/v1/vms/${vm.id}/hotplug/share`, { host_path: path.trim(), read_only: ro }); setTag(r.tag); })}>Share</AdminButton>
      <ErrLine text={t.err} />
      {tag ? <p role="status">Shared. In the guest: <code className="fx-mono">mount -t virtiofs {tag} /mnt/share</code></p> : null}
    </Card>
  );
}

export function NetDevices(p: ToolProps) {
  return (
    <>
      <RoleNote admin={p.admin} />
      <Forwards {...p} />
      <NicCard {...p} />
      <ShareCard {...p} />
    </>
  );
}
