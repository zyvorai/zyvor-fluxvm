// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Machine drawer, Snapshots and backups: changed-block-tracking (CBT) backups to a directory or an S3 bucket. A chain is one full backup
// followed by incrementals; each job runs in the background and is followed here until it ends. The daemon has no list of a chain's
// points, so this page keeps a log of the backups it started in this browser (manifest keys are not secret; the S3 secret key and
// the encryption key are never stored).
import { useEffect, useRef, useState } from 'react';
import { Copy } from 'lucide-react';
import { Button, Card, Field, Hint, Meter, Pill, Segmented, ago, api, usePoll } from '@fluxvm/ui-core';
import { fmtBytes } from '../lib/egress';
import { type CbtDraft, type CbtJobLike, type CbtTargetDraft, type ChainEntry, EMPTY_TARGET, appendChain, cbtBackupBody, cbtBackupProblem, cbtDeleteBody, cbtDeleteProblem, cbtDone, cbtPct, cbtRestoreBody, cbtRestoreProblem, cbtSynthBody, cbtSynthProblem, cbtTone, chainKey, enc, newId, rememberableTarget } from '../lib/machineTools';
import { AdminButton, ErrLine, TypedConfirm, useTool } from './ToolKit';
import type { ToolProps } from './MachinePower';

const TARGET_KEY = 'fluxvm-cbt-target';
const loadJson = <T,>(k: string, fallback: T): T => { try { return JSON.parse(localStorage.getItem(k) ?? '') as T; } catch { return fallback; } };
const saveJson = (k: string, v: unknown) => { try { localStorage.setItem(k, JSON.stringify(v)); } catch { /* storage blocked: nothing is lost but the memory of it */ } };

function TargetForm({ t, set }: { t: CbtTargetDraft; set: (t: CbtTargetDraft) => void }) {
  const up = (k: keyof CbtTargetDraft) => (e: React.ChangeEvent<HTMLInputElement>) => set({ ...t, [k]: e.target.value });
  return (
    <>
      <Field label="Where to">{() => <Segmented label="Backup target" value={t.kind} onChange={(kind) => set({ ...t, kind })} options={[{ value: 'dir', label: 'A directory on this host' }, { value: 's3', label: 'S3 or compatible' }]} />}</Field>
      {t.kind === 'dir' ? (
        <Field label="Directory" hint="Mainly for tests and air-gapped hosts.">{(i) => <input id={i} className="fx-input fx-mono" value={t.path} onChange={up('path')} placeholder="/srv/cbt" />}</Field>
      ) : (
        <div className="fx-grid cols-2">
          <Field label="Endpoint">{(i) => <input id={i} className="fx-input fx-mono" value={t.endpoint} onChange={up('endpoint')} placeholder="https://s3.eu-central-1.amazonaws.com" />}</Field>
          <Field label="Bucket">{(i) => <input id={i} className="fx-input fx-mono" value={t.bucket} onChange={up('bucket')} />}</Field>
          <Field label="Region">{(i) => <input id={i} className="fx-input" value={t.region} onChange={up('region')} />}</Field>
          <Field label="Access key id">{(i) => <input id={i} className="fx-input fx-mono" value={t.accessKey} onChange={up('accessKey')} autoComplete="off" />}</Field>
          <Field label="Secret access key" hint="Sent with each request. Never stored by Studio.">{(i) => <input id={i} className="fx-input fx-mono" type="password" value={t.secretKey} onChange={up('secretKey')} autoComplete="new-password" />}</Field>
          <label className="fx-check"><input type="checkbox" checked={t.pathStyle} onChange={(e) => set({ ...t, pathStyle: e.target.checked })} /> Path-style addresses (MinIO and most self-hosted)</label>
        </div>
      )}
    </>
  );
}

