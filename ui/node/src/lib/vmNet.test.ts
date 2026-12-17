// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { addressCell, describeNetwork, modeOf, reachOf } from './vmNet';

const vm = (over: Record<string, unknown> = {}) => ({ status: 'running', backend: 'qemu', guest_ip: null, request: { network: { mode: 'user', forwards: [{ host_port: 2222, guest_port: 22, host_addr: '127.0.0.1' }, { host_port: 8080, guest_port: 80 }] } }, ...over });

describe('describeNetwork', () => {
  it('explains why a running user-mode machine has no IP and shows the forwarded ssh port', () => {
    const n = describeNetwork(vm());
    expect(n.mode).toBe('user');
    expect(n.address).toBeNull();
    expect(n.why).toMatch(/private NAT address the host cannot see/);
    expect(n.ssh).toBe('ssh -p 2222 <user>@127.0.0.1');
    expect(n.reach.map((r) => r.addr)).toEqual(['127.0.0.1:2222', '127.0.0.1:8080']);
    expect(addressCell(n, 'running')).toEqual({ text: 'NAT: use ports', muted: true });
  });
  it('says so when user-mode has no forwards at all', () => {
    const n = describeNetwork(vm({ request: { network: { mode: 'user' } } }));
    expect(n.why).toMatch(/no ports are forwarded/);
    expect(addressCell(n, 'running').text).toBe('NAT: no ports');
  });
  it('shows the address and no explanation when the daemon knows it', () => {
    const n = describeNetwork(vm({ guest_ip: '10.0.0.7', request: { network: { mode: 'tap' } } }));
    expect(n).toMatchObject({ mode: 'tap', address: '10.0.0.7', why: null, ssh: null });
    expect(addressCell(n, 'running').text).toBe('10.0.0.7');
  });
  it('a stopped machine has no address yet, by design', () => {
    const n = describeNetwork(vm({ status: 'stopped' }));
    expect(n.why).toMatch(/Not running/);
    expect(addressCell(n, 'stopped').text).toBe('Not running');
  });
  it('covers no network, macvtap, bridged waiting and Apple NAT', () => {
    expect(describeNetwork(vm({ request: { network: { mode: 'none' } } })).why).toMatch(/no network card/);
    expect(describeNetwork(vm({ request: { network: { mode: 'macvtap' } } })).why).toMatch(/LAN/);
    expect(describeNetwork(vm({ request: { network: { mode: 'tap' } } })).why).toMatch(/DHCP/);
    expect(modeOf({ status: 'running', backend: 'vz', request: {} })).toBe('nat');
    expect(describeNetwork({ status: 'running', backend: 'vz', request: {} }).why).toMatch(/DHCP lease/);
  });
  it('knows who can reach a forward', () => {
    expect(reachOf({ host_port: 1, guest_port: 22 }).exposure).toBe('network');
    expect(reachOf({ host_port: 1, guest_port: 22, host_addr: '127.0.0.1' }).exposure).toBe('host-only');
    expect(reachOf({ host_port: 1, guest_port: 22, guests: true }).exposure).toBe('other-guests');
    expect(reachOf({ host_port: 1, guest_port: 5432 }).service).toBe('postgres');
  });
});
