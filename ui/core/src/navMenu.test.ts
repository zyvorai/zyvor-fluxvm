// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { CLOSED, menuReduce, moveIndex, type MenuEvent, type MenuState } from './navMenu';

const run = (...evs: MenuEvent[]): MenuState => evs.reduce(menuReduce, CLOSED);

describe('menuReduce', () => {
  it('a click opens, pinned, and a second click closes', () => {
    expect(run({ type: 'click', group: 'Machines' })).toEqual({ open: 'Machines', pinned: true });
    expect(run({ type: 'click', group: 'Machines' }, { type: 'click', group: 'Machines' })).toEqual(CLOSED);
  });
  it('a click on a hover-opened menu keeps it open instead of toggling it shut', () => {
    const s = run({ type: 'hoverEnter', group: 'Platform' }, { type: 'click', group: 'Platform' });
    expect(s).toEqual({ open: 'Platform', pinned: true });
  });
  it('hover opens and leaving closes, unless the menu was pinned', () => {
    expect(run({ type: 'hoverEnter', group: 'A' }, { type: 'hoverLeave', group: 'A' })).toEqual(CLOSED);
    expect(run({ type: 'click', group: 'A' }, { type: 'hoverLeave', group: 'A' }).open).toBe('A');
  });
  it('hovering another group moves the open menu; leaving a group that is not open does nothing', () => {
    const s = run({ type: 'hoverEnter', group: 'A' }, { type: 'hoverEnter', group: 'B' }, { type: 'hoverLeave', group: 'A' });
    expect(s).toEqual({ open: 'B', pinned: false });
  });
  it('hovering the pinned group does not unpin it', () => {
    expect(run({ type: 'click', group: 'A' }, { type: 'hoverEnter', group: 'A' })).toEqual({ open: 'A', pinned: true });
  });
  it('keyboard open pins; close always closes (escape, outside click, navigation, focus leaving)', () => {
    expect(run({ type: 'keyOpen', group: 'A' })).toEqual({ open: 'A', pinned: true });
    expect(run({ type: 'keyOpen', group: 'A' }, { type: 'close' })).toEqual(CLOSED);
    expect(run({ type: 'close' })).toBe(CLOSED);
  });
});

describe('moveIndex', () => {
  it('wraps with the arrow keys', () => {
    expect(moveIndex('ArrowDown', 2, 3)).toBe(0);
    expect(moveIndex('ArrowUp', 0, 3)).toBe(2);
    expect(moveIndex('ArrowRight', 0, 4, false)).toBe(1);
    expect(moveIndex('ArrowLeft', 0, 4, false)).toBe(3);
  });
  it('Home and End jump; other keys and empty lists mean nothing', () => {
    expect(moveIndex('Home', 2, 5)).toBe(0);
    expect(moveIndex('End', 0, 5)).toBe(4);
    expect(moveIndex('a', 0, 5)).toBeNull();
    expect(moveIndex('ArrowLeft', 0, 5)).toBeNull();
    expect(moveIndex('ArrowDown', 0, 0)).toBeNull();
  });
});
