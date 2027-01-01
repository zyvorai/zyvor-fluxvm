// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Small pieces shared by the agent session and sandbox pages: a typed confirmation, a show-once secret, a busy/notify helper
// and the read-only banner.
import { useEffect, useState, type ComponentProps, type ReactNode } from 'react';
import { Copy } from 'lucide-react';
import { ApiError, Button, EmptyState, Field, Sheet } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { DENIED as ADMIN_WHY, canChange, useGate } from '../lib/gate';

/** The text of an error for a toast: the daemon's own words. */
export const errText = (e: unknown): string => (e instanceof Error ? e.message : String(e));

/** Runs one action at a time per key: busy flag, the daemon's own error text on failure, a toast on success. */
export function useBusy(notify: Notify) {
  const [busy, setBusy] = useState('');
  const run = async <T,>(key: string, fn: () => Promise<T>, ok?: string): Promise<{ ok: true; value: T } | { ok: false }> => {
    setBusy(key);
    try {
      const value = await fn();
      if (ok) notify(ok);
      return { ok: true, value };
    } catch (e) {
      notify(errText(e), 'bad');
      return { ok: false };
    } finally {
      setBusy('');
    }
  };
  return { busy, run };
}

/** Whether this sign-in may change things, and the sentence for a disabled control. */
export function useMay(): { may: boolean; why: string | undefined } {
  const may = canChange(useGate());
  return { may, why: may ? undefined : ADMIN_WHY };
}

/** A button that changes something (or opens the form that does): off for a read-only sign-in, saying why. */
export function WriteButton({ disabled, title, ...rest }: ComponentProps<typeof Button>) {
  const { may, why } = useMay();
  return <Button {...rest} disabled={disabled || !may} title={may ? title : why} />;
}

export function ReadOnlyNote() {
  const { may } = useMay();
  return may ? null : <div className="fx-note" role="status"><b>Read-only.</b> {ADMIN_WHY} You can look at everything here; the buttons that change something are disabled.</div>;
}

/** Whether a list is closed to this sign-in: a list only admins may read must not look empty. */
export function useAdminOnly(error: Error | null): boolean {
  const { may } = useMay();
  return !may || (error instanceof ApiError && error.status === 403 && /admin role/i.test(error.message));
}

export const AdminRequired = ({ what }: { what: string }) => <EmptyState title="Admin required" body={`Seeing ${what} needs the admin role. Sign in with an admin token or an admin user.`} />;

/** An action that cannot be undone: says what will happen and, when `expect` is given, wants it typed. */
export function Confirm({ open, title, body, expect, action, danger = true, busy, onConfirm, onClose }: {
  open: boolean; title: string; body: ReactNode; expect?: string; action: string; danger?: boolean; busy?: boolean; onConfirm: () => void; onClose: () => void;
}) {
  const [typed, setTyped] = useState('');
  useEffect(() => { if (!open) setTyped(''); }, [open]);
  const ready = !expect || typed.trim() === expect;
  return (
    <Sheet open={open} title={title} onClose={onClose}>
      <div className="fx-muted" style={{ marginBottom: 14 }}>{body}</div>
      {expect ? <Field label={`Type ${expect} to confirm`}>{(i) => <input id={i} className="fx-input fx-mono" autoFocus autoComplete="off" value={typed} onChange={(e) => setTyped(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && ready && !busy && onConfirm()} />}</Field> : null}
      <div className="fx-row-actions" style={{ justifyContent: 'flex-start' }}>
        <Button variant={danger ? 'danger' : 'primary'} busy={busy} disabled={!ready} onClick={onConfirm}>{action}</Button>
        <Button onClick={onClose}>Cancel</Button>
      </div>
    </Sheet>
  );
}

/** A secret the daemon shows once (a token, a preview URL): visible now with a copy button, never again. */
export function ShowOnce({ label, value, onDone }: { label: string; value: string; onDone: () => void }) {
  const [copied, setCopied] = useState(false);
  const copy = () => navigator.clipboard.writeText(value).then(() => setCopied(true), () => setCopied(false));
  return (
    <div className="fx-note" role="status" style={{ display: 'grid', gap: 10 }}>
      <div><b>{label}</b> is shown only now. Copy it before you leave: it cannot be shown again.</div>
      <code className="fx-mono" style={{ overflowWrap: 'anywhere' }} data-testid="secret">{value}</code>
      <div className="fx-row-actions" style={{ justifyContent: 'flex-start' }}>
        <Button size="sm" variant="primary" onClick={copy}><Copy size={14} />{copied ? 'Copied' : 'Copy'}</Button>
        <Button size="sm" onClick={onDone}>I have copied it</Button>
      </div>
    </div>
  );
}

export const Err = ({ text }: { text: string }) => (text ? <div className="fx-error" role="alert" style={{ marginTop: 12 }}>{text}</div> : null);
