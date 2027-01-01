// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useState } from 'react';
import { Camera, Moon, RotateCcw, Sun, Trash2 } from 'lucide-react';
import { Button, Card, EmptyState, Field, Pill, Sheet, Skeleton, api, ago, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { type KubeCheckpoint, type KubeSnapshot, checkpointLabelNow, checkpointLabelOk, checkpointsOf } from '../lib/kube';
import { rowsOf } from '../lib/generic';
import { WriteButton, useMay } from './agentUi';

const KIND: Record<KubeCheckpoint['kind'], string> = { sleep: 'asleep', auto: 'automatic', try: 'before a try', manual: '' };

/** A single-node cluster's checkpoints: snapshots of its server machine tagged `kube-<label>`, the same ones `fluxctl kube checkpoint` makes. */
export function KubeCheckpoints({ cluster, workers, notify }: { cluster: string; workers: boolean; notify: Notify }) {
  const { may, why } = useMay();
  const vm = usePoll(async () => (await api.get<{ items: { id: string; name: string; status: string }[] }>('/v1/vms')).items?.find((v) => v.name === cluster) ?? null, 8000, [cluster]);
  const id = vm.data?.id;
  const snaps = usePoll(async () => (id ? (rowsOf(await api.get<unknown>(`/v1/vms/${id}/snapshots`), 'snapshots') as unknown as KubeSnapshot[]) : []), 6000, [id]);
  const list = checkpointsOf(snaps.data ?? []);
  const [sheet, setSheet] = useState(false);
  const [label, setLabel] = useState('');
  const [confirm, setConfirm] = useState<{ kind: 'restore' | 'delete'; c: KubeCheckpoint } | null>(null);
  const [busy, setBusy] = useState('');
  const run = async (key: string, fn: () => Promise<unknown>, ok: string) => {
    setBusy(key);
    try {
      await fn();
      notify(ok);
      await snaps.refresh();
      return true;
    } catch (e) {
      notify((e as Error).message, 'bad');
      return false;
    } finally {
      setBusy('');
    }
  };
  if (workers) return <Card title="Checkpoints"><p className="fx-muted">This cluster has worker nodes. A checkpoint is a snapshot of one machine, which cannot put nodes on a private network back consistently. Checkpoints work on a cluster made without workers.</p></Card>;
  if (vm.error && !vm.data) return <Card title="Checkpoints"><p className="fx-error">Could not load the cluster machine: {vm.error.message}</p><Button size="sm" onClick={() => void vm.refresh()}>Retry</Button></Card>;
  if (vm.loading && !vm.data) return <Skeleton h={120} />;
  if (!vm.data) return <Card title="Checkpoints"><EmptyState title="No machine for this cluster" body={`No machine named ${cluster} was found on this host, so there is nothing to checkpoint.`} /></Card>;
  const running = vm.data?.status === 'running';
  const asleep = !running && list.some((c) => c.kind === 'sleep');
  const sleepNow = () => run('sleep', async () => {
    await api.post(`/v1/vms/${id}/snapshot`, { tag: 'kube-sleep' });
    await api.post(`/v1/vms/${id}/stop`, {});
    await vm.refresh();
  }, `${cluster} is asleep`);
  const wakeNow = () => run('wake', async () => {
    await api.post(`/v1/vms/${id}/restore`, { tag: 'kube-sleep' });
    await api.del(`/v1/vms/${id}/snapshots/${encodeURIComponent('kube-sleep')}`);
    await vm.refresh();
  }, `${cluster} is awake`);
  const lastTry = list.find((c) => c.kind === 'try');
  const undoTry = () => run('undo', async () => {
    if (!lastTry) return;
    await api.post(`/v1/vms/${id}/restore`, { tag: lastTry.tag });
    await api.del(`/v1/vms/${id}/snapshots/${encodeURIComponent(lastTry.tag)}`);
  }, 'Cluster put back to before the last try');
  const dup = list.some((c) => c.label === label);
  return (
    <Card title="Checkpoints" action={<span className="fx-row-actions">
      {asleep ? <WriteButton size="sm" busy={busy === 'wake'} onClick={wakeNow}><Sun size={14} />Wake</WriteButton> : <WriteButton size="sm" busy={busy === 'sleep'} disabled={!running || list.some((c) => c.kind === 'sleep')} onClick={sleepNow}><Moon size={14} />Sleep</WriteButton>}
      <WriteButton size="sm" variant="primary" disabled={!running} onClick={() => { setLabel(checkpointLabelNow(new Date())); setSheet(true); }}><Camera size={14} />Save checkpoint</WriteButton></span>}>
      {lastTry ? (
        <div className="kx-undo">
          <span>A <code>fluxctl kube try</code> saved the cluster {lastTry.created_at ? ago(lastTry.created_at) : 'earlier'}. Undo puts it back as it was, running pods included.</span>
          <WriteButton size="sm" busy={busy === 'undo'} onClick={undoTry}><RotateCcw size={14} />Undo it</WriteButton>
        </div>
      ) : null}
      {list.length > 1 ? (
        <ol className="kx-timeline" aria-label="Checkpoints, oldest to newest">
          {[...list].reverse().map((c) => (
            <li key={c.tag}>
              <button type="button" className={`kx-tl-dot kx-tl-${c.kind}`} disabled={!may} title={may ? `Go back to ${c.label}` : why} onClick={() => setConfirm({ kind: 'restore', c })}><span className="kx-tl-label">{c.label}</span><span className="kx-tl-when">{c.created_at ? ago(c.created_at) : ''}</span></button>
            </li>
          ))}
        </ol>
      ) : null}
      {snaps.error && !snaps.data ? <p className="fx-error">Could not load checkpoints: {snaps.error.message} <Button size="sm" onClick={() => void snaps.refresh()}>Retry</Button></p> : snaps.loading && !snaps.data ? <Skeleton h={80} /> : list.length === 0 ? <p className="fx-muted">No checkpoints. A checkpoint saves the cluster with its memory in about a second, so Restore brings back every object and running pod exactly as they were. {running ? '' : 'Start the cluster to save one.'}</p> : (
        <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>Checkpoint</th><th>Saved</th><th /></tr></thead><tbody>
          {list.map((c) => (
            <tr key={c.tag}>
              <td className="vm-name">{c.label}{KIND[c.kind] ? <Pill tone="info" dot={false} raw>{KIND[c.kind]}</Pill> : null}</td>
              <td className="fx-muted">{c.created_at ? ago(c.created_at) : '—'}</td>
              <td><span className="fx-row-actions">
                <WriteButton size="sm" onClick={() => setConfirm({ kind: 'restore', c })}><RotateCcw size={14} />Restore</WriteButton>
                <WriteButton size="sm" variant="ghost" aria-label={`Delete ${c.label}`} onClick={() => setConfirm({ kind: 'delete', c })}><Trash2 size={14} /></WriteButton>
              </span></td>
            </tr>
          ))}
        </tbody></table></div>
      )}
      <Sheet open={sheet} title="Save checkpoint" onClose={() => setSheet(false)}>
        <Field label="Label">{(i) => <input id={i} className="fx-input" autoFocus value={label} onChange={(e) => setLabel(e.target.value)} />}</Field>
        <p className="fx-muted">{!label ? '' : !checkpointLabelOk(label) ? 'Use 1 to 40 lowercase letters, digits or dashes, not starting or ending with a dash.' : dup ? 'A checkpoint with this label exists. Delete it first or pick another label.' : ''}</p>
        <Button variant="primary" busy={busy === 'save'} disabled={!checkpointLabelOk(label) || dup} onClick={async () => (await run('save', () => api.post(`/v1/vms/${id}/snapshot`, { tag: `kube-${label}` }), `Checkpoint ${label} saved`)) && setSheet(false)}>Save checkpoint</Button>
      </Sheet>
      <Sheet open={!!confirm} title={confirm?.kind === 'restore' ? 'Restore checkpoint' : 'Delete checkpoint'} onClose={() => setConfirm(null)}>
        <p>{confirm?.kind === 'restore' ? <>Restore <b>{confirm.c.label}</b>? The cluster goes back to how it was then; everything since is lost. It takes about 15 seconds. If kubectl was connected, run <code>fluxctl kube up</code> or let <code>kube supervise</code> reopen the port.</> : <>Delete checkpoint <b>{confirm?.c.label}</b>?</>}</p>
        <div className="fx-actions">
          <Button variant={confirm?.kind === 'delete' ? 'danger' : 'primary'} busy={busy === 'confirm'} onClick={async () => { if (!confirm) return; const { kind, c } = confirm; const ok = await run('confirm', () => (kind === 'restore' ? api.post(`/v1/vms/${id}/restore`, { tag: c.tag }) : api.del(`/v1/vms/${id}/snapshots/${encodeURIComponent(c.tag)}`)), kind === 'restore' ? `Restored ${c.label}` : `Checkpoint ${c.label} deleted`); if (ok) setConfirm(null); }}>{confirm?.kind === 'restore' ? 'Restore' : 'Delete'}</Button>
          <Button onClick={() => setConfirm(null)}>Cancel</Button>
        </div>
      </Sheet>
    </Card>
  );
}
