// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Two small pieces every host and cluster change uses: a typed confirmation (the thing you are changing, typed again) and the
// sentence shown when the signed-in role is read-only.
import { useEffect, useState, type ReactNode } from 'react';
import { Button, Sheet } from '@fluxvm/ui-core';
import { typedMatches } from '../lib/hostHw';
import { DENIED } from '../lib/gate';

export function RoleNote({ allowed }: { allowed: boolean }) {
  return allowed ? null : <p className="fx-muted" role="note">{DENIED}</p>;
}

/** A sheet whose action stays disabled until `expect` is typed. `preview` is what the change would do (a dry run), shown first. */
export function TypedConfirm({ open, title, expect, verb, danger = true, busy = false, preview, children, onConfirm, onClose }: {
  open: boolean; title: string; expect: string; verb: string; danger?: boolean; busy?: boolean; preview?: ReactNode; children?: ReactNode; onConfirm: () => void; onClose: () => void;
}) {
  const [typed, setTyped] = useState('');
  useEffect(() => { if (!open) setTyped(''); }, [open]);
  const ok = typedMatches(typed, expect);
  return (
    <Sheet open={open} title={title} onClose={onClose}>
      {children}
      {preview ? <div className="fx-section">{preview}</div> : null}
      {expect ? <p>Type <code className="fx-mono">{expect}</code> to confirm:</p> : <p className="fx-muted">Choose what to change first; then you type its name here to confirm.</p>}
      <input className="fx-input" value={typed} disabled={!expect} onChange={(e) => setTyped(e.target.value)} placeholder={expect} aria-label="Confirm by typing" autoComplete="off" spellCheck={false} />
      <div className="fx-actions" style={{ marginTop: 12 }}>
        <Button variant={danger ? 'danger' : 'primary'} disabled={!ok} busy={busy} onClick={onConfirm}>{verb}</Button>
        <Button onClick={onClose}>Cancel</Button>
      </div>
    </Sheet>
  );
}
