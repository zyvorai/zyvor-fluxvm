// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Machine drawer, "Advanced": incident bundles (diagnostics), live-migration tuning and finish, and the background operations list.
import { useState } from 'react';
import { Download, Trash2 } from 'lucide-react';
import { Button, Card, Field, Hint, KV, Pill, apiBase, fmtBytes, getToken, ago, api, usePoll } from '@fluxvm/ui-core';
import { hasMigrationTab } from '../lib/connect';
import { type DiagDraft, type DiagJob, type TuneDraft, EMPTY_DIAG, EMPTY_TUNE, diagBody, diagProblem, diagTone, diagWhere, tuneBody, tuneProblem } from '../lib/machineTools';
import { rowsOf } from '../lib/generic';
import { MigrationTab } from './tabs';
import { OperationsList, type ToolProps } from './MachinePower';
import { AdminButton, Confirm, ErrLine, RoleNote, TypedConfirm, useTool } from './ToolKit';

/** Fetches a file with the sign-in the page already uses and hands it to the browser as a download. */
async function saveFile(path: string, name: string): Promise<void> {
  const token = getToken();
  const res = await fetch(apiBase() + path, { headers: token ? { Authorization: `Bearer ${token}` } : {}, cache: 'no-store' });
  if (!res.ok) throw new Error(`${res.status === 404 ? 'The bundle is gone or not finished' : 'The daemon refused the download'} (HTTP ${res.status})`);
  const url = URL.createObjectURL(await res.blob());
  const a = Object.assign(document.createElement('a'), { href: url, download: name });
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

function Diagnostics({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const jobs = usePoll(async () => rowsOf(await api.get<unknown>(`/v1/vms/${vm.id}/diagnostics`), 'items') as unknown as DiagJob[], 4000, [vm.id]);
  const [d, setD] = useState<DiagDraft>(EMPTY_DIAG);
  const [open, setOpen] = useState('');
  const [ask, setAsk] = useState<'start' | { del: string } | null>(null);
  const list = (jobs.data ?? []).slice().sort((a, b) => b.created_at.localeCompare(a.created_at)).slice(0, 8);
  const detail = usePoll(async () => (open ? await api.get<DiagJob & { memory_dump?: { path: string; size_bytes: number; paused_ms: number } }>(`/v1/vms/${vm.id}/diagnostics/${encodeURIComponent(open)}`) : null), 3000, [vm.id, open]);
  const problem = diagProblem(d);
  const busyJob = list.some((j) => j.state === 'running');
  const up = (k: keyof DiagDraft) => (e: React.ChangeEvent<HTMLInputElement>) => setD({ ...d, [k]: e.target.value });
  const start = () => t.run('diag', async () => { const j = await api.post<DiagJob>(`/v1/vms/${vm.id}/diagnostics`, diagBody(d)); setOpen(j.token); setAsk(null); }, 'Collecting the bundle', async () => { await jobs.refresh(); });
  const jd = detail.data;
  return (
    <Card title="Incident bundle" action={<Hint text="Collects what support needs about this machine in one archive: its QMP state, cgroup and pressure numbers, console log, network and eBPF state, optionally a packet capture and a memory dump. Secrets are replaced by fingerprints unless you turn redaction off." label="What is in a bundle?" />}>
      <div className="fx-grid cols-2">
        <Field label="Packet capture (seconds)" hint="0 skips it; at most 30.">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.pcapSeconds} onChange={up('pcapSeconds')} />}</Field>
        <Field label="Capture filter" hint="tcpdump syntax. Optional.">{(i) => <input id={i} className="fx-input fx-mono" value={d.pcapFilter} onChange={up('pcapFilter')} placeholder="port 443" />}</Field>
        <Field label="Console log lines">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.logLines} onChange={up('logLines')} />}</Field>
      </div>
      <label className="fx-check"><input type="checkbox" checked={d.redact} onChange={(e) => setD({ ...d, redact: e.target.checked })} /> Replace secrets (tokens, passwords, cloud-init, secret env) with fingerprints</label>
      <label className="fx-check"><input type="checkbox" checked={d.memoryDump} onChange={(e) => setD({ ...d, memoryDump: e.target.checked })} /> Also dump the guest's memory (pauses the guest while it is written; stays on the host)</label>
      {problem ? <p className="fx-error" role="alert">{problem}</p> : null}
      <AdminButton admin={admin} variant="primary" busy={t.busy === 'diag'} disabled={!!problem || busyJob} why={busyJob ? 'A bundle is already being collected for this machine.' : problem} onClick={() => { t.clear(); if (d.memoryDump) setAsk('start'); else void start(); }}>Collect a bundle</AdminButton>
      <ErrLine text={ask ? '' : t.err} />
      <h3 className="fx-subhead">Bundles</h3>
      {jobs.error && !jobs.data ? <p className="fx-error" role="alert">{admin === false ? 'Reading bundles needs an admin sign-in.' : jobs.error.message}</p> : list.length === 0 ? <p className="fx-muted">{jobs.loading ? 'Loading…' : 'No bundle yet for this machine.'}</p> : (
        <ul className="fx-feed">
          {list.map((j) => (
            <li key={j.token}><Pill tone={diagTone(j.state)}>{j.state}</Pill><span className="fx-mono">{j.token}</span><span className="fx-muted">{j.size_bytes ? fmtBytes(j.size_bytes) : ''}</span><time>{ago(j.created_at)}</time>
              <span className="fx-row-actions">
                <Button size="sm" onClick={() => setOpen(open === j.token ? '' : j.token)}>{open === j.token ? 'Hide' : 'Details'}</Button>
                <Button size="sm" disabled={j.state !== 'done'} title={j.state !== 'done' ? 'The bundle is not finished.' : undefined} onClick={() => void saveFile(`/v1/vms/${vm.id}/diagnostics/${encodeURIComponent(j.token)}/bundle`, `${vm.name}-${j.token}.tar.gz`).catch((e: Error) => notify(e.message, 'bad'))}><Download size={14} />Download</Button>
                <AdminButton admin={admin} size="sm" variant="ghost" aria-label={`Delete bundle ${j.token}`} onClick={() => { t.clear(); setAsk({ del: j.token }); }}><Trash2 size={14} /></AdminButton>
              </span></li>
          ))}
        </ul>
      )}
      {open && jd ? (
        <div style={{ marginTop: 8 }}>
          <KV rows={[['State', jd.state], ['Sha256', <span className="fx-mono" style={{ wordBreak: 'break-all' }}>{jd.sha256 || '—'}</span>], ['Redacted', jd.request?.redact === false ? 'no' : 'yes'], ['Memory dump', jd.memory_dump ? <span><span className="fx-mono" style={{ wordBreak: 'break-all' }}>{jd.memory_dump.path}</span> ({fmtBytes(jd.memory_dump.size_bytes)}, guest paused {jd.memory_dump.paused_ms} ms). It stays on the host: read it there.</span> : 'none']]} />
          {jd.error ? <p className="fx-error" role="alert">{jd.error}</p> : null}
          {jd.sections?.length ? <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>Section</th><th>Result</th><th>Size</th></tr></thead><tbody>{jd.sections.map((s) => <tr key={s.name}><td className="fx-mono">{s.name}</td><td>{s.ok ? 'collected' : <span className="fx-error">{s.error ?? 'failed'}</span>}</td><td className="fx-muted">{fmtBytes(s.bytes)}</td></tr>)}</tbody></table></div> : null}
        </div>
      ) : null}
      <p className="fx-muted" style={{ marginBottom: 0 }}>From a terminal: <code className="fx-mono">{diagWhere(vm.id)}</code></p>
      <Confirm open={ask === 'start'} title="Dump the guest's memory" verb="Collect with a memory dump" busy={t.busy === 'diag'} error={t.err} onClose={() => setAsk(null)} onConfirm={() => void start()}>
        <p>QEMU pauses <b>{vm.name}</b> while it writes its whole memory ({vm.request?.memory_mib ?? '?'} MiB) to disk on the host. The machine is unresponsive meanwhile, and the file can hold anything that was in memory, secrets included.</p>
      </Confirm>
      <Confirm open={!!ask && typeof ask === 'object'} title="Delete a bundle" verb="Delete" danger busy={t.busy === 'ddel'} error={t.err} onClose={() => setAsk(null)} onConfirm={() => ask && typeof ask === 'object' && t.run('ddel', () => api.del(`/v1/vms/${vm.id}/diagnostics/${encodeURIComponent(ask.del)}`), 'Bundle deleted', async () => { setAsk(null); if (open === ask.del) setOpen(''); await jobs.refresh(); })}>
        <p>Delete the bundle <code className="fx-mono">{ask && typeof ask === 'object' ? ask.del : ''}</code> and anything collected with it, including a memory dump, from the host.</p>
      </Confirm>
    </Card>
  );
}

