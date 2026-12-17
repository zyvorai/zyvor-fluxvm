// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { diskUsedPercent, unusedVolumes } from './macDisk';

describe('mac disk', () => {
  it('computes the used share, or nothing when the volume is unreadable', () => {
    expect(diskUsedPercent({ free_bytes: 250, total_bytes: 1000 })).toBe(75);
    expect(diskUsedPercent({ free_bytes: null, total_bytes: 1000 })).toBeNull();
    expect(diskUsedPercent({ free_bytes: 0, total_bytes: 0 })).toBeNull();
  });
  it('lists the volumes nothing uses', () => {
    const v = [{ name: 'cache', bytes: 5, used_by: [] }, { name: 'data', bytes: 9, used_by: ['ci-1'] }];
    expect(unusedVolumes(v).map((x) => x.name)).toEqual(['cache']);
  });
});
