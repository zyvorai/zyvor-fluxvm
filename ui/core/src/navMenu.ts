// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The open/close rules of the top-bar menus as a pure state machine, so they can be tested without a browser.
//
// - A click always leaves the menu visibly open (it "pins" it) and a second click closes it. A hover-opened menu that is
//   then clicked stays open instead of flipping shut, which was the "Machines did not open" bug.
// - Hover (mouse only) opens a menu unpinned and leaves close it again; a pinned menu ignores the pointer leaving.
// - Escape, a click or tap outside, navigation and focus leaving the menu all close it.

export interface MenuState {
  open: string | null;
  pinned: boolean;
}
export type MenuEvent =
  | { type: 'hoverEnter'; group: string }
  | { type: 'hoverLeave'; group: string }
  | { type: 'click'; group: string }
  | { type: 'keyOpen'; group: string }
  | { type: 'close' };

export const CLOSED: MenuState = { open: null, pinned: false };

export function menuReduce(s: MenuState, e: MenuEvent): MenuState {
  switch (e.type) {
    case 'hoverEnter':
      return s.pinned && s.open === e.group ? s : { open: e.group, pinned: false };
    case 'hoverLeave':
      return s.open === e.group && !s.pinned ? CLOSED : s;
    case 'click':
      return s.open === e.group && s.pinned ? CLOSED : { open: e.group, pinned: true };
    case 'keyOpen':
      return { open: e.group, pinned: true };
    case 'close':
      return s.open === null ? s : CLOSED;
  }
}

/** Where arrow keys move inside a list of `count` items (a menu, or the top-level buttons). `null` when the key means nothing here. */
export function moveIndex(key: string, current: number, count: number, vertical = true): number | null {
  if (count <= 0) return null;
  const next = vertical ? 'ArrowDown' : 'ArrowRight';
  const prev = vertical ? 'ArrowUp' : 'ArrowLeft';
  if (key === next) return (current + 1) % count;
  if (key === prev) return (current - 1 + count) % count;
  if (key === 'Home') return 0;
  if (key === 'End') return count - 1;
  return null;
}
