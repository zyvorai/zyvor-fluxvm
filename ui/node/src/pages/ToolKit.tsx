// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Small shared pieces of the machine tool tabs: a button that explains why it is off, an action runner that keeps the server's
// error text on screen, a typed-name confirmation, a poll-backed card body and a copy-once secret reveal.
import { type ReactNode, useCallback, useState } from 'react';
import { Copy } from 'lucide-react';
import { Button, EmptyState, Field, Sheet, Skeleton } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { DENIED, useGate } from '../lib/gate';
import { typedOk } from '../lib/machineTools';

/** One busy key at a time; the daemon's error text stays on screen (not only in a toast) until the next try. */
export function useTool(notify: Notify) {
  const [busy, setBusy] = useState('');
  const [err, setErr] = useState('');
  const run = useCallback(
    async (key: string, fn: () => Promise<unknown>, ok?: string, after?: () => Promise<unknown> | void): Promise<boolean> => {
      setBusy(key);
      setErr('');
      try {
        await fn();
        if (ok) notify(ok);
        await after?.();
        return true;
      } catch (e) {
        setErr((e as Error).message || 'The daemon refused the request.');
        return false;
      } finally {
        setBusy('');
      }
    },
    [notify],
  );
  return { busy, err, run, clear: () => setErr('') };
}

export const ErrLine = ({ text }: { text: string }) => (text ? <p className="fx-error" role="alert">{text}</p> : null);

/** A button that is off, with the reason as its tooltip and as text for assistive tech, when the role cannot change things. */
export function AdminButton({ admin, why, children, ...rest }: { admin: boolean | null; why?: string } & React.ComponentProps<typeof Button>) {
  const off = admin === false;
  const reason = off ? DENIED : why;
  return <Button {...rest} disabled={rest.disabled || off} title={off || rest.disabled ? reason : rest.title}>{children}</Button>;
}

/** One line above a tab's forms when the role is read-only. */
export const RoleNote = ({ admin }: { admin: boolean | null }) => (admin === false ? <p className="fx-note" role="status"><b>Read-only.</b> {DENIED} You can still look at everything here.</p> : null);

/** For an action that cannot be undone: the person types the machine's name. */
export function TypedConfirm({ open, title, expected, verb, onClose, onConfirm, busy, error, children }: { open: boolean; title: string; expected: string; verb: string; onClose: () => void; onConfirm: () => void; busy: boolean; error?: string; children: ReactNode }) {
  const [typed, setTyped] = useState('');
  const close = () => { setTyped(''); onClose(); };
  return (
    <Sheet open={open} title={title} onClose={close}>
      {children}
      <Field label={`Type ${expected} to confirm`}>{(i) => <input id={i} className="fx-input fx-mono" value={typed} onChange={(e) => setTyped(e.target.value)} placeholder={expected} autoComplete="off" />}</Field>
      <ErrLine text={error ?? ''} />
      <div className="fx-actions"><Button variant="danger" busy={busy} disabled={!typedOk(typed, expected)} onClick={onConfirm}>{verb}</Button><Button onClick={close}>Cancel</Button></div>
    </Sheet>
  );
}

/** A plain yes/no for something reversible or small. */
export function Confirm({ open, title, verb, danger, onClose, onConfirm, busy, error, children }: { open: boolean; title: string; verb: string; danger?: boolean; onClose: () => void; onConfirm: () => void; busy: boolean; error?: string; children: ReactNode }) {
  return (
    <Sheet open={open} title={title} onClose={onClose}>
      {children}
      <ErrLine text={error ?? ''} />
      <div className="fx-actions"><Button variant={danger ? 'danger' : 'primary'} busy={busy} onClick={onConfirm}>{verb}</Button><Button onClick={onClose}>Cancel</Button></div>
    </Sheet>
  );
}

/** Loading, error and empty states for a card's body in one place. */
export function Loaded({ loading, error, empty, emptyTitle, emptyBody, children }: { loading: boolean; error?: Error | null; empty: boolean; emptyTitle: string; emptyBody: string; children: ReactNode }) {
  if (loading && empty) return <Skeleton h={72} />;
  if (error && empty) return <p className="fx-error" role="alert">{error.message}</p>;
  if (empty) return <EmptyState art="generic" title={emptyTitle} body={emptyBody} />;
  return <>{children}</>;
}

/** Shown once, then gone: for a value the daemon will not show again. Copy button; the parent clears it when closed. */
export function ShownOnce({ label, value, notify }: { label: string; value: string; notify: Notify }) {
  return (
    <div className="fx-note" role="status">
      <b>{label}</b>
      <p className="fx-mono" style={{ wordBreak: 'break-all' }}>{value}</p>
      <Button size="sm" onClick={() => navigator.clipboard.writeText(value).then(() => notify('Copied'), () => notify('Copy blocked by the browser', 'bad'))}><Copy size={14} />Copy</Button>
      <p className="fx-muted" style={{ marginBottom: 0 }}>This is not stored and not shown again.</p>
    </div>
  );
}

/** The shared role (lib/gate) as the `admin` flag the tools take: `false` only when known read-only, `null` while unknown (the daemon decides). */
export function useIsAdmin(): boolean | null {
  const r = useGate();
  return r === 'admin' ? true : r === 'read-only' ? false : null;
}
