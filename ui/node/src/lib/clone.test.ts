// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { cloneBlockedReason } from './clone';

describe('cloneBlockedReason', () => {
  it('allows a stopped machine', () => expect(cloneBlockedReason('stopped')).toBeNull());
  it('blocks a running or paused machine and says why', () => {
    expect(cloneBlockedReason('running')).toMatch(/Stop the machine first \(it is running\)/);
    expect(cloneBlockedReason('paused')).toMatch(/it is paused/);
  });
});