function KeyForm({ id, key_, setId, setKey }: { id: string; key_: string; setId: (s: string) => void; setKey: (s: string) => void }) {
  return (
    <div className="fx-grid cols-2">
      <Field label="Encryption key name" hint="Optional. Fill both fields to encrypt; you need the same key to restore.">{(i) => <input id={i} className="fx-input" value={id} onChange={(e) => setId(e.target.value)} />}</Field>
      <Field label="Encryption key (base64, 32 bytes)" hint="Never stored by Studio. Keep your own copy.">{(i) => <input id={i} className="fx-input fx-mono" type="password" value={key_} onChange={(e) => setKey(e.target.value)} autoComplete="new-password" />}</Field>
    </div>
  );
}

/** Follows one job until it ends, with progress; reports the manifest key to the parent when a backup succeeds. */
function JobView({ jobId, onEnded }: { jobId: string; onEnded: (j: CbtJobLike) => void }) {
  const job = usePoll(async () => await api.get<CbtJobLike>(`/v1/cbt-jobs/${enc(jobId)}`), 2000, [jobId]);
  const j = job.data;
  const ended = useRef('');
  useEffect(() => { if (j && cbtDone(j) && ended.current !== j.id) { ended.current = j.id; onEnded(j); } }, [j, onEnded]);
  if (job.error && !j) return <p className="fx-error" role="alert">The job could not be read: {job.error.message}</p>;
  if (!j) return <p className="fx-muted">Starting…</p>;
  return (
    <div role="status" aria-live="polite">
      <p style={{ margin: '8px 0' }}><Pill tone={cbtTone(j.state)}>{j.state}</Pill> <b>{j.kind}</b> <span className="fx-muted">{j.phase}</span></p>
      {!cbtDone(j) || j.bytesTotal ? <Meter value={cbtPct(j)} label={`${j.kind} progress`} tone={cbtTone(j.state)} /> : null}
      <p className="fx-muted">{fmtBytes(j.bytesDone)}{j.bytesTotal ? ` of ${fmtBytes(j.bytesTotal)}` : ''}</p>
      {j.error ? <p className="fx-error" role="alert">{j.error}</p> : null}
      {j.fullRequired ? <p className="fx-note">An incremental could not run (its change bitmap is missing or unreliable), so the next backup must be a full one.</p> : null}
      {(j.skipped ?? []).map((s) => <p key={s.name} className="fx-muted">Left out: {s.name} ({s.reason})</p>)}
      {j.manifestKey ? <p>Manifest key: <code className="fx-mono" style={{ wordBreak: 'break-all' }}>{j.manifestKey}</code></p> : null}
    </div>
  );
}

