// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Machine drawer, "Snapshots and backups": the page's checkpoints, backups and branches, plus restore from a backup, branch bundles,
// the operations that run in the background, and changed-block backups.
import { useState } from 'react';
import { Download } from 'lucide-react';
import { Button, Card, Pill, ago, api, fmtBytes, usePoll } from '@fluxvm/ui-core';
import { rowsOf } from '../lib/generic';
import { restoreBackupBody } from '../lib/machineTools';
import { ProtectTab } from './tabs';
import { BranchDetailSheet, ExportBranchSheet, ImportBranchSheet } from './MachineBranches';
import { CbtCard } from './MachineCbt';
import { OperationsList, type ToolProps } from './MachinePower';
import { AdminButton, ErrLine, RoleNote, TypedConfirm, useTool } from './ToolKit';

interface BackupRow { name: string; size_bytes?: number; live?: boolean; quiesced?: boolean; created_at?: string }

function RestoreFromBackup({ vm, notify, admin, refresh }: ToolProps) {
  const t = useTool(notify);
  const list = usePoll(async () => (rowsOf(await api.get<unknown>('/v1/backups'), 'items') as unknown as BackupRow[]).filter((b) => String(b.name ?? '').startsWith(vm.name)), 15000, [vm.id, vm.name]);
  const [pick, setPick] = useState<BackupRow | null>(null);
  const rows = list.data ?? [];
  const stopped = vm.status === 'stopped' || vm.status === 'failed';
  return (
    <Card title="Restore from a backup" action={<Pill tone="idle" dot={false} raw>{rows.length} for this machine</Pill>}>
      {rows.length === 0 ? <p className="fx-muted">{list.loading ? 'Loading…' : list.error ? list.error.message : 'No standalone backup of this machine. Back one up above, then restore it here.'}</p> : (
        <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>Backup</th><th>Size</th><th>Taken</th><th /></tr></thead><tbody>
          {rows.map((b) => (
            <tr key={b.name}><td className="fx-mono">{b.name}{b.quiesced ? <Pill tone="info" dot={false} raw>quiesced</Pill> : null}</td><td className="fx-muted">{b.size_bytes != null ? fmtBytes(b.size_bytes) : '—'}</td><td className="fx-muted">{b.created_at ? ago(b.created_at) : '—'}</td>
              <td><AdminButton admin={admin} size="sm" disabled={!stopped} why="Stop the machine first: a restore replaces its disk." onClick={() => { t.clear(); setPick(b); }}>Restore…</AdminButton></td></tr>
          ))}
        </tbody></table></div>
      )}
      {!stopped && rows.length ? <p className="fx-muted">Stop the machine to restore a backup over it.</p> : null}
      <ErrLine text={pick ? '' : t.err} />
      <TypedConfirm open={!!pick} title={`Restore ${vm.name} from a backup`} expected={vm.name} verb="Replace the disk" busy={t.busy === 'rb'} error={t.err} onClose={() => setPick(null)} onConfirm={() => pick && t.run('rb', () => api.post(`/v1/vms/${vm.id}/restore-backup`, restoreBackupBody(pick.name)), 'Backup restored', async () => { setPick(null); await refresh(); })}>
        <p>Replace the disk of <b>{vm.name}</b> with the backup <code className="fx-mono">{pick?.name}</code>. What is on the disk now is lost.</p>
        <p className="fx-muted">The daemon finishes the restore before it answers, so this can take a while. The Operations log (Advanced) lists it.</p>
      </TypedConfirm>
    </Card>
  );
}

interface BranchRow { id: string; name: string }
function BranchBundles({ vm, notify, admin }: ToolProps) {
  const list = usePoll(async () => rowsOf(await api.get<unknown>(`/v1/vms/${vm.id}/branches`).catch(() => ({})), 'branches', 'items') as unknown as BranchRow[], 15000, [vm.id]);
  const [detail, setDetail] = useState<string | null>(null);
  const [exp, setExp] = useState<BranchRow | null>(null);
  const [imp, setImp] = useState(false);
  const rows = list.data ?? [];
  return (
    <Card title="Branch details and bundles" action={<Button size="sm" onClick={() => setImp(true)}>Import a bundle…</Button>}>
      {rows.length === 0 ? <p className="fx-muted">{list.loading ? 'Loading…' : 'No branches of this machine. Create one in the Branches card above, then export it as a bundle to move it to another node.'}</p> : (
        <ul className="fx-feed">{rows.map((b) => <li key={b.id}><b>{b.name}</b><span className="fx-mono fx-muted">{String(b.id).slice(0, 8)}</span><span className="fx-row-actions"><Button size="sm" onClick={() => setDetail(b.id)}>Details</Button><AdminButton admin={admin} size="sm" onClick={() => setExp(b)}><Download size={14} />Export…</AdminButton></span></li>)}</ul>
      )}
      <BranchDetailSheet id={detail} onClose={() => setDetail(null)} />
      <ExportBranchSheet branch={exp} notify={notify} admin={admin} onClose={() => setExp(null)} />
      <ImportBranchSheet open={imp} notify={notify} admin={admin} onClose={() => setImp(false)} onDone={() => void list.refresh()} />
    </Card>
  );
}

export function ProtectDrawerTab(p: ToolProps) {
  const running = p.vm.status === 'running';
  return (
    <div className="fx-grid">
      <RoleNote admin={p.admin} />
      <ProtectTab id={p.vm.id} name={p.vm.name} running={running} notify={p.notify} />
      <OperationsList id={p.vm.id} title="Operations in the background" />
      <RestoreFromBackup {...p} />
      <BranchBundles {...p} />
      <CbtCard {...p} />
    </div>
  );
}
