// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { crumbsFor } from './crumbs';
import { NAV } from './nav';

describe('crumbsFor', () => {
  it('has none on Home', () => expect(crumbsFor('/', NAV)).toEqual([]));
  it('names the group when it has several pages', () => {
    expect(crumbsFor('/network', NAV)).toEqual([{ label: 'Home', to: '/' }, { label: 'Platform' }, { label: 'Network', to: '/network' }]);
  });
  it('skips a group that is just one page', () => {
    expect(crumbsFor('/machines', NAV).map((c) => c.label)).toEqual(['Home', 'Machines']);
  });
  it('adds the machine name or id for a detail page', () => {
    expect(crumbsFor('/machines/vm-1', NAV, 'web-01').map((c) => c.label)).toEqual(['Home', 'Machines', 'web-01']);
    expect(crumbsFor('/sandboxes/abc', NAV).map((c) => c.label)).toEqual(['Home', 'Agents', 'Agent sandboxes', 'abc']);
  });
  it('has none for a route it does not know', () => expect(crumbsFor('/nope', NAV)).toEqual([]));
});