export function CbtCard({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const [target, setTarget] = useState<CbtTargetDraft>(() => ({ ...EMPTY_TARGET, ...loadJson<Partial<CbtTargetDraft>>(TARGET_KEY, {}), secretKey: '' }));
  const [log, setLog] = useState<ChainEntry[]>(() => loadJson<ChainEntry[]>(chainKey(vm.id), []));
  const last = log.find((e) => e.manifest_key && e.kind === 'backup');
  const [d, setD] = useState<Omit<CbtDraft, 'target'>>({ prefix: vm.name, mode: 'full', parentKey: '', parentSeq: '', parentId: '', chainId: newId('chain'), sequence: '0', quiesce: 'auto', keyId: '', key: '' });
  const [job, setJob] = useState('');
  const [pending, setPending] = useState<{ backupId: string; chainId: string; sequence: number } | null>(null);
  const [sec, setSec] = useState<'backup' | 'restore' | 'maintain'>('backup');
  const [rKey, setRKey] = useState('');
  const [askRestore, setAskRestore] = useState(false);
  const [synth, setSynth] = useState({ prefix: vm.name, manifest: '', backupId: newId('synthetic') });
  const [delKeys, setDelKeys] = useState('');
  const [askDelete, setAskDelete] = useState(false);
  const [deleted, setDeleted] = useState('');
  const full: CbtDraft = { ...d, target };
  const problem = cbtBackupProblem(full);
  const setT = (x: CbtTargetDraft) => { setTarget(x); saveJson(TARGET_KEY, rememberableTarget(x)); };
  const useLast = () => last && setD({ ...d, mode: 'incremental', chainId: last.chain_id ?? d.chainId, sequence: String((last.sequence ?? 0) + 1), parentKey: last.manifest_key, parentId: last.backup_id ?? '', parentSeq: String(last.sequence ?? 0) });
  const onEnded = (j: CbtJobLike) => {
    if (j.state !== 'succeeded' || !j.manifestKey) return;
    const next = appendChain(loadJson<ChainEntry[]>(chainKey(vm.id), []), { at: new Date().toISOString(), job: j.id, kind: j.kind, manifest_key: j.manifestKey, backup_id: pending?.backupId, chain_id: pending?.chainId, sequence: pending?.sequence });
    saveJson(chainKey(vm.id), next);
    setLog(next);
  };
  const start = (key: string, fn: () => Promise<{ id?: string; jobId?: string }>) => t.run(key, async () => { const r = await fn(); setJob(String(r.id ?? r.jobId ?? '')); });
  const live = vm.status === 'running' || vm.status === 'paused';
  return (
    <Card title="Changed-block backups (CBT)" action={<Hint text="Backs up only the disk blocks that changed since the last backup, to a directory or object storage. A chain is one full backup plus incrementals. Restoring replaces the machine's disks." label="What is CBT?" />}>
      <Segmented label="What to do" value={sec} onChange={(s) => { setSec(s); t.clear(); }} options={[{ value: 'backup', label: 'Back up' }, { value: 'restore', label: 'Restore' }, { value: 'maintain', label: 'Consolidate and delete' }]} />
      <div style={{ marginTop: 12 }}><TargetForm t={target} set={setT} /></div>
      {sec === 'backup' ? (
        <>
          <div className="fx-grid cols-2">
            <Field label="Key prefix" hint="Where this machine's objects live, such as shop/web-01.">{(i) => <input id={i} className="fx-input fx-mono" value={d.prefix} onChange={(e) => setD({ ...d, prefix: e.target.value })} />}</Field>
            <Field label="Chain id">{(i) => <input id={i} className="fx-input fx-mono" value={d.chainId} onChange={(e) => setD({ ...d, chainId: e.target.value })} />}</Field>
            <Field label="Kind">{() => <Segmented label="Backup kind" value={d.mode} onChange={(mode) => setD({ ...d, mode, sequence: mode === 'full' ? '0' : d.sequence })} options={[{ value: 'full', label: 'Full' }, { value: 'incremental', label: 'Incremental' }]} />}</Field>
            <Field label="Sequence" hint="0 for the first backup of a chain, then 1, 2, ...">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.sequence} onChange={(e) => setD({ ...d, sequence: e.target.value.replace(/\D/g, '') })} />}</Field>
          </div>
          {d.mode === 'incremental' ? (
            <>
              {last ? <Button size="sm" onClick={useLast}>Continue after the last backup made here ({ago(last.at)})</Button> : <p className="fx-muted">No backup was made from this browser yet, so enter the parent by hand.</p>}
              <div className="fx-grid cols-2">
                <Field label="Parent backup id">{(i) => <input id={i} className="fx-input fx-mono" value={d.parentId} onChange={(e) => setD({ ...d, parentId: e.target.value })} />}</Field>
                <Field label="Parent sequence">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.parentSeq} onChange={(e) => setD({ ...d, parentSeq: e.target.value.replace(/\D/g, '') })} />}</Field>
              </div>
              <Field label="Parent manifest key">{(i) => <input id={i} className="fx-input fx-mono" value={d.parentKey} onChange={(e) => setD({ ...d, parentKey: e.target.value })} />}</Field>
            </>
          ) : null}
          <Field label="Freeze the guest's file systems first" hint="Auto freezes through the guest agent when it answers; Required fails without it; Never takes a crash-consistent copy.">{() => <Segmented label="Quiesce" value={d.quiesce} onChange={(quiesce) => setD({ ...d, quiesce })} options={[{ value: 'auto', label: 'Auto' }, { value: 'required', label: 'Required' }, { value: 'never', label: 'Never' }]} />}</Field>
          <KeyForm id={d.keyId} key_={d.key} setId={(keyId) => setD({ ...d, keyId })} setKey={(key) => setD({ ...d, key })} />
          {!live ? <p className="fx-muted">The machine is stopped: only a stopped disk is read, and no change bitmap is kept, so expect a full backup.</p> : null}
          {problem && (target.path || target.endpoint || d.keyId) ? <p className="fx-error" role="alert">{problem}</p> : null}
          <AdminButton admin={admin} variant="primary" busy={t.busy === 'bk'} disabled={!!problem} why={problem} onClick={() => { const id = newId('backup'); setPending({ backupId: id, chainId: d.chainId.trim(), sequence: Number(d.sequence) }); void start('bk', () => api.post(`/v1/vms/${vm.id}/cbt-backup`, cbtBackupBody(full, id))); }}>Start {d.mode} backup</AdminButton>
        </>
      ) : null}
      {sec === 'restore' ? (
        <>
          <Field label="Manifest key of the backup to restore" hint={log.length ? 'Pick one made here, or paste another.' : 'It ends in manifest.json.'}>{(i) => <input id={i} className="fx-input fx-mono" list={`cbt-log-${vm.id}`} value={rKey} onChange={(e) => setRKey(e.target.value)} />}</Field>
          <datalist id={`cbt-log-${vm.id}`}>{log.map((e) => <option key={e.job} value={e.manifest_key} />)}</datalist>
          {log.length ? <ul className="fx-feed">{log.slice(0, 5).map((e) => <li key={e.job}><span className="fx-mono" style={{ wordBreak: 'break-all' }}>{e.manifest_key}</span><time>{ago(e.at)}</time><Button size="sm" variant="ghost" onClick={() => setRKey(e.manifest_key)}>Use</Button></li>)}</ul> : null}
          <KeyForm id={d.keyId} key_={d.key} setId={(keyId) => setD({ ...d, keyId })} setKey={(key) => setD({ ...d, key })} />
          {(() => { const p = cbtRestoreProblem(target, rKey, d.keyId, d.key); return (
            <>
              {p && rKey ? <p className="fx-error" role="alert">{p}</p> : null}
              <AdminButton admin={admin} variant="danger" disabled={!!p} why={p} onClick={() => { t.clear(); setAskRestore(true); }}>Restore…</AdminButton>
            </>
          ); })()}
          <TypedConfirm open={askRestore} title={`Restore ${vm.name} from a backup`} expected={vm.name} verb="Restore and replace the disks" busy={t.busy === 'rs'} error={t.err} onClose={() => setAskRestore(false)} onConfirm={() => void start('rs', () => api.post(`/v1/vms/${vm.id}/cbt-restore`, cbtRestoreBody(target, rKey, d.keyId, d.key))).then((ok) => ok && setAskRestore(false))}>
            <p>Write the backup <code className="fx-mono" style={{ wordBreak: 'break-all' }}>{rKey}</code> over the disks of <b>{vm.name}</b>. What is on them now is lost. {live ? 'The machine is running: stop it first or the daemon refuses.' : ''}</p>
            <p className="fx-muted">It runs in the background; follow it below.</p>
          </TypedConfirm>
        </>
      ) : null}
      {sec === 'maintain' ? (
        <>
          <h3 className="fx-subhead">Consolidate into a synthetic full</h3>
          <p className="fx-muted">Builds a new full backup from a chain point, so restoring needs fewer steps and older points can be deleted. The original is kept.</p>
          <div className="fx-grid cols-2">
            <Field label="Key prefix of the chain">{(i) => <input id={i} className="fx-input fx-mono" value={synth.prefix} onChange={(e) => setSynth({ ...synth, prefix: e.target.value })} />}</Field>
            <Field label="Id of the new full">{(i) => <input id={i} className="fx-input fx-mono" value={synth.backupId} onChange={(e) => setSynth({ ...synth, backupId: e.target.value })} />}</Field>
          </div>
          <Field label="Manifest key to consolidate">{(i) => <input id={i} className="fx-input fx-mono" value={synth.manifest} onChange={(e) => setSynth({ ...synth, manifest: e.target.value })} />}</Field>
          <KeyForm id={d.keyId} key_={d.key} setId={(keyId) => setD({ ...d, keyId })} setKey={(key) => setD({ ...d, key })} />
          {(() => { const p = cbtSynthProblem(target, synth.prefix, synth.manifest, synth.backupId, d.keyId, d.key); return (
            <>
              {p && synth.manifest ? <p className="fx-error" role="alert">{p}</p> : null}
              <AdminButton admin={admin} busy={t.busy === 'syn'} disabled={!!p} why={p} onClick={() => void start('syn', () => api.post('/v1/cbt/synthesize', cbtSynthBody(target, synth.prefix, synth.manifest, synth.backupId, d.keyId, d.key)))}>Consolidate</AdminButton>
            </>
          ); })()}
          <h3 className="fx-subhead">Delete backups</h3>
          <Field label="Manifest keys" hint="One per line. Deleting a point that later ones depend on breaks the chain.">{(i) => <textarea id={i} className="fx-input fx-mono" rows={3} value={delKeys} onChange={(e) => setDelKeys(e.target.value)} />}</Field>
          {(() => { const p = cbtDeleteProblem(target, delKeys); return (
            <>
              {p && delKeys.trim() ? <p className="fx-error" role="alert">{p}</p> : null}
              <AdminButton admin={admin} variant="danger" disabled={!!p} why={p} onClick={() => { t.clear(); setAskDelete(true); }}>Delete…</AdminButton>
            </>
          ); })()}
          <TypedConfirm open={askDelete} title="Delete backups" expected="delete" verb="Delete from storage" busy={t.busy === 'del'} error={t.err} onClose={() => setAskDelete(false)} onConfirm={() => void t.run('del', async () => { const r = await api.post<{ deleted: string[]; notFound: string[]; retentionHeld: string[] }>('/v1/cbt/delete', cbtDeleteBody(target, delKeys)); setDeleted(`${r.deleted.length} deleted${r.notFound.length ? `, ${r.notFound.length} not found` : ''}${r.retentionHeld.length ? `, ${r.retentionHeld.length} kept by object lock retention` : ''}.`); setAskDelete(false); })}>
            <p>Remove {delKeys.split('\n').filter((l) => l.trim()).length} backup point(s) from the target. This cannot be undone, and later incrementals of them can no longer be restored.</p>
          </TypedConfirm>
          {deleted ? <p role="status">{deleted}</p> : null}
        </>
      ) : null}
      <ErrLine text={askRestore || askDelete ? '' : t.err} />
      {job ? <div style={{ marginTop: 12 }}><h3 className="fx-subhead">Job</h3><JobView key={job} jobId={job} onEnded={onEnded} /></div> : null}
      {log.length && sec === 'backup' ? (
        <details style={{ marginTop: 12 }}>
          <summary>Backups started from this browser ({log.length})</summary>
          <ul className="fx-feed">{log.map((e) => <li key={e.job}><span className="fx-mono" style={{ wordBreak: 'break-all' }}>{e.manifest_key}</span><time>{ago(e.at)}</time><Button size="sm" variant="ghost" aria-label="Copy manifest key" onClick={() => void navigator.clipboard.writeText(e.manifest_key)}><Copy size={14} /></Button></li>)}</ul>
          <p className="fx-muted">Kept in this browser only. The daemon does not list a chain's points; your object storage is the record.</p>
        </details>
      ) : null}
    </Card>
  );
}
