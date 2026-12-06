import { describe, expect, it } from 'vitest';
import { canMove, cliNetwork, isMacGuest, linkText, recoveryOn } from './macvm';

const vm = (request: unknown) => ({ request }) as never;

describe('macvm', () => {
  it('only moves machines created with an open network', () => {
    expect(canMove(vm({ network: { mode: 'user' } }))).toBe(true);
    expect(canMove(vm({ network: { mode: 'none' } }))).toBe(false);
    expect(canMove(vm({ apple: { usernet: {} } }))).toBe(false);
    expect(canMove(vm({ apple: { egress_allow: ['a.com'] } }))).toBe(false);
  });
  it('reads guest kind and recovery', () => {
    expect(isMacGuest(vm({ apple: { guest_os: 'macos', recovery: true } }))).toBe(true);
    expect(recoveryOn(vm({ apple: { guest_os: 'macos', recovery: true } }))).toBe(true);
    expect(recoveryOn(vm({}))).toBe(false);
  });
  it('describes the link and its command', () => {
    expect(linkText({ mode: 'off' })).toMatch(/Unplugged/);
    expect(cliNetwork('web', 'bridge', 'en0')).toBe('fluxctl vz network web bridge --interface en0');
    expect(cliNetwork('web', 'off')).toBe('fluxctl vz network web off');
  });
});
