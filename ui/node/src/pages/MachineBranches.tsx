// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Branch details, export to a bundle directory and import from one. Used by the Branches page and by the machine drawer.
import { useState } from 'react';
import { Download, Upload } from 'lucide-react';
import { Button, Field, KV, Sheet, Skeleton, ago, api, fmtMiB, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { fmtBytes } from '../lib/egress';
import { flatten } from '../lib/generic';
import { absPathProblem, enc, exportBranchBody, importBranchBody } from '../lib/machineTools';
import { AdminButton, ErrLine, useTool } from './ToolKit';

interface BranchDetail { id: string; name: string; source_name?: string; source_vm?: string; parent_branch?: string | null; created_at?: string; vcpus?: number; memory_mib?: number; state_bytes?: number; labels?: Record<string, string> }

export function BranchDetailSheet({ id, onClose }: { id: string | null; onClose: () => void }) {
  const d = usePoll(async () => (id ? await api.get<BranchDetail>(`/v1/branches/${enc(id)}`) : null), 3_600_000, [id]);
  const b = d.data;
  return (
    <Sheet open={!!id} title={b ? `Branch ${b.name}` : 'Branch'} onClose={onClose}>
      {d.loading && !b ? <Skeleton h={120} /> : d.error ? <p className="fx-error" role="alert">{d.error.message}</p> : b ? (
        <>
          <KV rows={[['Id', <span className="fx-mono">{b.id}</span>], ['Taken from', b.source_name ?? b.source_vm ?? '—'], ['Taken', b.created_at ? `${ago(b.created_at)} (${new Date(b.created_at).toLocaleString()})` : '—'], ['Size of saved state', b.state_bytes != null ? fmtBytes(b.state_bytes) : '—'], ['Machine size', b.vcpus != null ? `${b.vcpus} vCPU · ${fmtMiB(b.memory_mib ?? 0)}` : '—'], ['Child of', b.parent_branch ? <span className="fx-mono">{b.parent_branch}</span> : 'none (a root)']]} />
          {b.labels && Object.keys(b.labels).length ? <><h3 className="fx-subhead">Labels</h3><KV rows={flatten({ ...b.labels })} /></> : null}
        </>
      ) : null}
    </Sheet>
  );
}

export function ExportBranchSheet({ branch, notify, admin, onClose }: { branch: { id: string; name: string } | null; notify: Notify; admin: boolean | null; onClose: () => void }) {
  const t = useTool(notify);
  const [path, setPath] = useState('');
  const [done, setDone] = useState('');
  const p = path ? absPathProblem(path) : 'Enter a directory on the host.';
  const close = () => { setPath(''); setDone(''); onClose(); };
  return (
    <Sheet open={!!branch} title={`Export ${branch?.name ?? ''}`} onClose={close}>
      <p className="fx-muted">Writes the branch's memory and disk state to a new directory on this host, so it can be moved to another node and imported there.</p>
      <Field label="New directory" hint="It must not exist yet; the daemon creates it.">{(i) => <input id={i} className="fx-input fx-mono" value={path} onChange={(e) => setPath(e.target.value)} placeholder="/srv/exports/golden" />}</Field>
      {path && p ? <p className="fx-error" role="alert">{p}</p> : null}
      <ErrLine text={t.err} />
      {done ? <p role="status">Exported to <code className="fx-mono">{done}</code>.</p> : null}
      <div className="fx-actions"><AdminButton admin={admin} variant="primary" busy={t.busy === 'exp'} disabled={!!p || !branch} why={p} onClick={() => branch && t.run('exp', async () => { const r = await api.post<{ path: string }>(`/v1/branches/${enc(branch.id)}/export`, exportBranchBody(path)); setDone(r.path ?? path); }, 'Branch exported')}><Download size={14} />Export</AdminButton><Button onClick={close}>{done ? 'Done' : 'Cancel'}</Button></div>
    </Sheet>
  );
}

export function ImportBranchSheet({ open, notify, admin, onClose, onDone }: { open: boolean; notify: Notify; admin: boolean | null; onClose: () => void; onDone?: () => void }) {
  const t = useTool(notify);
  const [path, setPath] = useState('');
  const [name, setName] = useState('');
  const p = path ? absPathProblem(path) : 'Enter the bundle directory on the host.';
  return (
    <Sheet open={open} title="Import a branch" onClose={onClose}>
      <p className="fx-muted">Registers a bundle written by Export (on this host or a shared disk) as a branch you can start machines from.</p>
      <Field label="Bundle directory">{(i) => <input id={i} className="fx-input fx-mono" value={path} onChange={(e) => setPath(e.target.value)} placeholder="/srv/exports/golden" />}</Field>
      <Field label="Name" hint="Optional: defaults to the bundle's own name.">{(i) => <input id={i} className="fx-input" value={name} onChange={(e) => setName(e.target.value)} />}</Field>
      {path && p ? <p className="fx-error" role="alert">{p}</p> : null}
      <ErrLine text={t.err} />
      <div className="fx-actions"><AdminButton admin={admin} variant="primary" busy={t.busy === 'imp'} disabled={!!p} why={p} onClick={() => t.run('imp', () => api.post('/v1/branches/import', importBranchBody(path, name)), 'Branch imported', async () => { setPath(''); setName(''); onClose(); onDone?.(); })}><Upload size={14} />Import</AdminButton><Button onClick={onClose}>Cancel</Button></div>
    </Sheet>
  );
}
