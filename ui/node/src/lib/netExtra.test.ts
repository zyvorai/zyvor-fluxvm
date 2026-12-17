// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { NO_REMOTE, identityValid, isCidr, refreshedWord, remoteBody, remoteProblem, splitCidrs } from './netExtra';

describe('remote identities', () => {
  it('checks CIDRs', () => {
    for (const ok of ['10.1.0.0/16', '0.0.0.0/0', '2001:db8::/32', '10.0.0.1/32']) expect(isCidr(ok), ok).toBe(true);
    for (const bad of ['10.1.0.0', '10.1.0.0/33', '300.1.1.1/8', '10.0.0.0/8/8', 'web/24', '2001:db8::/129', '']) expect(isCidr(bad), bad).toBe(false);
  });
  it('splits on commas and spaces', () => expect(splitCidrs('10.0.0.0/8, 10.1.0.0/16\n192.168.0.0/24')).toEqual(['10.0.0.0/8', '10.1.0.0/16', '192.168.0.0/24']));
  it('says what to fix', () => {
    expect(remoteProblem(NO_REMOTE)).toMatch(/identity/);
    expect(remoteProblem({ identity: '5000', cidrs: '' })).toMatch(/at least one/);
    expect(remoteProblem({ identity: '5000', cidrs: '10.0.0.0/8 nope' })).toMatch(/nope is not a CIDR/);
    expect(remoteProblem({ identity: '0', cidrs: '10.0.0.0/8' })).toMatch(/identity/);
    expect(remoteProblem({ identity: '5000', cidrs: '10.0.0.0/8' })).toBe('');
  });
  it('builds the body with a numeric identity', () => expect(remoteBody({ identity: '5000', cidrs: '10.0.0.0/8, 10.1.0.0/16' })).toEqual({ identity: 5000, cidrs: ['10.0.0.0/8', '10.1.0.0/16'] }));
  it('only a whole 32-bit number is an identity', () => {
    expect(identityValid('4294967295')).toBe(true);
    expect(identityValid('4294967296')).toBe(false);
    expect(identityValid('1e3')).toBe(false);
  });
});

describe('refresh dns', () => {
  it('words the reply', () => {
    expect(refreshedWord({ refreshed: 0 })).toMatch(/No DNS/);
    expect(refreshedWord({ refreshed: 1 })).toBe('1 DNS-based policy was refreshed.');
    expect(refreshedWord({ refreshed: ['a', 'b'] })).toBe('2 DNS-based policies were refreshed.');
    expect(refreshedWord(null)).toMatch(/No DNS/);
  });
});
