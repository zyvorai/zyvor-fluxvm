// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { Fragment, type KeyboardEvent as ReactKeyboardEvent, type ReactNode, useCallback, useEffect, useReducer, useRef, useState } from 'react';
import { ChevronDown, ChevronRight, Command, Menu, Search, X } from 'lucide-react';
import { ThemeToggle } from './components';
import { CLOSED, menuReduce, moveIndex } from './navMenu';

export interface NavItem {
  to: string;
  label: string;
  desc?: string;
  icon?: ReactNode;
  /** A heading to show above this item (and the ones after it, until the next heading). */
  section?: string;
}
export interface NavGroup {
  label: string;
  items: NavItem[];
  icon?: ReactNode;
}

const HOVER_OPEN_MS = 70;
const HOVER_CLOSE_MS = 180;
const MOBILE = '(max-width: 860px)';
const slug = (s: string) => s.toLowerCase().replace(/[^a-z0-9]+/g, '-');

/**
 * Glass top bar with a menu per group, a ⌘K trigger, theme toggle and an identity slot.
 *
 * Menus open on click or tap (a second click closes), on keyboard (Enter, Space, ArrowDown/Up) and, for a mouse only, on hover
 * with a short delay. They close on navigation (any hash change, so a link, the palette or Back all count), on a press outside,
 * on Escape (focus returns to the button) and when focus leaves. Arrow keys move through the items and across the bar.
 */