function MigrationExtras({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const [d, setD] = useState<TuneDraft>(EMPTY_TUNE);
  const [ask, setAsk] = useState(false);
  const status = usePoll(async () => (vm.backend === 'qemu' ? await api.get<{ phase?: string }>(`/v1/vms/${vm.id}/migration/status`).catch(() => null) : null), 4000, [vm.id]);
  const problem = tuneProblem(d);
  const phase = status.data?.phase ?? 'none';
  const up = (k: keyof TuneDraft) => (e: React.ChangeEvent<HTMLInputElement>) => setD({ ...d, [k]: e.target.value.replace(/\D/g, '') });
  return (
    <Card title="Tune and finish a migration" action={<Hint text="Tuning changes the limits of a migration that is running, such as bandwidth and the downtime it may cause. Finish is the last step after a migration completed: the source machine is removed because the guest now runs on the target." label="What is finish?" />}>
      <div className="fx-grid cols-2">
        <Field label="Bandwidth limit (Mbps)">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.bandwidth} onChange={up('bandwidth')} />}</Field>
        <Field label="Max downtime (ms)">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.downtime} onChange={up('downtime')} />}</Field>
        <Field label="First CPU throttle (%)" hint="Auto-converge: slows the guest so memory stops changing faster than it can be sent. 1 to 99.">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.throttleInit} onChange={up('throttleInit')} />}</Field>
        <Field label="Throttle step (%)">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.throttleInc} onChange={up('throttleInc')} />}</Field>
        <Field label="Throttle ceiling (%)">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.throttleMax} onChange={up('throttleMax')} />}</Field>
      </div>
      {Object.values(d).some((v) => v) && problem ? <p className="fx-error" role="alert">{problem}</p> : null}
      <div className="fx-actions">
        <AdminButton admin={admin} busy={t.busy === 'tune'} disabled={!!problem} why={problem} onClick={() => t.run('tune', () => api.post(`/v1/vms/${vm.id}/migration/tune`, tuneBody(d)), 'Migration tuned', async () => { setD(EMPTY_TUNE); await status.refresh(); })}>Apply tuning</AdminButton>
        <AdminButton admin={admin} variant="danger" disabled={phase !== 'completed'} why={`Finish needs a completed migration (this one is: ${phase}).`} onClick={() => { t.clear(); setAsk(true); }}>Finish and remove the source…</AdminButton>
      </div>
      <ErrLine text={ask ? '' : t.err} />
      <TypedConfirm open={ask} title={`Finish the migration of ${vm.name}`} expected={vm.name} verb="Remove this source machine" busy={t.busy === 'fin'} error={t.err} onClose={() => setAsk(false)} onConfirm={() => t.run('fin', () => api.post(`/v1/vms/${vm.id}/migration/finish`), 'Migration finished', async () => { setAsk(false); window.location.hash = '#/machines'; })}>
        <p>The guest now runs on the target node. This removes <b>{vm.name}</b>, the paused source, and its working files from this node. Its disk stays on shared storage because the target uses it.</p>
        <p className="fx-muted">Check on the target that the guest is healthy first: after this there is no way back to the source.</p>
      </TypedConfirm>
    </Card>
  );
}

export function AdvancedTab(p: ToolProps) {
  return (
    <div className="fx-grid">
      <RoleNote admin={p.admin} />
      <Diagnostics {...p} />
      {hasMigrationTab(p.vm) ? <MigrationTab id={p.vm.id} backend={p.vm.backend} running={p.vm.status === 'running'} notify={p.notify} /> : <Card title="Migration"><p className="fx-muted">Live migration is for QEMU and Cloud Hypervisor machines. This one is {p.vm.backend}.</p></Card>}
      {hasMigrationTab(p.vm) ? <MigrationExtras {...p} /> : null}
      <OperationsList id={p.vm.id} title="Operations log" />
    </div>
  );
}
