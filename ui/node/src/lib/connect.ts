// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// How to reach a machine: the commands that work for it, built from what the daemon knows. Pure, so it can be tested.

export interface Forward {
  host_port: number;
  guest_port: number;
  guests?: boolean;
}

export interface ConnectVm {
  id: string;
  name: string;
  status: string;
  backend: string;
  guest_ip?: string | null;
  request?: { network?: unknown; cloud_init?: { user?: string; ssh_authorized_keys?: string[] } | null; apple?: { usernet?: unknown; guest_os?: string } | null };
}

export interface Route {
  key: string;
  title: string;
  /** What to type, or '' when this route is not possible now. */
  command: string;
  note: string;
  /** False when something is missing, with `note` saying what. */
  ready: boolean;
}

/** A word safe in a shell as is; anything else is single-quoted. */
export const shq = (s: string): string => (/^[A-Za-z0-9_.@:/=+-]+$/.test(s) ? s : `'${s.replace(/'/g, `'\\''`)}'`);

export const forwardsOf = (vm: ConnectVm): Forward[] => {
  const f = (vm.request?.network as { forwards?: Forward[] } | undefined)?.forwards;
  return Array.isArray(f) ? f.filter((x) => Number.isInteger(x?.host_port) && Number.isInteger(x?.guest_port)) : [];
};

/** The caller's own keys. The daemon adds one of its own (`fluxvm-sandbox`), which nobody else can log in with. */
const ownKeys = (vm: ConnectVm): string[] => (vm.request?.cloud_init?.ssh_authorized_keys ?? []).filter((k) => !/\sfluxvm-sandbox$/.test(k));

/** The login the CLI would use: the user cloud-init created, else its default account when given keys, else root. */
export const loginOf = (vm: ConnectVm): string => vm.request?.cloud_init?.user?.trim() || (ownKeys(vm).length ? 'cloud' : 'root');

/** Why an SSH key login cannot be expected to work, from how the machine was created. */
const loginGap = (vm: ConnectVm): string =>
  vm.request?.apple?.guest_os === 'macos' || ownKeys(vm).length
    ? ''
    : 'This machine was created without an SSH key, so this works only if its image already has one for you.';

const isIp = (s?: string | null): s is string => !!s && /^[0-9a-fA-F:.]+$/.test(s);

/** The ways in, best first. `host` is where this browser reached the daemon (the machine running FluxVM). */
export function connectRoutes(vm: ConnectVm, host: string): Route[] {
  const running = vm.status === 'running';
  const user = loginOf(vm);
  const sshd = 'The guest needs sshd and a key from its cloud-init (or a password).';
  const out: Route[] = [];
  // A usernet guest's address exists only inside its own NAT.
  const usernet = !!vm.request?.apple?.usernet;
  const ip = isIp(vm.guest_ip) && !usernet ? vm.guest_ip : '';
  const fwd22 = forwardsOf(vm).some((f) => f.guest_port === 22);
  const gap = loginGap(vm);
  out.push({
    key: 'cli',
    title: 'From the machine running FluxVM',
    command: running && (ip || fwd22 || usernet) ? `fluxctl ssh ${shq(vm.id)}${user === 'root' ? '' : ` -l ${shq(user)}`}` : '',
    ready: running && !!(ip || fwd22) && !gap,
    note: !running ? 'Start the machine first.' : gap ? gap : ip ? `Uses the machine's address (${ip}). ${sshd}` : fwd22 ? `Uses its published SSH port on this machine. ${sshd}` : usernet ? "Works if the guest's sshd answers on vsock (systemd 256 or newer); otherwise publish port 22 when creating the machine." : 'The machine has no address yet; it is still starting.',
  });
  out.push({
    key: 'ssh',
    title: 'Plain OpenSSH to its address',
    command: running && ip ? `ssh ${shq(user)}@${ip}` : '',
    ready: running && !!ip && !gap,
    note: !running ? 'Start the machine first.' : usernet ? "This machine is on user-mode networking: its address exists only inside its own NAT." : gap ? gap : ip ? `Works from the machine that runs FluxVM, which can route to ${ip}. Other computers usually cannot reach a private address like that one.` : 'No address yet.',
  });
  for (const f of forwardsOf(vm).filter((x) => x.guest_port === 22)) {
    out.push({
      key: `fwd-${f.host_port}`,
      title: `Through the published port ${f.host_port}`,
      command: running ? `ssh -p ${f.host_port} ${shq(user)}@${shq(host)}` : '',
      ready: running && !gap,
      note: running ? gap || `Port ${f.host_port} on ${host} forwards to the machine's port 22${f.guests ? ' (also for other guests)' : ''}. Reachable from wherever that port is reachable, so only expose it on a network you trust, and use keys, not passwords.` : 'Start the machine first.',
    });
  }
  out.push({
    key: 'fleet',
    title: 'From anywhere, through your fleet’s central',
    command: `fluxctl fleet ssh ${shq(vm.name)}${user === 'root' ? '' : ` -l ${shq(user)}`}`,
    ready: true,
    note: 'Central checks who you are, allows only the ports its policy lists and closes idle tunnels; no port on this Mac is opened. Needs this Mac enrolled in a fleet.',
  });
  return out;
}

/**
 * How this machine's screen is reached: a `vz` guest through screenshots and input events, a QEMU machine through its VNC
 * server (a browser VNC client over the daemon's ticketed bridge). Null when there is nothing to show now.
 */
export type DisplayKind = 'screenshot' | 'vnc';
export const displayKind = (vm: Pick<ConnectVm, 'backend' | 'status'>): DisplayKind | null =>
  vm.status !== 'running' ? null : vm.backend === 'vz' ? 'screenshot' : vm.backend === 'qemu' ? 'vnc' : null;

/** Whether a Display tab is worth showing at all for this backend (it explains itself when the machine is stopped). */
export const hasDisplayTab = (vm: Pick<ConnectVm, 'backend'>): boolean => vm.backend === 'vz' || vm.backend === 'qemu';

/** Only these backends have live migration; the daemon answers 400 for the others. */
export const hasMigrationTab = (vm: Pick<ConnectVm, 'backend'>): boolean => vm.backend === 'qemu' || vm.backend === 'cloud-hypervisor';
/** Only QEMU reports progress (Cloud Hypervisor's send-migration is fire-and-forget). */
export const hasMigrationStatus = (backend?: string): boolean => backend === 'qemu';

/** `http://host:port` for a published port that is plausibly a web server, so the table can offer a link. */
export const WEB_PORTS = [80, 443, 3000, 5000, 8000, 8080, 8443, 8888, 9000];
export const webUrl = (f: Forward, host: string): string | null =>
  WEB_PORTS.includes(f.guest_port) ? `${f.guest_port === 443 || f.guest_port === 8443 ? 'https' : 'http'}://${host}:${f.host_port}/` : null;
