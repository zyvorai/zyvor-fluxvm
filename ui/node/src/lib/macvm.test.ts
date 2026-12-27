import { describe, expect, it } from 'vitest';
import { canMove, cliNetwork, isMacGuest, linkBadge, linkText, recoveryOn } from './macvm';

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

describe('network link badge', () => {
  const vm = (mode: string, status = 'running') => ({ status: status as never, request: { network: { mode } } as never });

  it('never says connected for a machine without a network card', () => {
    expect(linkBadge(vm('none'), { mode: 'default' }).label).toBe('no network card');
    expect(linkBadge(vm('user'), { mode: 'default', cards: 0 }).label).toBe('no network card');
    expect(linkText({ mode: 'default', cards: 0 }, vm('none'))).toMatch(/without a network card/);
  });

  it('does not claim a running machine is unplugged until the runner confirms it', () => {
    expect(linkBadge(vm('user'), { mode: 'off', applied: false, cards: 1 }).label).toBe('unplug not confirmed');
    expect(linkBadge(vm('user'), { mode: 'off', applied: true, cards: 1 }).label).toBe('unplugged');
    expect(linkBadge(vm('user', 'stopped'), { mode: 'off', applied: false }).label).toBe('unplugged');
  });
});
