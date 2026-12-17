// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Studio's frame around a page: the breadcrumb, the connection pill and the keyboard shortcuts. Kept out of App.tsx so the
// app shell only gains a few lines.

import { useEffect, useRef } from 'react';
import { ApiError, Breadcrumb, ShortcutsHelp, StatusPill, getToken, navigate, shortcut, toggleTheme, type ChordState, type Connection, type NavGroup } from '@fluxvm/ui-core';
import { crumbsFor } from './crumbs';
import { useClusterHealth, useVms } from './lib/shared';

export function ConnectionPill() {
  const vms = useVms();
  const health = useClusterHealth();
  const err = vms.error;
  const state: Connection = err instanceof ApiError && err.status === 401 ? 'token' : err ? 'reconnecting' : vms.data ? 'connected' : 'checking';
  const version = health.data?.machines.find((m) => m.local)?.version ?? health.data?.machines[0]?.version ?? null;
  const detail = state === 'connected' ? (getToken() ? 'Signed in with a token.' : 'No token is set; this daemon is open on loopback.') : state === 'token' ? 'The daemon refused the token. Sign in again.' : state === 'reconnecting' ? `The daemon is not answering (${err?.message}). Retrying with backoff.` : 'Contacting the daemon.';
  return <StatusPill state={state} host={location.host} version={version} detail={detail} />;
}

export function Crumbs({ path, groups }: { path: string; groups: NavGroup[] }) {
  const vms = useVms();
  const id = /^\/machines\/([^/]+)/.exec(path)?.[1];
  const name = id ? vms.data?.items.find((v) => v.id === id)?.name : undefined;
  return <Breadcrumb items={crumbsFor(path, groups, name)} />;
}

const typing = (t: EventTarget | null): boolean => {
  const el = t as HTMLElement | null;
  return !!el && (el.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName));
};

/** `?`, `/`, `t` and the `g` then letter chords; renders the help dialog. */
export function Shortcuts({ help, setHelp, onSearch }: { help: boolean; setHelp: (v: boolean) => void; onSearch: () => void }) {
  const st = useRef<ChordState>({ pending: false, at: 0 });
  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      const r = shortcut(st.current, { key: e.key, meta: e.metaKey, ctrl: e.ctrlKey, alt: e.altKey, typing: typing(e.target) }, Date.now());
      st.current = r.state;
      if (!r.action) return;
      e.preventDefault();
      if (r.action.type === 'help') setHelp(true);
      else if (r.action.type === 'search') onSearch();
      else if (r.action.type === 'theme') void toggleTheme();
      else navigate(r.action.to);
    };
    window.addEventListener('keydown', f);
    return () => window.removeEventListener('keydown', f);
  }, [setHelp, onSearch]);
  return <ShortcutsHelp open={help} onClose={() => setHelp(false)} />;
}
