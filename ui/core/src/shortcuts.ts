// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Keyboard shortcuts: single keys and two-key "go to" chords (press g, then a letter), as a pure function so it can be tested.

export interface Shortcut {
  keys: string[];
  label: string;
  group: 'General' | 'Go to';
}

export const SHORTCUTS: Shortcut[] = [
  { keys: ['⌘/Ctrl', 'K'], label: 'Search, jump to a page or machine, run a command', group: 'General' },
  { keys: ['/'], label: 'Open search', group: 'General' },
  { keys: ['?'], label: 'Show this list', group: 'General' },
  { keys: ['T'], label: 'Switch between dark and light', group: 'General' },
  { keys: ['Esc'], label: 'Close a menu, drawer or dialog', group: 'General' },
  { keys: ['G', 'H'], label: 'Home', group: 'Go to' },
  { keys: ['G', 'M'], label: 'Machines', group: 'Go to' },
  { keys: ['G', 'N'], label: 'Network', group: 'Go to' },
  { keys: ['G', 'E'], label: 'Events', group: 'Go to' },
  { keys: ['G', 'A'], label: 'Alerts', group: 'Go to' },
  { keys: ['G', 'K'], label: 'Kubernetes', group: 'Go to' },
];

export const GO: Record<string, string> = { h: '/', m: '/machines', n: '/network', e: '/events', a: '/alerts', k: '/kubernetes' };

export interface ChordState {
  pending: boolean;
  at: number;
}
export interface KeyInfo {
  key: string;
  meta?: boolean;
  ctrl?: boolean;
  alt?: boolean;
  /** Focus is in a text field, select, or contenteditable: shortcuts stay out of the way. */
  typing?: boolean;
}
export type ShortcutAction = { type: 'help' } | { type: 'search' } | { type: 'theme' } | { type: 'go'; to: string };

const CHORD_MS = 1200;

export function shortcut(s: ChordState, e: KeyInfo, now: number): { state: ChordState; action?: ShortcutAction } {
  const idle: ChordState = { pending: false, at: 0 };
  if (e.typing || e.meta || e.ctrl || e.alt) return { state: idle };
  const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
  if (s.pending && now - s.at <= CHORD_MS) {
    const to = GO[k];
    return to ? { state: idle, action: { type: 'go', to } } : { state: idle };
  }
  if (k === 'g') return { state: { pending: true, at: now } };
  if (e.key === '?') return { state: idle, action: { type: 'help' } };
  if (k === '/') return { state: idle, action: { type: 'search' } };
  if (k === 't') return { state: idle, action: { type: 'theme' } };
  return { state: idle };
}
