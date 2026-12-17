// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useState } from 'react';
import { Copy, DatabaseBackup, ShieldCheck } from 'lucide-react';
import { Button, Card, Field, Pill, Sheet, api, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { useAct } from '../lib/act';
import { canChange, denied, useGate } from '../lib/gate';
import { RoleNote } from './hw';
import { CopyCmd } from './Images';
import {
  freshness, scheduleBody, scheduleDraftOf, scheduleProblem, type ScheduleDraft, kindWord, restoreCommand, restoreConfirmed, scheduleWord, sizeWord, ageWord,
  type BackupEntry, type BackupListing, type ClusterBackups, type VerifyReport,
} from '../lib/backups';

function Cluster({ c, notify, reload }: { c: ClusterBackups; notify: Notify; reload: () => void }) {
  const role = useGate();
  const off = !canChange(role);
  const { busy, run } = useAct(notify);
  const [sched, setSched] = useState<ScheduleDraft | null>(null);
  const [pick, setPick] = useState<BackupEntry | null>(null);
  const [typed, setTyped] = useState('');
  const [step, setStep] = useState<1 | 2>(1);
  const [report, setReport] = useState<VerifyReport | null>(null);
  const f = freshness(c);
  const close = () => { setPick(null); setTyped(''); setStep(1); };
  const backupNow = () => void run('now', () => api.post(`/v1/k3s/${encodeURIComponent(c.name)}/backups`, {}), 'Backup taken and checked', async () => reload());
  const verify = (b: BackupEntry) => void run('verify:' + b.name, async () => {
    const r = await api.post<VerifyReport>(`/v1/k3s/${encodeURIComponent(c.name)}/backups/${encodeURIComponent(b.name)}/verify`, {});
    setReport(r);
    notify(r.restorable ? `${b.name} is restorable` : `${b.name} would not restore: ${r.checks.find((x) => !x.ok)?.detail ?? 'see the checks'}`, r.restorable ? undefined : 'bad');
  });
  const toggle = () => void run('sched', () => api.post(`/v1/k3s/${encodeURIComponent(c.name)}/backups/schedule`, { enabled: !(c.schedule?.enabled ?? false) }), c.schedule?.enabled ? 'Automatic backups are off' : 'Automatic backups are on', async () => reload());
  const saveSchedule = async () => {
    if (!sched || scheduleProblem(sched)) return;
    if (await run('sched', () => api.post(`/v1/k3s/${encodeURIComponent(c.name)}/backups/schedule`, scheduleBody(sched)), 'Backup schedule saved', async () => reload())) setSched(null);
  };
  const doRestore = async () => {
    if (!pick) return;
    const ok = await run('restore', () => api.post(`/v1/k3s/${encodeURIComponent(c.name)}/backups/${encodeURIComponent(pick.name)}/restore`, { confirm: typed.trim() }), `Restored ${c.name} from ${pick.name}`, async () => reload());
    if (ok) close();
  };
  return (
    <Card title={<>Backups: {c.name}</>} action={<Pill tone={f.tone}>{f.text}</Pill>}>
      <RoleNote allowed={!off} />
      <p className="fx-muted">{scheduleWord(c.schedule)} {c.disk_free_bytes !== null ? <>{sizeWord(c.disk_free_bytes)} free on the disk that holds them.</> : null}</p>
      <p>
        <Button size="sm" onClick={backupNow} busy={busy === 'now'} disabled={off} title={denied(role)}><DatabaseBackup size={14} /> Back up now</Button>{' '}
        <Button size="sm" variant="ghost" onClick={toggle} busy={busy === 'sched'} disabled={off} title={denied(role)}>{c.schedule?.enabled ? 'Turn automatic backups off' : 'Turn automatic backups on'}</Button>{' '}
        <Button size="sm" variant="ghost" disabled={off} title={denied(role)} onClick={() => setSched(scheduleDraftOf(c.schedule))}>Change schedule</Button>{' '}
        <CopyCmd notify={notify} cmd={c.commands.backup} />
      </p>
      {c.backups.length === 0 ? <p className="fx-muted">No backups yet. Back up now takes one (SQLite clusters pause for a few seconds).</p> : (
        <ul className="fx-feed">
          {c.backups.map((b) => (
            <li key={b.name}>
              <Pill tone={b.has_checksum ? 'idle' : 'warn'}>{kindWord(b.kind)}</Pill>
              <span>
                <code className="fx-mono">{b.name}</code>
                <div className="fx-muted">{ageWord(b.age_secs)} · {sizeWord(b.bytes)}{b.has_checksum ? '' : ' · no checksum, cannot be restored'}</div>
              </span>
              <span>
                <Button size="sm" variant="ghost" onClick={() => verify(b)} busy={busy === 'verify:' + b.name} disabled={off} title={denied(role)}><ShieldCheck size={14} /> Verify</Button>{' '}
                <Button size="sm" variant="danger" disabled={!b.has_checksum || off} title={denied(role)} onClick={() => { setPick(b); setStep(1); setTyped(''); }}>Restore</Button>
              </span>
            </li>
          ))}
        </ul>
      )}
      {report ? (
        <div className="fx-muted">
          <b>{report.restorable ? 'Restorable' : 'Would not restore'}</b>: {report.file.split('/').pop()}
          <ul>{report.checks.map((k) => <li key={k.name}>{k.ok ? 'ok' : 'FAIL'} · {k.name}: {k.detail}</li>)}</ul>
        </div>
      ) : null}
      <p className="fx-muted">Each backup holds the cluster token: keep the folder private. The state a restore replaces is backed up first.</p>
      <Sheet open={!!sched} title={`Backup schedule: ${c.name}`} onClose={() => setSched(null)}>
        {sched ? (
          <>
            <Field label="Back up every (hours)" hint="A backup is taken when the newest is at least this old. 1 to 720.">{(id) => <input id={id} className="fx-input" inputMode="numeric" value={sched.everyHours} onChange={(e) => setSched({ ...sched, everyHours: e.target.value })} />}</Field>
            <Field label="Scheduled backups to keep" hint="The newest N; older ones are deleted. Manual backups are never deleted.">{(id) => <input id={id} className="fx-input" inputMode="numeric" value={sched.keep} onChange={(e) => setSched({ ...sched, keep: e.target.value })} />}</Field>
            <Field label="Pre-upgrade backups to keep">{(id) => <input id={id} className="fx-input" inputMode="numeric" value={sched.keepPreUpgrade} onChange={(e) => setSched({ ...sched, keepPreUpgrade: e.target.value })} />}</Field>
            {scheduleProblem(sched) ? <p className="fx-error" role="alert">{scheduleProblem(sched)}</p> : null}
            <p className="fx-muted">Saving also turns automatic backups on.</p>
            <div className="fx-actions"><Button variant="primary" disabled={!!scheduleProblem(sched)} busy={busy === 'sched'} onClick={() => void saveSchedule()}>Save schedule</Button><Button onClick={() => setSched(null)}>Cancel</Button></div>
          </>
        ) : null}
      </Sheet>
      <Sheet open={!!pick} title="Restore this backup" onClose={close}>
        {pick && step === 1 ? (
          <>
            <p>Restore <b>{c.name}</b> from <code className="fx-mono">{pick.name}</code> ({ageWord(pick.age_secs)})?</p>
            <p className="fx-muted">The cluster goes back to how it was then: everything changed since is lost, and the cluster is unavailable for a minute or two. The current state is backed up first.</p>
            <Button onClick={close} variant="ghost">Cancel</Button>{' '}
            <Button variant="danger" onClick={() => setStep(2)}>Continue</Button>
          </>
        ) : null}
        {pick && step === 2 ? (
          <>
            <p>Type the backup's name to confirm:</p>
            <p><code className="fx-mono">{pick.name}</code></p>
            <input className="fx-input" value={typed} onChange={(e) => setTyped(e.target.value)} placeholder={pick.name} aria-label="Backup name" />
            <p>
              <Button onClick={close} variant="ghost">Cancel</Button>{' '}
              <Button variant="danger" disabled={!restoreConfirmed(typed, pick.name)} busy={busy === 'restore'} onClick={() => void doRestore()}>Restore now</Button>
            </p>
            <p className="fx-muted">Prefer a terminal? <Button size="sm" variant="ghost" onClick={() => void navigator.clipboard.writeText(restoreCommand(c.name, pick.name)).then(() => notify('Copied: ' + restoreCommand(c.name, pick.name)), () => notify('Copy blocked by the browser', 'bad'))}><Copy size={14} /> Copy as fluxctl</Button></p>
          </>
        ) : null}
      </Sheet>
    </Card>
  );
}

/** The Backups card on Home: every k3s cluster's backups, a Back up now button, verify, and a two-step restore. */
export function BackupsCard({ notify, only }: { notify: Notify; only?: string }) {
  const p = usePoll(() => api.get<BackupListing>('/v1/k3s/backups'), 20000);
  if (!p.data) {
    return <Card title="Backups"><p className="fx-muted">{p.loading ? 'Looking for backups.' : 'This daemon cannot list cluster backups (it needs an admin token, or is older than this page). Run the command below on the machine.'}</p><CopyCmd notify={notify} cmd="fluxctl kube backups" /></Card>;
  }
  if (p.data.clusters.length === 0) {
    return <Card title="Backups"><p className="fx-muted">No k3s cluster here yet. Backups start on their own once one exists (<code className="fx-mono">fluxctl up</code>).</p></Card>;
  }
  const shown = only ? p.data.clusters.filter((c) => c.name === only) : p.data.clusters;
  if (shown.length === 0) return <Card title="Backups"><p className="fx-muted">This cluster has no backup folder yet. Back up now from a terminal once: <code className="fx-mono">fluxctl kube backup {only}</code>.</p></Card>;
  return <>{shown.map((c) => <div className="fx-section" key={c.name}><Cluster c={c} notify={notify} reload={() => void p.refresh()} /></div>)}</>;
}