export function GlobalNav({
  brand,
  groups,
  active,
  onPalette,
  right,
}: {
  brand: ReactNode;
  groups: NavGroup[];
  active: string;
  onPalette: () => void;
  right?: ReactNode;
}) {
  const [menu, dispatch] = useReducer(menuReduce, CLOSED);
  const [mobile, setMobile] = useState(false);
  const [rov, setRov] = useState(0);
  const ref = useRef<HTMLElement>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const focusAfterOpen = useRef<'first' | 'last' | null>(null);
  const clear = () => clearTimeout(timer.current);
  const close = useCallback(() => {
    clearTimeout(timer.current);
    dispatch({ type: 'close' });
    setMobile(false);
  }, []);

  useEffect(() => {
    const away = (e: Event) => ref.current && !ref.current.contains(e.target as Node) && close();
    const esc = (e: KeyboardEvent) => e.key === 'Escape' && close();
    document.addEventListener('pointerdown', away);
    document.addEventListener('keydown', esc);
    window.addEventListener('hashchange', close);
    window.addEventListener('blur', close);
    return () => {
      document.removeEventListener('pointerdown', away);
      document.removeEventListener('keydown', esc);
      window.removeEventListener('hashchange', close);
      window.removeEventListener('blur', close);
      clearTimeout(timer.current);
    };
  }, [close]);

  // The route changing by any means (a link, the palette, Back) closes whatever is open.
  useEffect(close, [active, close]);

  const isMobile = () => typeof matchMedia === 'function' && matchMedia(MOBILE).matches;
  const items = (g: string): HTMLElement[] => Array.from(ref.current?.querySelectorAll<HTMLElement>(`[data-menu="${slug(g)}"] [role="menuitem"]`) ?? []);
  const tops = (): HTMLElement[] => Array.from(ref.current?.querySelectorAll<HTMLElement>('.fx-nav-links > a, .fx-nav-group > button') ?? []);

  useEffect(() => {
    if (!menu.open || !focusAfterOpen.current) return;
    const list = items(menu.open);
    const el = focusAfterOpen.current === 'first' ? list[0] : list[list.length - 1];
    focusAfterOpen.current = null;
    // The panel turns visible with a transition, and an element that is still `visibility: hidden` refuses focus: retry on the next frames.
    let tries = 0;
    const tryFocus = () => {
      el?.focus();
      if (el && document.activeElement !== el && tries++ < 6) requestAnimationFrame(tryFocus);
    };
    tryFocus();
  }, [menu.open]);

  const isActive = (g: NavGroup) => g.items.some((i) => active === i.to || active.startsWith(i.to + '/'));

  const hover = (g: string, on: boolean, pointerType: string) => {
    if (pointerType !== 'mouse') return;
    clear();
    timer.current = setTimeout(() => dispatch({ type: on ? 'hoverEnter' : 'hoverLeave', group: g }), on ? HOVER_OPEN_MS : HOVER_CLOSE_MS);
  };

  const topKeys = (e: ReactKeyboardEvent, i: number) => {
    if (isMobile()) return;
    const n = moveIndex(e.key, i, tops().length, false);
    if (n === null) return;
    e.preventDefault();
    tops()[n]?.focus();
  };

  const buttonKeys = (e: ReactKeyboardEvent, g: NavGroup, i: number) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      focusAfterOpen.current = e.key === 'ArrowDown' ? 'first' : 'last';
      if (menu.open === g.label) {
        const list = items(g.label);
        (e.key === 'ArrowDown' ? list[0] : list[list.length - 1])?.focus();
        focusAfterOpen.current = null;
      } else dispatch({ type: 'keyOpen', group: g.label });
      return;
    }
    topKeys(e, i);
  };

  const menuKeys = (e: ReactKeyboardEvent, g: NavGroup) => {
    const list = items(g.label);
    const at = list.indexOf(document.activeElement as HTMLElement);
    const n = moveIndex(e.key, at, list.length);
    if (n !== null) {
      e.preventDefault();
      list[n]?.focus();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      dispatch({ type: 'close' });
      ref.current?.querySelector<HTMLElement>(`#nav-btn-${slug(g.label)}`)?.focus();
    } else if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
      const t = tops();
      const b = t.findIndex((el) => el.id === `nav-btn-${slug(g.label)}`);
      const m = moveIndex(e.key, b, t.length, false);
      if (m !== null) {
        e.preventDefault();
        dispatch({ type: 'close' });
        t[m]?.focus();
      }
    }
  };

  // Focus leaving a menu's group (to another bar item, or out of the nav) closes it; moving between its button and items does not.
  const onBlur = (e: React.FocusEvent) => {
    const to = e.relatedTarget as Node | null;
    const group = (e.target as HTMLElement).closest('.fx-nav-group');
    if (to && group && !group.contains(to)) dispatch({ type: 'close' });
  };

  return (
    <nav className="fx-nav" ref={ref} aria-label="Primary" onBlur={onBlur}>
      <div className="fx-nav-inner">
        <a className="fx-brand" href="#/" onClick={close}>
          {brand}
        </a>
        <button className="fx-icon-btn fx-nav-burger" aria-label={mobile ? 'Close menu' : 'Open menu'} aria-expanded={mobile} aria-controls="fx-nav-links" onClick={() => (setMobile((m) => !m), dispatch({ type: 'close' }))}>
          {mobile ? <X size={18} /> : <Menu size={18} />}
        </button>
        <div id="fx-nav-links" className={`fx-nav-links ${mobile ? 'is-open' : ''}`}>
          {groups.map((g, i) =>
            g.items.length === 1 ? (
              <a key={g.label} href={'#' + g.items[0].to} className={isActive(g) ? 'is-active' : ''} aria-current={isActive(g) ? 'page' : undefined} tabIndex={isMobile() || rov === i ? 0 : -1} onFocus={() => setRov(i)} onKeyDown={(e) => topKeys(e, i)} onClick={close}>
                {g.icon}
                {g.label}
              </a>
            ) : (
              <div
                key={g.label}
                className={`fx-nav-group ${menu.open === g.label ? 'is-open' : ''}`}
                onPointerEnter={(e) => hover(g.label, true, e.pointerType)}
                onPointerLeave={(e) => hover(g.label, false, e.pointerType)}
              >
                <button
                  id={`nav-btn-${slug(g.label)}`}
                  type="button"
                  className={isActive(g) ? 'is-active' : ''}
                  aria-haspopup="menu"
                  aria-expanded={menu.open === g.label}
                  aria-controls={`nav-menu-${slug(g.label)}`}
                  tabIndex={isMobile() || rov === i ? 0 : -1}
                  onFocus={() => setRov(i)}
                  onKeyDown={(e) => buttonKeys(e, g, i)}
                  onClick={(e) => {
                    clear();
                    if (e.detail === 0) focusAfterOpen.current = menu.open === g.label ? null : 'first';
                    dispatch({ type: 'click', group: g.label });
                  }}
                >
                  {g.icon}
                  {g.label}
                  <ChevronDown size={12} className="fx-nav-caret" aria-hidden />
                </button>
                <div id={`nav-menu-${slug(g.label)}`} data-menu={slug(g.label)} role="menu" aria-label={g.label} className={`fx-mega ${g.items.some((i) => i.section) ? 'has-sections' : ''} ${menu.open === g.label ? 'is-open' : ''}`} onKeyDown={(e) => menuKeys(e, g)}>
                  {g.items.map((it) => {
                    const on = active === it.to || active.startsWith(it.to + '/');
                    return (
                      <Fragment key={it.to}>
                      {it.section ? <div role="presentation" className="fx-mega-section">{it.section}</div> : null}
                      <a role="menuitem" tabIndex={-1} href={'#' + it.to} onClick={close} className={on ? 'is-active' : ''} aria-current={on ? 'page' : undefined}>
                        <span className="fx-mega-ico">{it.icon}</span>
                        <span>
                          <b>{it.label}</b>
                          {it.desc ? <small>{it.desc}</small> : null}
                        </span>
                        <ChevronRight size={14} className="fx-mega-chev" />
                      </a>
                      </Fragment>
                    );
                  })}
                </div>
              </div>
            ),
          )}
        </div>
        <div className="fx-nav-right">
          <button className="fx-palette-trigger" onClick={onPalette} aria-label="Search and commands" aria-keyshortcuts="Control+K Meta+K">
            <Search size={14} />
            <span>Search</span>
            <kbd>
              <Command size={11} />K
            </kbd>
          </button>
          <ThemeToggle />
          {right}
        </div>
      </div>
    </nav>
  );
}
