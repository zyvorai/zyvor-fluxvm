// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { type ReactNode, useEffect, useRef } from 'react';
import { ChevronRight, X } from 'lucide-react';
import { SHORTCUTS } from './shortcuts';
import { RESTARTING_TEXT, useDaemonRestarting } from './restart';

export interface Crumb {
  label: string;
  to?: string;
}

/** Where you are: Home › Machines › web-01. The last one is the current page and is not a link. */
export function Breadcrumb({ items }: { items: Crumb[] }) {
  if (items.length < 2) return null;
  return (
    <nav className="fx-crumbs" aria-label="Breadcrumb">
      <ol>
        {items.map((c, i) => (
          <li key={`${i}-${c.label}`}>
            {i > 0 ? <ChevronRight size={12} aria-hidden /> : null}
            {c.to && i < items.length - 1 ? <a href={'#' + c.to}>{c.label}</a> : <span aria-current={i === items.length - 1 ? 'page' : undefined}>{c.label}</span>}
          </li>
        ))}
      </ol>
    </nav>
  );
}

/** Shown across the top while the daemon is briefly unreachable (a restart). The page reconnects by itself. */
export function RestartBanner() {
  const down = useDaemonRestarting();
  if (!down) return null;
  return (
    <div className="fx-restart" role="status" aria-live="polite">
      <i aria-hidden />
      <span>{RESTARTING_TEXT}</span>
    </div>
  );
}

export type Connection = 'checking' | 'connected' | 'reconnecting' | 'token';

const WORD: Record<Connection, string> = { checking: 'Connecting', connected: 'Connected', reconnecting: 'Reconnecting', token: 'Token needed' };
const TONE: Record<Connection, string> = { checking: 'idle', connected: 'ok', reconnecting: 'warn', token: 'bad' };

/** The persistent connection pill: whether the daemon answers, which one, and its version when known. */
export function StatusPill({ state, host, version, detail }: { state: Connection; host: string; version?: string | null; detail?: string }) {
  const text = `${WORD[state]}${version ? ` · v${version.replace(/^v/, '')}` : ''}`;
  return (
    <span className={`fx-conn fx-tone-${TONE[state]}`} role="status" title={`${host}${detail ? '\n' + detail : ''}`}>
      <i aria-hidden />
      <span className="fx-conn-text">{text}</span>
      <span className="fx-sr">{` to ${host}. ${detail ?? ''}`}</span>
    </span>
  );
}

/** A side drawer for details that should not take you off the page. Closes on Escape, the scrim and ×; focus goes in and comes back. */
export function Drawer({ open, title, subtitle, onClose, children, wide }: { open: boolean; title: ReactNode; subtitle?: ReactNode; onClose: () => void; children: ReactNode; wide?: boolean }) {
  const panel = useRef<HTMLElement>(null);
  const back = useRef<HTMLElement | null>(null);
  useEffect(() => {
    if (!open) return;
    back.current = document.activeElement as HTMLElement | null;
    const t = setTimeout(() => panel.current?.querySelector<HTMLElement>('[data-autofocus]')?.focus(), 30);
    const key = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        onClose();
      } else if (e.key === 'Tab' && panel.current) {
        const f = Array.from(panel.current.querySelectorAll<HTMLElement>('a[href],button:not([disabled]),input,select,textarea,[tabindex]:not([tabindex="-1"])')).filter((x) => x.offsetParent !== null);
        if (!f.length) return;
        const first = f[0], last = f[f.length - 1];
        if (e.shiftKey && document.activeElement === first) (e.preventDefault(), last.focus());
        else if (!e.shiftKey && document.activeElement === last) (e.preventDefault(), first.focus());
      }
    };
    document.addEventListener('keydown', key, true);
    return () => {
      clearTimeout(t);
      document.removeEventListener('keydown', key, true);
      back.current?.focus?.();
    };
  }, [open, onClose]);
  if (!open) return null;
  return (
    <div className="fx-drawer-wrap" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <aside ref={panel} className={`fx-drawer${wide ? ' is-wide' : ''}`} role="dialog" aria-modal="true" aria-label={typeof title === 'string' ? title : 'Details'}>
        <header className="fx-drawer-head">
          <div>
            <h2>{title}</h2>
            {subtitle ? <div className="fx-drawer-sub">{subtitle}</div> : null}
          </div>
          <button className="fx-icon-btn" data-autofocus onClick={onClose} aria-label="Close details">
            <X size={18} />
          </button>
        </header>
        <div className="fx-drawer-body">{children}</div>
      </aside>
    </div>
  );
}

/** The `?` dialog. */
export function ShortcutsHelp({ open, onClose }: { open: boolean; onClose: () => void }) {
  useEffect(() => {
    if (!open) return;
    const f = (e: KeyboardEvent) => e.key === 'Escape' && onClose();
    window.addEventListener('keydown', f);
    return () => window.removeEventListener('keydown', f);
  }, [open, onClose]);
  if (!open) return null;
  const groups = ['General', 'Go to'] as const;
  return (
    <div className="fx-palette-wrap" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="fx-palette fx-keys" role="dialog" aria-modal="true" aria-label="Keyboard shortcuts">
        <header>
          <h2>Keyboard shortcuts</h2>
          <button className="fx-icon-btn" data-autofocus ref={(el) => el?.focus()} onClick={onClose} aria-label="Close shortcuts">
            <X size={18} />
          </button>
        </header>
        {groups.map((g) => (
          <section key={g}>
            <h3>{g}</h3>
            <dl>
              {SHORTCUTS.filter((s) => s.group === g).map((s) => (
                <div key={s.label + s.keys.join()}>
                  <dt>
                    {s.keys.map((k, i) => (
                      <span key={k}>
                        {i > 0 ? <span className="fx-muted"> then </span> : null}
                        <kbd>{k}</kbd>
                      </span>
                    ))}
                  </dt>
                  <dd>{s.label}</dd>
                </div>
              ))}
            </dl>
          </section>
        ))}
      </div>
    </div>
  );
}
