// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Detail sheets for a volume and a warm pool, and the card that builds a sandbox template from an OCI image.
import { useState } from 'react';
import { Card, Field, Hint, KV, Pill, Sheet, Skeleton, api, fmtBytes, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { rowsOf } from '../lib/generic';
import { buildTemplateProblem, enc } from '../lib/machineTools';
import { AdminButton, ErrLine, useTool } from './ToolKit';

interface PoolView { name: string; size: number; ready: number; pending: number; claimed_total?: number; members?: string[]; template?: { vcpus?: number; memory_mib?: number; image?: string } }
interface VolumeInfo { name: string; path?: string; format?: string; size_gib: number; size_bytes: number; allocated_bytes: number; attached_to: string[] }

export function VolumeDetailSheet({ name, onClose }: { name: string | null; onClose: () => void }) {
  const d = usePoll(async () => (name ? await api.get<VolumeInfo>(`/v1/volumes/${enc(name)}`) : null), 3_600_000, [name]);
  const v = d.data;
  return (
    <Sheet open={!!name} title={`Volume ${name ?? ''}`} onClose={onClose}>
      {d.loading && !v ? <Skeleton h={120} /> : d.error ? <p className="fx-error" role="alert">{d.error.message}</p> : v ? (
        <>
          <KV rows={[['File', <span className="fx-mono" style={{ wordBreak: 'break-all' }}>{v.path ?? '—'}</span>], ['Format', v.format ?? '—'], ['Size', `${v.size_gib} GiB (${fmtBytes(v.size_bytes)})`], ['Written so far', `${fmtBytes(v.allocated_bytes)} (the file is sparse)`], ['Used by', v.attached_to.length ? v.attached_to.map((a) => <Pill key={a} tone="info">{a}</Pill>) : <Pill tone="idle">unused</Pill>]]} />
          {v.path ? <p className="fx-muted">To attach it to a Mac machine, give its file as an extra disk: <code className="fx-mono">apple.extra_disks[].path</code>.</p> : null}
        </>
      ) : null}
    </Sheet>
  );
}

export function PoolDetailSheet({ name, onClose }: { name: string | null; onClose: () => void }) {
  const d = usePoll(async () => (name ? await api.get<PoolView>(`/v1/pools/${enc(name)}`) : null), 5000, [name]);
  const p = d.data;
  return (
    <Sheet open={!!name} title={`Pool ${name ?? ''}`} onClose={onClose}>
      {d.loading && !p ? <Skeleton h={120} /> : d.error ? <p className="fx-error" role="alert">{d.error.message}</p> : p ? (
        <>
          <KV rows={[['Ready now', String(p.ready)], ['Still filling', String(p.pending)], ['Target size', String(p.size)], ['Claimed so far', String(p.claimed_total ?? 0)], ['Stamped from', `${p.template?.vcpus ?? '?'} vCPU, ${p.template?.memory_mib ?? '?'} MiB, ${p.template?.image ?? 'image unknown'}`]]} />
          <p className="fx-muted">{p.members?.length ? `Warm machines: ${p.members.map((m) => m.slice(0, 8)).join(', ')}` : 'No warm machine yet: the pool is filling.'}</p>
        </>
      ) : null}
    </Sheet>
  );
}

/** Sandbox templates: a root file system built from an OCI image that sandboxes start from. */
export function SandboxTemplatesCard({ notify, admin }: { notify: Notify; admin: boolean | null }) {
  const t = useTool(notify);
  const list = usePoll(async () => rowsOf(await api.get<unknown>('/v1/templates'), 'items') as { name: string }[], 15000);
  const [name, setName] = useState('');
  const [ref, setRef] = useState('');
  const problem = buildTemplateProblem(name, ref);
  return (
    <Card title="Sandbox templates" action={<Hint text="A root file system built from an OCI image (alpine:3.22, ghcr.io/org/app:1) that agent sandboxes start from. Building downloads and unpacks the image, which can take a few minutes. It needs the sandbox kernel set in the daemon's config." label="What is a sandbox template?" />}>
      {(list.data ?? []).length ? <div className="fx-actions">{(list.data ?? []).map((x) => <span key={x.name} className="fx-chip fx-mono">{x.name}</span>)}</div> : <p className="fx-muted">{list.loading ? 'Loading…' : list.error ? list.error.message : 'No sandbox template yet.'}</p>}
      <div className="fx-grid cols-2" style={{ marginTop: 12 }}>
        <Field label="Template name">{(i) => <input id={i} className="fx-input" value={name} onChange={(e) => setName(e.target.value)} placeholder="python-3.13" />}</Field>
        <Field label="OCI image">{(i) => <input id={i} className="fx-input fx-mono" value={ref} onChange={(e) => setRef(e.target.value)} placeholder="python:3.13-slim" />}</Field>
      </div>
      {(name || ref) && problem ? <p className="fx-error" role="alert">{problem}</p> : null}
      <AdminButton admin={admin} variant="primary" busy={t.busy === 'build'} disabled={!!problem} why={problem} onClick={() => t.run('build', () => api.post('/v1/templates', { name: name.trim(), image_ref: ref.trim() }), `Template ${name.trim()} built`, async () => { setName(''); setRef(''); await list.refresh(); })}>Build template</AdminButton>
      {t.busy === 'build' ? <p className="fx-muted" role="status">Building: this waits for the download and unpack to finish.</p> : null}
      <ErrLine text={t.err} />
    </Card>
  );
}
