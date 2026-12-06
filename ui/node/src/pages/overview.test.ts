// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { failedVms } from './Overview';

describe('failedVms', () => {
  it('is the one list behind both the count and the card', () => {
    const vms = [
      { name: 'ok', status: 'running', error: null },
      { name: 'dead', status: 'failed', error: null },
      { name: 'hurt', status: 'stopped', error: 'disk full' },
    ];
    expect(failedVms(vms).map((v) => v.name)).toEqual(['dead', 'hurt']);
  });
});
