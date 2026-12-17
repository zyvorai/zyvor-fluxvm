// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Machines page: register a machine that was hibernated on another node. The hibernation directory must be on storage both nodes see.
import { useState } from 'react';
import { Field, Sheet, Button, api } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { hibernatedIdProblem } from '../lib/machineTools';
import { AdminButton, ErrLine, useTool } from './ToolKit';

export function ImportHibernatedSheet({ open, admin, notify, onClose, onDone }: { open: boolean; admin: boolean | null; notify: Notify; onClose: () => void; onDone: (id: string) => void }) {
  const t = useTool(notify);
  const [id, setId] = useState('');
  const problem = id ? hibernatedIdProblem(id) : 'Paste the machine id.';
  return (
    <Sheet open={open} title="Import a hibernated machine" onClose={onClose}>
      <p>Registers a machine that was hibernated on another node and left its saved state in the shared hibernation directory. It arrives stopped, with the same id; Start resumes it where it was.</p>
      <p className="fx-muted">It needs shared root storage, no data disks and no attached install media. The daemon checks that this node's QEMU and CPU can load the saved state, and refuses with the reason if not.</p>
      <Field label="Machine id" hint="The id it had on the node that hibernated it.">{(i) => <input id={i} className="fx-input fx-mono" value={id} onChange={(e) => setId(e.target.value)} placeholder="3f2c1a7e-0b5d-4c9e-8a21-5d6e7f809a1b" autoComplete="off" />}</Field>
      {id && problem ? <p className="fx-error" role="alert">{problem}</p> : null}
      <ErrLine text={t.err} />
      <div className="fx-actions">
        <AdminButton admin={admin} variant="primary" busy={t.busy === 'imp'} disabled={!!problem} why={problem} onClick={() => t.run('imp', async () => { const r = await api.post<{ id: string }>('/v1/vms/import-hibernated', { id: id.trim() }); setId(''); onClose(); onDone(r.id ?? id.trim()); }, 'Machine imported')}>Import</AdminButton>
        <Button onClick={onClose}>Cancel</Button>
      </div>
    </Sheet>
  );
}
