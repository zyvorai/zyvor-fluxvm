// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useState } from 'react';
import { Plus, Trash2 } from 'lucide-react';
import { Button, Card, EmptyState, Field, Hero, Pill, Sheet, Skeleton, Tabs, api, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { useAct } from '../lib/act';
import { fluxctlFor } from '../lib/images';
import { rowsOf } from '../lib/generic';
import { useRole } from '../lib/role';
import { useSizeLimits } from '../lib/sizeLimits';
import {
  DISK_BUSES, changeError, draftFrom, emptyPrefDraft, emptyTypeDraft, limitsWords, memoryWords, prefBody, prefDraftFrom, prefProblems, prefWords, refOf, sizeWords, typeBody, typeProblems,
  type InstanceType, type PrefDraft, type Preference, type TypeDraft,
} from '../lib/instancetypes';
import { CopyCmd } from './Images';

type Tab = 'sizes' | 'defaults';
const noop = () => undefined;

/** Typed confirmation: removing a class removes every stored version, so the name must be typed. */
export function TypedConfirm({ what, detail, busy, error, onConfirm, onClose }: { what: string | null; detail: string; busy: boolean; error?: string; onConfirm: () => void; onClose: () => void }) {
  const [typed, setTyped] = useState('');
  return (
    <Sheet open={!!what} title={`Delete ${what ?? ''}`} onClose={() => (setTyped(''), onClose())}>
      <p>{detail}</p>
      <Field label={`Type ${what ?? ''} to confirm`}>{(id) => <input id={id} className="fx-input fx-mono" value={typed} autoComplete="off" onChange={(e) => setTyped(e.target.value)} />}</Field>
      {error ? <p className="fx-error" role="alert">{error}</p> : null}
      <div className="fx-actions"><Button variant="danger" busy={busy} disabled={typed !== what} onClick={onConfirm}>Delete</Button><Button onClick={() => (setTyped(''), onClose())}>Cancel</Button></div>
    </Sheet>
  );
}

const Num = ({ label, hint, value, set, error, id }: { label: string; hint?: string; value: string; set: (v: string) => void; error?: string; id?: string }) => (
  <Field label={label} hint={hint}>{(fid) => <><input id={id ?? fid} className="fx-input" inputMode="numeric" value={value} aria-invalid={!!error} onChange={(e) => set(e.target.value)} />{error ? <span className="fx-error" role="alert">{error}</span> : null}</>}</Field>
);

function TypeForm({ draft, setDraft, open, onClose, busy, error, canChange, why, onSave }: { draft: TypeDraft; setDraft: (d: TypeDraft) => void; open: boolean; onClose: () => void; busy: boolean; error: string; canChange: boolean; why: string; onSave: () => void }) {
  const [touched, setTouched] = useState(false);
  const limits = useSizeLimits(false);
  const p = typeProblems(draft, limits.memoryMib);
  const set = (k: keyof TypeDraft) => (v: string) => setDraft({ ...draft, [k]: v });
  const shown = (k: string) => (touched || (draft as unknown as Record<string, string>)[k] ? p[k] : undefined);
  return (
    <Sheet open={open} title="Save a machine size" onClose={onClose}>
      <p className="fx-muted">A size is a named set of vCPUs, memory and limits. Create a machine from it with <code className="fx-mono">--instancetype NAME</code>. Machines already created keep the numbers they were made with.</p>
      <Field label="Name" hint="Letters, digits, dot, dash, underscore.">{(id) => <><input id={id} className="fx-input" value={draft.name} aria-invalid={!!shown('name')} onChange={(e) => set('name')(e.target.value)} />{shown('name') ? <span className="fx-error" role="alert">{p.name}</span> : null}</>}</Field>
      <Field label="Description (optional)">{(id) => <input id={id} className="fx-input" value={draft.description} onChange={(e) => set('description')(e.target.value)} />}</Field>
      <div className="fx-grid">
        <Num label="vCPUs" value={draft.vcpus} set={set('vcpus')} error={shown('vcpus')} />
        <Num label="Memory (MiB)" hint={p.memory_mib ? undefined : memoryWords(Number(draft.memory_mib) || 0)} value={draft.memory_mib} set={set('memory_mib')} error={shown('memory_mib')} />
        <Num label="Max vCPUs (optional)" hint="How far CPUs can be hot-plugged." value={draft.max_vcpus} set={set('max_vcpus')} error={shown('max_vcpus')} />
        <Num label="Max memory MiB (optional)" hint="How far memory can be hot-plugged." value={draft.max_memory_mib} set={set('max_memory_mib')} error={shown('max_memory_mib')} />
      </div>
      <details>
        <summary>Limits and advanced</summary>
        <div className="fx-grid">
          <Num label="Network cap (Mbit/s)" value={draft.net_mbit} set={set('net_mbit')} error={shown('net_mbit')} />
          <Num label="Network cap (packets/s)" value={draft.net_pps} set={set('net_pps')} error={shown('net_pps')} />
          <Num label="Disk cap (Mbit/s)" value={draft.blk_mbit} set={set('blk_mbit')} error={shown('blk_mbit')} />
          <Num label="Disk cap (ops/s)" value={draft.blk_ops} set={set('blk_ops')} error={shown('blk_ops')} />
        </div>
        <Field label="CPU model (optional)" hint="Applied on Firecracker only; other backends record it as not applied.">{(id) => <input id={id} className="fx-input" value={draft.cpu_model} onChange={(e) => set('cpu_model')(e.target.value)} />}</Field>
        <label className="fx-check"><input type="checkbox" checked={draft.hugepages} onChange={(e) => setDraft({ ...draft, hugepages: e.target.checked })} /> Back memory with huge pages</label>
        <Num label="Version (optional)" hint="Empty saves the next free version." value={draft.version} set={set('version')} error={shown('version')} />
        <label className="fx-check"><input type="checkbox" checked={draft.replace} onChange={(e) => setDraft({ ...draft, replace: e.target.checked })} /> Overwrite this version if it exists</label>
      </details>
      {error ? <p className="fx-error" role="alert">{error}</p> : null}
      {!canChange ? <p className="fx-muted" role="status">{why}</p> : null}
      <div className="fx-actions"><Button variant="primary" busy={busy} disabled={!canChange} title={canChange ? undefined : why} onClick={() => { setTouched(true); if (!Object.keys(p).length) onSave(); }}>Save size</Button><Button onClick={onClose}>Cancel</Button></div>
    </Sheet>
  );
}

function PrefForm({ draft, setDraft, open, onClose, busy, error, canChange, why, onSave }: { draft: PrefDraft; setDraft: (d: PrefDraft) => void; open: boolean; onClose: () => void; busy: boolean; error: string; canChange: boolean; why: string; onSave: () => void }) {
  const [touched, setTouched] = useState(false);
  const p = prefProblems(draft);
  const yn = (k: 'secure_boot' | 'tpm', label: string) => (
    <Field label={label}>{(id) => <select id={id} className="fx-input" value={draft[k]} onChange={(e) => setDraft({ ...draft, [k]: e.target.value as PrefDraft[typeof k] })}><option value="">Not set</option><option value="yes">On</option><option value="no">Off</option></select>}</Field>
  );
  return (
    <Sheet open={open} title="Save device defaults" onClose={onClose}>
      <p className="fx-muted">Device defaults are applied to a new machine unless it sets the same thing itself. Create one with <code className="fx-mono">--preference NAME</code>.</p>
      <Field label="Name">{(id) => <><input id={id} className="fx-input" value={draft.name} aria-invalid={!!(touched && p.name)} onChange={(e) => setDraft({ ...draft, name: e.target.value })} />{touched && p.name ? <span className="fx-error" role="alert">{p.name}</span> : null}</>}</Field>
      <Field label="Description (optional)">{(id) => <input id={id} className="fx-input" value={draft.description} onChange={(e) => setDraft({ ...draft, description: e.target.value })} />}</Field>
      <Field label="Root disk bus" hint="The root disk is always virtio-blk, so only that one is applied to it.">{(id) => <select id={id} className="fx-input" value={draft.disk_bus} onChange={(e) => setDraft({ ...draft, disk_bus: e.target.value as PrefDraft['disk_bus'] })}><option value="">Not set</option>{DISK_BUSES.map((b) => <option key={b}>{b}</option>)}</select>}</Field>
      <Field label="NIC model (optional)" hint="Recorded, not applied yet: the machine spec has no NIC model setting.">{(id) => <input id={id} className="fx-input" value={draft.nic_model} placeholder="virtio" onChange={(e) => setDraft({ ...draft, nic_model: e.target.value })} />}</Field>
      <div className="fx-grid">{yn('secure_boot', 'Secure Boot')}{yn('tpm', 'TPM')}</div>
      <Field label="Firmware file (optional)" hint="Absolute path on the node.">{(id) => <><input id={id} className="fx-input fx-mono" value={draft.firmware} aria-invalid={!!p.firmware} onChange={(e) => setDraft({ ...draft, firmware: e.target.value })} />{p.firmware ? <span className="fx-error" role="alert">{p.firmware}</span> : null}</>}</Field>
      <label className="fx-check"><input type="checkbox" checked={draft.replace} onChange={(e) => setDraft({ ...draft, replace: e.target.checked })} /> Overwrite if it exists</label>
      {error ? <p className="fx-error" role="alert">{error}</p> : null}
      {!canChange ? <p className="fx-muted" role="status">{why}</p> : null}
      <div className="fx-actions"><Button variant="primary" busy={busy} disabled={!canChange} title={canChange ? undefined : why} onClick={() => { setTouched(true); if (!Object.keys(p).length) onSave(); }}>Save defaults</Button><Button onClick={onClose}>Cancel</Button></div>
    </Sheet>
  );
}

/** Rows read from `GET /v1/instancetypes`: every version of every class. */
const typesOf = (d: unknown): InstanceType[] => rowsOf(d, 'items') as unknown as InstanceType[];
const prefsOf = (d: unknown): Preference[] => rowsOf(d, 'items') as unknown as Preference[];

function SizesTab({ notify, canChange, why }: { notify: Notify; canChange: boolean; why: string }) {
  const list = usePoll(async () => typesOf(await api.get<unknown>('/v1/instancetypes')), 15000);
  const { busy, run } = useAct(notify);
  const [draft, setDraft] = useState<TypeDraft | null>(null);
  const [formError, setFormError] = useState('');
  const [view, setView] = useState<InstanceType | null>(null);
  const [del, setDel] = useState<InstanceType | null>(null);
  const [delError, setDelError] = useState('');
  const [viewError, setViewError] = useState('');
  const rows = list.data ?? [];
  const open = async (t: InstanceType) => {
    // The list already holds every field; the detail route is read so the sheet shows what the daemon would use for `name:version`.
    setView(t);
    setViewError('');
    try { setView(await api.get<InstanceType>(`/v1/instancetypes/${encodeURIComponent(refOf(t))}`)); } catch (e) { setViewError((e as Error).message); }
  };
  const save = async () => {
    if (!draft) return;
    setFormError('');
    try {
      const saved = await api.post<InstanceType>('/v1/instancetypes', typeBody(draft));
      notify(`Saved ${refOf(saved)}`);
      setDraft(null);
      await list.refresh();
    } catch (e) { setFormError(changeError((e as Error).message)); }
  };
  const remove = async () => {
    if (!del) return;
    setDelError('');
    try {
      await api.del(`/v1/instancetypes/${encodeURIComponent(del.name)}`);
      notify(`${del.name} deleted`);
      setDel(null);
      await list.refresh();
    } catch (e) { setDelError(changeError((e as Error).message)); }
  };
  const stored = (name: string) => rows.filter((r) => r.name === name && !r.builtin).length;
  return (
    <>
      <div className="fx-actions" style={{ justifyContent: 'space-between' }}>
        <p className="fx-muted" style={{ margin: 0 }}>Named, versioned sizes. Built-in ones ship with FluxVM; yours are stored on this node.</p>
        <Button variant="primary" disabled={!canChange} title={canChange ? undefined : why} onClick={() => (setFormError(''), setDraft(emptyTypeDraft()))}><Plus size={16} />New size</Button>
      </div>
      {!canChange ? <p className="fx-muted" role="status">{why}</p> : null}
      <Card>
        {list.error && !list.data ? <EmptyState title="Could not read the machine sizes" body={`${list.error.message}. This daemon may be older than this page. In a terminal: fluxctl instancetype ls`} /> : list.loading && !rows.length ? <Skeleton h={140} /> : rows.length === 0 ? (
          <EmptyState title="No sizes yet" body="Save a size once, then create machines from it by name." action={canChange ? <Button variant="primary" onClick={() => setDraft(emptyTypeDraft())}>New size</Button> : undefined} />
        ) : (
          <div className="fx-table-wrap"><table className="fx-table">
            <thead><tr><th>Size</th><th>What it sets</th><th>Limits</th><th /></tr></thead>
            <tbody>{rows.map((t) => (
              <tr key={refOf(t)} data-testid="size-row">
                <td className="vm-name">{refOf(t)} {t.builtin ? <Pill tone="info" dot={false}>built in</Pill> : null}{t.description ? <div className="fx-muted">{t.description}</div> : null}</td>
                <td>{sizeWords(t.spec)}{t.spec.max_vcpus || t.spec.max_memory_mib ? <div className="fx-muted">up to {t.spec.max_vcpus ?? t.spec.vcpus} vCPU, {memoryWords(t.spec.max_memory_mib ?? t.spec.memory_mib)}</div> : null}</td>
                <td className="fx-muted">{limitsWords(t.spec.limits) || 'none'}</td>
                <td><span className="fx-row-actions">
                  <Button size="sm" variant="ghost" onClick={() => void open(t)}>Details</Button>
                  <Button size="sm" variant="ghost" disabled={!canChange} title={canChange ? 'Save another version from these numbers' : why} onClick={() => (setFormError(''), setDraft(draftFrom(t)))}>New version</Button>
                  <CopyCmd notify={notify} cmd={fluxctlFor('create NAME --instancetype', refOf(t))} />
                  <Button size="sm" variant="ghost" aria-label={`Delete ${t.name}`} disabled={!canChange || !!t.builtin} title={t.builtin ? 'Built in: ships with FluxVM and cannot be deleted' : canChange ? undefined : why} onClick={() => (setDelError(''), setDel(t))}><Trash2 size={14} /></Button>
                </span></td>
              </tr>
            ))}</tbody>
          </table></div>
        )}
      </Card>
      {draft ? <TypeForm draft={draft} setDraft={setDraft} open onClose={() => setDraft(null)} busy={busy === 'save'} error={formError} canChange={canChange} why={why} onSave={() => void run('save', save).catch(noop)} /> : null}
      <Sheet open={!!view} title={view ? `Size ${refOf(view)}` : ''} onClose={() => setView(null)}>
        {view ? (
          <>
            {viewError ? <p className="fx-error" role="alert">{viewError}</p> : null}
            <pre className="fx-code" aria-label="Size as stored">{JSON.stringify(view, null, 2)}</pre>
            <div className="fx-actions"><CopyCmd notify={notify} cmd={fluxctlFor('instancetype get', refOf(view))} /><Button onClick={() => setView(null)}>Close</Button></div>
          </>
        ) : null}
      </Sheet>
      <TypedConfirm what={del?.name ?? null} busy={busy === 'del'} error={delError} onClose={() => setDel(null)} onConfirm={() => void run('del', remove).catch(noop)}
        detail={del ? `Deletes ${stored(del.name) > 1 ? `all ${stored(del.name)} stored versions of` : 'the stored size'} ${del.name}. Machines already created from it keep their numbers, but new ones can no longer be created from it by name. This cannot be undone.` : ''} />
    </>
  );
}

function DefaultsTab({ notify, canChange, why }: { notify: Notify; canChange: boolean; why: string }) {
  const list = usePoll(async () => prefsOf(await api.get<unknown>('/v1/preferences')), 15000);
  const { busy, run } = useAct(notify);
  const [draft, setDraft] = useState<PrefDraft | null>(null);
  const [formError, setFormError] = useState('');
  const [view, setView] = useState<Preference | null>(null);
  const [viewError, setViewError] = useState('');
  const [del, setDel] = useState<Preference | null>(null);
  const [delError, setDelError] = useState('');
  const rows = list.data ?? [];
  const open = async (p: Preference) => {
    setView(p);
    setViewError('');
    try { setView(await api.get<Preference>(`/v1/preferences/${encodeURIComponent(p.name)}`)); } catch (e) { setViewError((e as Error).message); }
  };
  const save = async () => {
    if (!draft) return;
    setFormError('');
    try {
      const saved = await api.post<Preference>('/v1/preferences', prefBody(draft));
      notify(`Saved ${saved.name}`);
      setDraft(null);
      await list.refresh();
    } catch (e) { setFormError(changeError((e as Error).message)); }
  };
  const remove = async () => {
    if (!del) return;
    setDelError('');
    try {
      await api.del(`/v1/preferences/${encodeURIComponent(del.name)}`);
      notify(`${del.name} deleted`);
      setDel(null);
      await list.refresh();
    } catch (e) { setDelError(changeError((e as Error).message)); }
  };
  return (
    <>
      <div className="fx-actions" style={{ justifyContent: 'space-between' }}>
        <p className="fx-muted" style={{ margin: 0 }}>Disk bus, NIC model, Secure Boot and TPM as a named bundle.</p>
        <Button variant="primary" disabled={!canChange} title={canChange ? undefined : why} onClick={() => (setFormError(''), setDraft(emptyPrefDraft()))}><Plus size={16} />New defaults</Button>
      </div>
      {!canChange ? <p className="fx-muted" role="status">{why}</p> : null}
      <Card>
        {list.error && !list.data ? <EmptyState title="Could not read the device defaults" body={`${list.error.message}. This daemon may be older than this page. In a terminal: fluxctl preference ls`} /> : list.loading && !rows.length ? <Skeleton h={120} /> : rows.length === 0 ? (
          <EmptyState title="No device defaults yet" body="Save a bundle such as Secure Boot on with a TPM, then create machines from it by name." action={canChange ? <Button variant="primary" onClick={() => setDraft(emptyPrefDraft())}>New defaults</Button> : undefined} />
        ) : (
          <div className="fx-table-wrap"><table className="fx-table">
            <thead><tr><th>Name</th><th>What it sets</th><th /></tr></thead>
            <tbody>{rows.map((p) => (
              <tr key={p.name} data-testid="pref-row">
                <td className="vm-name">{p.name} {p.builtin ? <Pill tone="info" dot={false}>built in</Pill> : null}{p.description ? <div className="fx-muted">{p.description}</div> : null}</td>
                <td>{prefWords(p.spec) || <span className="fx-muted">nothing</span>}</td>
                <td><span className="fx-row-actions">
                  <Button size="sm" variant="ghost" onClick={() => void open(p)}>Details</Button>
                  <Button size="sm" variant="ghost" disabled={!canChange} title={canChange ? 'Edit these defaults' : why} onClick={() => (setFormError(''), setDraft({ ...prefDraftFrom(p), replace: true }))}>Edit</Button>
                  <CopyCmd notify={notify} cmd={fluxctlFor('create NAME --preference', p.name)} />
                  <Button size="sm" variant="ghost" aria-label={`Delete ${p.name}`} disabled={!canChange || !!p.builtin} title={p.builtin ? 'Built in: ships with FluxVM and cannot be deleted' : canChange ? undefined : why} onClick={() => (setDelError(''), setDel(p))}><Trash2 size={14} /></Button>
                </span></td>
              </tr>
            ))}</tbody>
          </table></div>
        )}
      </Card>
      {draft ? <PrefForm draft={draft} setDraft={setDraft} open onClose={() => setDraft(null)} busy={busy === 'save'} error={formError} canChange={canChange} why={why} onSave={() => void run('save', save).catch(noop)} /> : null}
      <Sheet open={!!view} title={view ? `Device defaults ${view.name}` : ''} onClose={() => setView(null)}>
        {view ? (
          <>
            {viewError ? <p className="fx-error" role="alert">{viewError}</p> : null}
            <pre className="fx-code" aria-label="Defaults as stored">{JSON.stringify(view, null, 2)}</pre>
            <div className="fx-actions"><CopyCmd notify={notify} cmd={fluxctlFor('preference get', view.name)} /><Button onClick={() => setView(null)}>Close</Button></div>
          </>
        ) : null}
      </Sheet>
      <TypedConfirm what={del?.name ?? null} busy={busy === 'del'} error={delError} onClose={() => setDel(null)} onConfirm={() => void run('del', remove).catch(noop)} detail={del ? `Deletes the device defaults ${del.name}. Machines already created keep what they were made with. This cannot be undone.` : ''} />
    </>
  );
}

/** Machine sizes (instance types) and device defaults (preferences): the named bundles `create --instancetype` and `--preference` use. */
export function InstanceTypesPage({ notify }: { notify: Notify }) {
  const [tab, setTab] = useState<Tab>('sizes');
  const { canChange, why } = useRole();
  return (
    <>
      <Hero eyebrow="Sizes and defaults" title="Name a machine size" accent="once, reuse it." lede="A size sets vCPUs, memory and limits; device defaults set the disk bus, Secure Boot and TPM. Create a machine from either by name." />
      <Tabs<Tab> value={tab} onChange={setTab} tabs={[{ value: 'sizes', label: 'Machine sizes' }, { value: 'defaults', label: 'Device defaults' }]} />
      <div className="fx-section">{tab === 'sizes' ? <SizesTab notify={notify} canChange={canChange} why={why} /> : <DefaultsTab notify={notify} canChange={canChange} why={why} />}</div>
    </>
  );
}
