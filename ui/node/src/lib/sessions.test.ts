// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { otherSessions, parseSessions, secToMs } from './sessions';

describe('own sessions', () => {
  const body = { sessions: [{ id: 'aaaa', created: 10, last_seen: 20, current: true }, { id: 'bbbb', created: 5, last_seen: 6, current: false }, { nope: 1 }, null] };
  it('keeps well-formed rows only and carries no secret fields', () => {
    const r = parseSessions(body);
    expect(r.map((s) => s.id)).toEqual(['aaaa', 'bbbb']);
    expect(Object.keys(r[0]!).sort()).toEqual(['created', 'current', 'id', 'last_seen']);
  });
  it('tolerates a missing or odd body', () => {
    expect(parseSessions(null)).toEqual([]);
    expect(parseSessions({ sessions: 'x' })).toEqual([]);
  });
  it('"sign out others" targets everything but the current session', () => {
    expect(otherSessions(parseSessions(body)).map((s) => s.id)).toEqual(['bbbb']);
  });
  it('converts seconds to ms', () => expect(secToMs(2)).toBe(2000));
});
