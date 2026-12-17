// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Host hardware: where the disk goes, GPU passthrough, mediated devices, and what an Apple host can do. Everything that changes the
// host (bind or release a GPU, create or remove a mediated device, download the macOS restore image) asks for the thing's name typed
// again, and the page shows what the daemon reports before and after. Nothing here is invented: an empty list says so.
import { useState } from 'react';
import { Download, Plus, Trash2 } from 'lucide-react';
import { Button, Card, EmptyState, Field, KV, Meter, Pill, Sheet, Skeleton, api, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { useAct } from '../lib/act';
import { GenericTable, flatten, rowsOf } from '../lib/generic';
import {
  BIND_WARNING, IPSW_SIZE_WARNING, RELEASE_WARNING, capabilityOf, capabilityWord, fmtBytes, gpuBindBody, mdevBody, mdevBusy, mdevOf, mdevProblem, storageRows, typeLabel,
  uptimeWord, volumeTone, volumeUsedPercent, vramProblem,
  type IpswStatus, type MdevDraft, type MdevInventory, type Overview, type StorageReport,
} from '../lib/hostHw';
import { canChange, denied, useGate } from '../lib/gate';
import { RoleNote, TypedConfirm } from './hw';

type Row = Record<string, unknown>;
const str = (v: unknown): string => (typeof v === 'string' ? v : '');
const errText = (e: unknown): string => (e instanceof Error ? e.message : String(e));

// ---- Storage ----------------------------------------------------------------------------------------------------------------------

/** `GET /v1/host/storage`: the volume, then every machine, saved branch and the image cache by the space it holds. */
export function StorageView({ r }: { r: StorageReport }) {
  const pct = volumeUsedPercent(r.volume);
  const rows = storageRows(r);
  return (
    <>
      <Card title="Volume">
        <p className="fx-muted" style={{ marginTop: 0 }}>The disk that holds the node's state: <code className="fx-mono">{r.volume.path}</code></p>
        {pct == null ? <p className="fx-muted">The daemon could not read the size of this volume.</p> : (
          <>
            <Meter value={pct} tone={volumeTone(pct)} label="Disk used" />
            <p>{fmtBytes((r.volume.total_bytes ?? 0) - (r.volume.free_bytes ?? 0))} used of {fmtBytes(r.volume.total_bytes)} <span className="fx-muted">· {fmtBytes(r.volume.free_bytes)} free ({100 - pct}%)</span></p>
          </>
        )}
        <p className="fx-muted">Everything under the state folder: {fmtBytes(r.state_dir.allocated_bytes)}, in {r.state_dir.files.toLocaleString()} files.</p>
      </Card>
      <div className="fx-section">
        <Card title="What holds the space">
          {rows.length === 0 ? <EmptyState title="Nothing stored yet" body="No machine, saved branch or downloaded image takes space on this node." /> : (
            <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>Name</th><th>Kind</th><th>State</th><th>Allocated</th></tr></thead><tbody>
              {rows.map((x) => (
                <tr key={x.key}><td className="vm-name">{x.name}</td><td className="fx-muted">{x.kind}</td><td className="fx-muted">{x.status || '—'}</td><td className="fx-mono">{fmtBytes(x.bytes)}</td></tr>
              ))}
            </tbody></table></div>
          )}
          {r.note ? <p className="fx-muted">{r.note}</p> : null}
        </Card>
      </div>
    </>
  );
}

export function StorageTab() {
  const p = usePoll(() => api.get<StorageReport>('/v1/host/storage'), 15000);
  if (p.error && !p.data) return <Card title="Storage"><p className="fx-error" role="alert">Could not read storage: {p.error.message}</p><Button size="sm" onClick={() => void p.refresh()}>Retry</Button></Card>;
  if (!p.data) return <Skeleton h={160} />;
  return <StorageView r={p.data} />;
}

// ---- GPUs -------------------------------------------------------------------------------------------------------------------------

function Preflight({ data }: { data: unknown }) {
  const o = (data && typeof data === 'object' ? data : {}) as { error?: string; issues?: string[]; iommu_enabled?: boolean; vfio_pci_loaded?: boolean; gpu_count?: number };
  if (o.error) return <p className="fx-error" role="alert">Preflight failed: {o.error}</p>;
  return (
    <>
      <p><Pill tone={o.iommu_enabled ? 'ok' : 'bad'}>IOMMU {o.iommu_enabled ? 'on' : 'off'}</Pill> <Pill tone={o.vfio_pci_loaded ? 'ok' : 'bad'}>vfio-pci {o.vfio_pci_loaded ? 'loaded' : 'not loaded'}</Pill> <span className="fx-muted">{o.gpu_count ?? 0} GPU(s) seen</span></p>
      {o.issues?.length ? <ul>{o.issues.map((i) => <li key={i}>{i}</li>)}</ul> : <p className="fx-muted">The daemon sees no problem with this host.</p>}
    </>
  );
}

export function GpusTab({ notify }: { notify: Notify }) {
  const role = useGate();
  const gpus = usePoll(async () => rowsOf(await api.get<unknown>('/v1/host/gpus').catch(() => ({ items: [] })), 'items'), 8000);
  const health = usePoll(async () => rowsOf(await api.get<unknown>('/v1/host/gpus/health').catch(() => ({ items: [] })), 'items'), 15000);
  const { busy, run } = useAct(notify);
  const [act, setAct] = useState<{ gpu: Row; kind: 'bind' | 'release' } | null>(null);
  const [restore, setRestore] = useState(true);
  const [vram, setVram] = useState('');
  const [pre, setPre] = useState<unknown>(null);
  const rows = gpus.data ?? [];
  const allowed = canChange(role);
  const open = async (gpu: Row, kind: 'bind' | 'release') => {
    setAct({ gpu, kind });
    setPre(null);
    setVram('');
    if (kind === 'bind') setPre(await api.get<unknown>('/v1/host/gpus/preflight').catch((e: unknown) => ({ error: errText(e) })));
  };
  const bdf = str(act?.gpu.bdf);
  const go = async () => {
    if (!act) return;
    const ok = await run('gpu', async () => {
      if (act.kind === 'bind') await api.post('/v1/host/gpus/bind', gpuBindBody(bdf, vram));
      else await api.post('/v1/host/gpus/release', { bdf, restore_driver: restore });
    }, act.kind === 'bind' ? `${bdf} bound to vfio-pci` : `${bdf} released`, gpus.refresh);
    if (ok) setAct(null);
  };
  return (
    <>
      <Card title="GPUs for passthrough">
        <RoleNote allowed={allowed} />
        {gpus.loading && !rows.length ? <Skeleton h={100} /> : rows.length === 0 ? <EmptyState title="No GPUs found" body="Passthrough needs a GPU, an enabled IOMMU and a Linux host. Nothing here is hidden: this node reports none." /> : (
          <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>Device</th><th>Vendor</th><th>Driver</th><th>IOMMU group</th><th>State</th><th /></tr></thead><tbody>
            {rows.map((g) => {
              const id = str(g.bdf);
              const bound = g.group_bound_to_vfio === true;
              const why = denied(role) ?? (bound && g.group_held === true ? 'A machine holds this group' : !bound && g.iommu_group == null ? 'No IOMMU group: enable IOMMU in firmware and the kernel' : undefined);
              return (
                <tr key={id}>
                  <td className="fx-mono">{id}</td>
                  <td>{str(g.vendor) || '—'}</td>
                  <td className="fx-muted">{str(g.driver) || '—'}</td>
                  <td className="fx-muted">{g.iommu_group != null ? `${g.iommu_group} (${Array.isArray(g.iommu_members) ? g.iommu_members.length : 1})` : 'none'}</td>
                  <td>{g.group_held === true ? <Pill tone="warn">in use</Pill> : bound ? <Pill tone="ok">vfio ready</Pill> : <Pill tone="idle">host driver</Pill>}</td>
                  <td><span className="fx-row-actions"><Button size="sm" disabled={!!why} title={why} onClick={() => void open(g, bound ? 'release' : 'bind')}>{bound ? 'Release' : 'Bind to vfio'}</Button></span></td>
                </tr>
              );
            })}
          </tbody></table></div>
        )}
      </Card>
      <div className="fx-section"><Card title="Health"><GenericTable rows={health.data ?? []} empty="No GPU health data on this host." /></Card></div>
      <div className="fx-section"><MdevCard notify={notify} /></div>
      <TypedConfirm
        open={!!act}
        title={act?.kind === 'bind' ? 'Bind to vfio-pci' : 'Release GPU'}
        expect={bdf}
        verb={act?.kind === 'bind' ? 'Bind GPU' : 'Release GPU'}
        danger={act?.kind === 'bind'}
        busy={busy === 'gpu'}
        onConfirm={() => void go()}
        onClose={() => setAct(null)}
        preview={act?.kind === 'bind' ? (pre ? <Preflight data={pre} /> : <Skeleton h={40} />) : undefined}
      >
        {act?.kind === 'bind' ? (
          <>
            <p>Bind <b className="fx-mono">{bdf}</b>.</p>
            <p className="fx-muted">{BIND_WARNING}</p>
            <Field label="Video memory (GiB), optional" hint="Recorded for placement checks; sysfs cannot tell before the vendor driver loads.">{(id) => <input id={id} className="fx-input" inputMode="numeric" value={vram} onChange={(e) => setVram(e.target.value)} placeholder="24" />}</Field>
            {vramProblem(vram) ? <p className="fx-error" role="alert">{vramProblem(vram)}</p> : null}
          </>
        ) : (
          <>
            <p>Release <b className="fx-mono">{bdf}</b>.</p>
            <p className="fx-muted">{RELEASE_WARNING}</p>
            <label className="fx-check"><input type="checkbox" checked={restore} onChange={(e) => setRestore(e.target.checked)} /> Re-bind the previous host driver</label>
          </>
        )}
      </TypedConfirm>
    </>
  );
}

// ---- Mediated devices -------------------------------------------------------------------------------------------------------------

const NO_MDEV: MdevDraft = { parent: '', type: '', uuid: '' };

/** The view of a mediated-device inventory: parents with their types, the instances that exist, and the create and remove actions. */
export function MdevView({ inv, allowed, busy, onCreate, onRemove }: { inv: MdevInventory; allowed: boolean; busy: string; onCreate: () => void; onRemove: (uuid: string) => void }) {
  return (
    <Card title="Mediated devices" action={<Button size="sm" disabled={!allowed || inv.parents.length === 0} title={allowed ? inv.parents.length === 0 ? 'No device on this host can create one' : undefined : denied('read-only')} onClick={onCreate}><Plus size={14} /> New device</Button>}>
      <RoleNote allowed={allowed} />
      <p className="fx-muted" style={{ marginTop: 0 }}>A mediated device is a slice of one GPU (vGPU or MIG) that a single machine can hold.</p>
      {inv.parents.length === 0 && inv.instances.length === 0 ? <EmptyState title="No mediated devices" body="No device on this host offers vGPU or mediated-device types, and none has been created." /> : (
        <>
          {inv.instances.length ? (
            <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>UUID</th><th>Type</th><th>Parent</th><th>State</th><th /></tr></thead><tbody>
              {inv.instances.map((i) => {
                const b = mdevBusy(i);
                return (
                  <tr key={i.uuid}>
                    <td className="fx-mono">{i.uuid}</td><td>{i.type_id}</td><td className="fx-mono fx-muted">{i.parent}</td>
                    <td>{i.held ? <Pill tone="warn">open</Pill> : i.allocated ? <Pill tone="warn">in use</Pill> : <Pill tone="ok">free</Pill>}</td>
                    <td><span className="fx-row-actions"><Button size="sm" variant="ghost" aria-label={`Remove ${i.uuid}`} disabled={!allowed || !!b} title={denied(allowed ? 'admin' : 'read-only') ?? b ?? undefined} busy={busy === i.uuid} onClick={() => onRemove(i.uuid)}><Trash2 size={14} /></Button></span></td>
                  </tr>
                );
              })}
            </tbody></table></div>
          ) : <p className="fx-muted">No device created yet.</p>}
          {inv.parents.map((p) => (
            <details key={p.parent}><summary>{p.parent}{p.pci ? ' (PCI)' : ''} · {p.types.length} type(s)</summary>
              <ul>{p.types.map((t) => <li key={t.id}><code className="fx-mono">{t.id}</code> {typeLabel(t)}</li>)}</ul>
            </details>
          ))}
        </>
      )}
    </Card>
  );
}

export function MdevCard({ notify }: { notify: Notify }) {
  const role = useGate();
  const p = usePoll(() => api.get<unknown>('/v1/host/mdev'), 15000);
  const { busy, run } = useAct(notify);
  const [draft, setDraft] = useState<MdevDraft | null>(null);
  const [del, setDel] = useState<string | null>(null);
  if (p.error && !p.data) return <Card title="Mediated devices"><p className="fx-error" role="alert">Could not read mediated devices: {p.error.message}</p></Card>;
  if (!p.data) return <Skeleton h={100} />;
  const inv = mdevOf(p.data);
  const problem = draft ? mdevProblem(draft, inv) : '';
  const parent = draft ? inv.parents.find((x) => x.parent === draft.parent) : undefined;
  return (
    <>
      <MdevView inv={inv} allowed={canChange(role)} busy={busy} onCreate={() => setDraft(NO_MDEV)} onRemove={setDel} />
      <Sheet open={!!draft} title="New mediated device" onClose={() => setDraft(null)}>
        {draft ? (
          <>
            <Field label="Created by">{(id) => <select id={id} className="fx-input" value={draft.parent} onChange={(e) => setDraft({ ...draft, parent: e.target.value, type: '' })}><option value="">Choose a device</option>{inv.parents.map((x) => <option key={x.parent} value={x.parent}>{x.parent}</option>)}</select>}</Field>
            <Field label="Type">{(id) => <select id={id} className="fx-input" value={draft.type} disabled={!parent} onChange={(e) => setDraft({ ...draft, type: e.target.value })}><option value="">Choose a type</option>{(parent?.types ?? []).map((t) => <option key={t.id} value={t.id} disabled={t.available_instances < 1}>{typeLabel(t)}</option>)}</select>}</Field>
            <Field label="UUID, optional" hint="Leave empty to let the daemon choose. Asking again with the same UUID is safe.">{(id) => <input id={id} className="fx-input fx-mono" value={draft.uuid} onChange={(e) => setDraft({ ...draft, uuid: e.target.value })} />}</Field>
            {draft.parent && draft.type && problem ? <p className="fx-error" role="alert">{problem}</p> : null}
            <div className="fx-actions"><Button variant="primary" busy={busy === 'create'} disabled={!!problem} onClick={async () => {
              if (await run('create', () => api.post('/v1/host/mdev', mdevBody(draft)), 'Device created', p.refresh)) setDraft(null);
            }}>Create</Button><Button onClick={() => setDraft(null)}>Cancel</Button></div>
          </>
        ) : null}
      </Sheet>
      <TypedConfirm open={!!del} title="Remove mediated device" expect={del ?? ''} verb="Remove device" busy={busy === del} onClose={() => setDel(null)} onConfirm={async () => {
        if (del && (await run(del, () => api.del(`/v1/host/mdev/${encodeURIComponent(del)}`), 'Device removed', p.refresh))) setDel(null);
      }}>
        <p>Remove <b className="fx-mono">{del}</b>? A machine that lists it, or a process that has it open, blocks this; the daemon says which.</p>
      </TypedConfirm>
    </>
  );
}

// ---- Apple host -------------------------------------------------------------------------------------------------------------------

export function CapabilityTable({ data }: { data: unknown }) {
  const c = capabilityOf(data);
  if (c.items.length === 0) return <p className="fx-muted">This host reports no capability table.</p>;
  return (
    <>
      <p className="fx-muted" style={{ marginTop: 0 }}>{c.os_version ? `macOS ${c.os_version}` : 'macOS version not read'}{c.probed ? '' : ' · the host has not been probed yet, so "available" is unknown'}</p>
      <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>Feature</th><th>Here</th><th>Why</th></tr></thead><tbody>
        {c.items.map((i) => { const w = capabilityWord(i); return <tr key={i.feature}><td className="vm-name">{i.feature}</td><td><Pill tone={w.tone}>{w.text}</Pill></td><td className="fx-muted">{i.reason ?? i.note}</td></tr>; })}
      </tbody></table></div>
    </>
  );
}

function IpswCard({ notify }: { notify: Notify }) {
  const role = useGate();
  const p = usePoll(() => api.get<IpswStatus>('/v1/host/apple/ipsw'), 60000);
  const { busy, run } = useAct(notify);
  const [ask, setAsk] = useState(false);
  const d = p.data;
  return (
    <Card title="macOS restore image">
      <RoleNote allowed={canChange(role)} />
      {p.error && !d ? <p className="fx-error" role="alert">{p.error.message}</p> : !d ? <Skeleton h={80} /> : (
        <>
          <KV rows={[['Latest', `macOS ${d.os_version} (${d.build_version})`], ['Supported on this Mac', d.supported ? 'yes' : 'no'], ['Needs', `${d.min_cpus ?? '—'} CPUs, ${fmtBytes(d.min_memory_bytes ?? null)} memory`], ['In the cache', d.downloaded ? <code key="p" className="fx-mono">{d.path}</code> : 'not downloaded']]} />
          <p><Button size="sm" disabled={!canChange(role) || d.downloaded || !d.supported} title={denied(role) ?? (d.downloaded ? 'Already in the cache' : !d.supported ? 'This Mac cannot run that release' : undefined)} onClick={() => setAsk(true)}><Download size={14} /> Download</Button></p>
        </>
      )}
      <TypedConfirm open={ask} title="Download the macOS restore image" expect={d?.build_version ?? ''} verb="Download" danger={false} busy={busy === 'ipsw'} onClose={() => setAsk(false)} onConfirm={async () => {
        if (await run('ipsw', () => api.post('/v1/host/apple/ipsw'), 'The restore image is in the cache', p.refresh)) setAsk(false);
      }}>
        <p>Download macOS {d?.os_version} (build <b className="fx-mono">{d?.build_version}</b>).</p>
        <p className="fx-muted">{IPSW_SIZE_WARNING} The request stays open until the download ends, so keep this tab open.</p>
      </TypedConfirm>
    </Card>
  );
}

export function OverviewCard() {
  const p = usePoll(() => api.get<Overview>('/v1/host/overview'), 10000);
  if (p.error && !p.data) return <Card title="This host"><p className="fx-muted">{p.error.message}</p></Card>;
  const o = p.data;
  if (!o) return <Skeleton h={120} />;
  const h = o.host ?? {};
  return (
    <Card title="This host">
      <KV rows={[
        ['Daemon', `${o.daemon.version}, up ${uptimeWord(o.daemon.uptime_seconds)}`],
        ['macOS', h.os_version ?? '—'],
        ['CPUs', h.cpu_count ?? '—'],
        ['Memory', h.memory_total_mib != null ? `${fmtBytes((h.memory_available_mib ?? 0) * 1048576)} free of ${fmtBytes(h.memory_total_mib * 1048576)}${h.memory_pressure ? ` · ${h.memory_pressure}` : ''}` : '—'],
        ['Machines', `${o.vms.total} · ${Object.entries(o.vms.by_status).map(([k, v]) => `${v} ${k}`).join(', ') || 'none'}`],
        ['Saved branches', o.branches],
        ['Nested virtualization', h.nested_virtualization == null ? '—' : h.nested_virtualization ? 'yes' : 'no'],
        ['Helpers', Object.entries(o.helpers ?? {}).map(([k, v]) => `${k} ${v ? 'ok' : 'missing'}`).join(' · ')],
      ]} />
      {o.usage?.length ? <div className="fx-section"><GenericTable rows={o.usage.map((u) => ({ machine: u.name, state: u.status, cpu_seconds: Math.round(u.cpu_seconds_total), memory: fmtBytes(u.rss_bytes) })) as Row[]} empty="" /></div> : null}
    </Card>
  );
}

export function AppleTab({ notify }: { notify: Notify }) {
  const caps = usePoll(() => api.get<unknown>('/v1/host/apple/capabilities'), 60000);
  const apple = usePoll(() => api.get<unknown>('/v1/host/apple').catch(() => null), 60000);
  return (
    <div className="fx-grid cols-2">
      <OverviewCard />
      <IpswCard notify={notify} />
      <Card title="What this Mac can do">{caps.error && !caps.data ? <p className="fx-muted">{caps.error.message}</p> : !caps.data ? <Skeleton h={120} /> : <CapabilityTable data={caps.data} />}</Card>
      <Card title="Runner probe">{flatten(apple.data).length ? <KV rows={flatten(apple.data)} /> : <p className="fx-muted">The runner did not answer.</p>}</Card>
    </div>
  );
}
