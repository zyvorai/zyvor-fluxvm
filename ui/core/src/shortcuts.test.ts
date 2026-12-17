// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { shortcut, type ChordState } from './shortcuts';

const idle: ChordState = { pending: false, at: 0 };

describe('shortcut', () => {
  it('? opens help, / opens search, t switches theme', () => {
    expect(shortcut(idle, { key: '?' }, 0).action).toEqual({ type: 'help' });
    expect(shortcut(idle, { key: '/' }, 0).action).toEqual({ type: 'search' });
    expect(shortcut(idle, { key: 't' }, 0).action).toEqual({ type: 'theme' });
  });
  it('g then a letter goes to a page, but only within a moment', () => {
    const a = shortcut(idle, { key: 'g' }, 1000);
    expect(a.state.pending).toBe(true);
    expect(shortcut(a.state, { key: 'm' }, 1500).action).toEqual({ type: 'go', to: '/machines' });
    expect(shortcut(a.state, { key: 'm' }, 5000).action).toBeUndefined();
  });
  it('an unknown second key cancels the chord', () => {
    const a = shortcut(idle, { key: 'g' }, 0);
    const b = shortcut(a.state, { key: 'z' }, 100);
    expect(b.action).toBeUndefined();
    expect(b.state.pending).toBe(false);
  });
  it('stays out of the way while typing and with modifier keys', () => {
    expect(shortcut(idle, { key: 't', typing: true }, 0).action).toBeUndefined();
    expect(shortcut(idle, { key: 'k', meta: true }, 0).action).toBeUndefined();
    expect(shortcut(idle, { key: 't', ctrl: true }, 0).action).toBeUndefined();
  });
});
