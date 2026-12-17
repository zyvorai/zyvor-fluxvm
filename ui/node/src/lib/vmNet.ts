// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// What a machine's address and ports mean, and why a running machine may have no IP. The daemon reports a guest IP only
// when it can learn one; with user-mode (NAT) networking the guest has a private address the host cannot see, which is
// normal and not a fault. This turns the machine's network settings into plain words and the forwarded ports into the
// addresses you can actually use.

export interface PortFwd {
  host_port: number;
  guest_port: number;
  protocol?: string;
  guests?: boolean;
  host_addr?: string | null;
}

export interface VmNetLike {
  status: string;
  backend: string;
  guest_ip?: string | null;
  request?: { network?: unknown; apple?: { init_config?: unknown } };
}

export type NetMode = 'none' | 'user' | 'tap' | 'macvtap' | 'nat' | 'unknown';

export interface Reach {
  /** `127.0.0.1:2222` */
  addr: string;
  /** `22/tcp` inside the guest. */
  to: string;
  /** Plain label: `ssh`, `http`, or empty. */
  service: string;
  /** Whether it listens beyond this host (all interfaces) or only on loopback. */
  exposure: 'host-only' | 'network' | 'other-guests';
}

export interface NetInfo {
  mode: NetMode;
  modeLabel: string;
  /** What the mode means, for a tooltip. */
  modeHelp: string;
  address: string | null;
  reach: Reach[];
  /** Command to open a shell over a forwarded ssh port, when there is one. */
  ssh: string | null;
  /** Why there is no address, or null when there is one. */
  why: string | null;
}

const SERVICES: Record<number, string> = { 22: 'ssh', 80: 'http', 443: 'https', 3000: 'web', 5432: 'postgres', 3306: 'mysql', 6379: 'redis', 8080: 'http', 8443: 'https', 9090: 'metrics' };

export const forwardsOf = (vm: Pick<VmNetLike, 'request'>): PortFwd[] => {
  const n = vm.request?.network as { forwards?: PortFwd[] } | undefined;
  return Array.isArray(n?.forwards) ? n.forwards : [];
};

export function modeOf(vm: VmNetLike): NetMode {
  const n = vm.request?.network as { mode?: string } | undefined;
  const m = n?.mode;
  if (m === 'none' || m === 'user' || m === 'tap' || m === 'macvtap') return m;
  if (vm.backend === 'vz' || vm.request?.apple) return 'nat';
  return 'unknown';
}

const LABEL: Record<NetMode, [string, string]> = {
  none: ['No network', 'The machine has no network card, so nothing can reach it and it cannot reach out.'],
  user: ['User-mode NAT', 'User-mode networking: the guest sits behind a private NAT inside the hypervisor. It can reach out, but the host cannot see its address; you reach it through ports forwarded to the host.'],
  tap: ['Bridged (tap)', 'A virtual cable to a host bridge: the guest is a peer on that network and gets an address from its DHCP server.'],
  macvtap: ['Macvtap (LAN)', 'The guest gets its own MAC address directly on a physical network link, so it appears on your LAN as a separate device.'],
  nat: ['Apple NAT', 'Apple Virtualization NAT: the guest shares the Mac\'s connection and gets a private address from the host\'s DHCP.'],
  unknown: ['Network', 'This machine did not report how its network is set up.'],
};

export function reachOf(f: PortFwd): Reach {
  const loop = !f.host_addr || f.host_addr === '127.0.0.1' || f.host_addr === '::1';
  const addr = `${f.host_addr || '127.0.0.1'}:${f.host_port}`;
  return {
    addr: !f.host_addr ? `127.0.0.1:${f.host_port}` : addr,
    to: `${f.guest_port}/${f.protocol ?? 'tcp'}`,
    service: SERVICES[f.guest_port] ?? '',
    exposure: f.guests ? 'other-guests' : !f.host_addr ? 'network' : loop ? 'host-only' : 'network',
  };
}

export function describeNetwork(vm: VmNetLike): NetInfo {
  const mode = modeOf(vm);
  const [modeLabel, modeHelp] = LABEL[mode];
  const reach = forwardsOf(vm).map(reachOf);
  const sshFwd = forwardsOf(vm).find((f) => f.guest_port === 22 && (f.protocol ?? 'tcp') === 'tcp');
  const ssh = sshFwd ? `ssh -p ${sshFwd.host_port} <user>@${sshFwd.host_addr || '127.0.0.1'}` : null;
  const address = vm.guest_ip || null;
  let why: string | null = null;
  if (!address) {
    if (vm.status === 'creating' || vm.status === 'starting') why = 'Starting. An address appears once the guest has booted and asked for one.';
    else if (vm.status !== 'running') why = 'Not running. A running machine gets its address when it starts.';
    else if (mode === 'none') why = 'This machine has no network card, so it has no address.';
    else if (mode === 'user') why = reach.length ? 'User-mode networking gives the guest a private NAT address the host cannot see. Use the forwarded ports below.' : 'User-mode networking gives the guest a private NAT address the host cannot see, and no ports are forwarded, so it can reach out but nothing can reach it. Ports are forwarded when a machine is created.';
    else if (mode === 'macvtap') why = 'A macvtap guest has its own address on your LAN that the host cannot read. Look in your router\'s DHCP leases, or run the guest agent so FluxVM can report it.';
    else if (mode === 'tap') why = 'The guest has not reported an address yet. Bridged guests get one by DHCP; check that it booted and that the bridge has a DHCP server.';
    else if (mode === 'nat') why = 'The guest has not got a DHCP lease from the Mac yet. It can take a few seconds after boot.';
    else why = 'The daemon has no address for this machine yet.';
  }
  return { mode, modeLabel, modeHelp, address, reach, ssh, why };
}

/** One line for a table cell: the address, or a short reason ("NAT, use ports"). */
export function addressCell(n: NetInfo, status: string): { text: string; muted: boolean } {
  if (n.address) return { text: n.address, muted: false };
  if (status !== 'running') return { text: 'Not running', muted: true };
  if (n.mode === 'user') return { text: n.reach.length ? 'NAT: use ports' : 'NAT: no ports', muted: true };
  if (n.mode === 'none') return { text: 'No network', muted: true };
  return { text: 'Waiting for address', muted: true };
}
