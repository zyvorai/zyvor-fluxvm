// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Pure helpers for the "Detected on this host" and "Host details" views. The types mirror the Rust structs in
// crates/fluxvm-core/src/detect.rs, host_details.rs and crates/fluxvm-api/src/environment_api.rs; the golden JSON in
// ui/dev/fixture/ (written by a Rust test) is what the mock serves and what environment.test.ts parses, so the two cannot drift.
import type { Tone } from './kube';

export type Finding = {
  /** `kubernetes`, `container-runtime` or `tool`. */
  kind: string;
  id: string;
  name: string;
  flavor?: string;
  version: string | null;
  /** `running`, `available`, `stopped`, `installed`. */
  state: string;
  detected_by: string[];
  managed_by: 'fluxvm' | 'host';
  studio: string;
  /** Kubernetes only: `healthy`, `unhealthy`, `unreachable`, `needs-login`, `not-checked`. */
  api?: string;
  nodes?: number;
  ready_nodes?: number;
  note?: string;
  units: { name: string; description: string | null; state: string }[];
  /** Admin only: empty for a read-only caller. */
  paths: { kind: string; path: string; mode: string | null; owner_uid: number | null }[];
};

export type EnvironmentView = {
  schema: number;
  platform: 'linux' | 'macos' | string;
  enabled: boolean;
  scanned_at: number;
  kubernetes: Finding[];
  runtimes: Finding[];
  summary: string[];
};

export type CpuLevel = { name: string; physical: number; logical: number };
export type HostDetails = {
  schema: number;
  platform: 'linux' | 'macos' | string;
  collected_at: number;
  system: { hostname: string | null; os_name: string | null; os_version: string | null; os_build: string | null; kernel: string | null; arch: string; model: string | null; uptime_secs: number | null; boot_time: number | null };
  cpu: { model: string | null; sockets: number | null; cores: number | null; threads: number | null; levels: CpuLevel[]; virt_extension: string; vm_flags: string[]; numa_nodes: number | null };
  memory: { total_bytes: number | null; available_bytes: number | null; swap_total_bytes: number | null; swap_free_bytes: number | null; hugepages_total: number | null; hugepage_size_bytes: number | null; pressure: string | null; pressure_pct: number | null };
  load: { one: number | null; five: number | null; fifteen: number | null; psi_cpu_pct: number | null; psi_io_pct: number | null };
  virtualization: { role: string; product: string | null; how: string };
  storage: { devices: { name: string; size_bytes: number; kind: string; removable: boolean; model: string | null }[]; volumes: { role: string; total_bytes: number; free_bytes: number; path: string | null }[] };
  network: { name: string; kind: string; state: string; speed_mbps: number | null; public: boolean; addresses: string[]; mac: string | null }[];
  pci: { class: string; name: string }[];
  tools: { name: string; state: string; version: string | null; required_by_config: boolean; path: string | null }[];
  power: { source: string; battery: boolean } | null;
  readiness: { verdict: 'ready' | 'ready-with-warnings' | 'not-ready' | string; summary: string; reasons: { severity: string; code: string; text: string }[] };
  linux: { kvm_present: boolean; kvm_accessible: boolean; iommu_groups: number; vfio_ready: boolean } | null;
  macos: { chip: string | null; hypervisor_framework: boolean; virtualization_framework: boolean; macos_guests: boolean; rosetta_installed: boolean; rosetta_for_linux_vms: boolean; nested_virtualization: string; thermal: string } | null;
  unknown: { section: string; reason: string }[];
};

export const hostFindings = (list: Finding[]): Finding[] => list.filter((f) => f.managed_by === 'host');
export const hostKube = (e: EnvironmentView): Finding[] => hostFindings(e.kubernetes);
/** Engines and VM runners (not client tools). */
export const hostRuntimes = (e: EnvironmentView): Finding[] => hostFindings(e.runtimes).filter((f) => f.kind === 'container-runtime');
export const hostTools = (e: EnvironmentView): Finding[] => hostFindings(e.runtimes).filter((f) => f.kind === 'tool');
export const fluxvmKube = (e: EnvironmentView): Finding[] => e.kubernetes.filter((f) => f.managed_by === 'fluxvm');
export const fluxvmEngine = (e: EnvironmentView): Finding | undefined => e.runtimes.find((f) => f.managed_by === 'fluxvm');

export const stateTone = (state: string): Tone => (state === 'running' ? 'ok' : state === 'available' ? 'info' : state === 'stopped' ? 'warn' : 'idle');
export const stateWord = (f: Pick<Finding, 'state'>): string => (f.state === 'available' ? 'socket present' : f.state);

/** `A`, `A and B`, `A, B and C`. */
export const joinNames = (names: string[]): string => (names.length <= 1 ? (names[0] ?? '') : `${names.slice(0, -1).join(', ')} and ${names[names.length - 1]}`);

export const machineWord = (platform: string): string => (platform === 'macos' ? 'Mac' : 'host');

/** What the Kubernetes page says about one cluster that FluxVM did not create. */
export const kubeGuidance = (f: Finding, ownClusters: number): string => {
  const base = `A ${f.name} cluster is ${f.state === 'running' ? 'running' : f.state === 'stopped' ? 'installed but stopped' : 'installed'} on this host. FluxVM did not create it, so it is shown read-only.`;
  return ownClusters === 0 ? `${base} Use fluxctl kube up to create one that FluxVM manages.` : base;
};

/** What the Docker page says when FluxVM has no engine VM. */
export const dockerGuidance = (e: EnvironmentView): string => {
  const names = hostRuntimes(e).map((f) => f.name);
  const mac = e.platform === 'macos';
  const found = names.length ? `${joinNames(names)} ${names.length === 1 ? 'was' : 'were'} found on this ${machineWord(e.platform)} (not managed by FluxVM${mac ? ', and Studio never starts or stops them' : ''}). ` : `No other container runtime was found on this ${machineWord(e.platform)}. `;
  return `No Docker engine VM. ${found}Create FluxVM's engine with fluxctl docker up, then docker build runs on it; builds appear here.`;
};

export const noKubeBody = (e: EnvironmentView | null): string => {
  if (!e) return 'Create one with fluxctl kube up. Its machines appear here and under Machines.';
  const h = hostKube(e);
  if (!h.length) return `FluxVM has made no Kubernetes cluster, and none was found on this ${machineWord(e.platform)}. Create one with fluxctl kube up; its machines appear here and under Machines.`;
  return `FluxVM has made no cluster of its own. ${joinNames(h.map((f) => f.name))} ${h.length === 1 ? 'is' : 'are'} present on this ${machineWord(e.platform)} and shown below, read-only. Create one FluxVM manages with fluxctl kube up.`;
};

/** How the request failed, in the words the UI shows. */
export const environmentProblem = (err: { status?: number; message: string }): { kind: 'old-daemon' | 'forbidden' | 'error'; text: string } => {
  if (err.status === 404) return { kind: 'old-daemon', text: 'This daemon is older than Studio: it cannot report what is installed on the host, so this section is unavailable. Upgrade the daemon (fluxctl upgrade) to see it.' };
  if (err.status === 403) return { kind: 'forbidden', text: 'Your role may not read this.' };
  return { kind: 'error', text: `Could not read what is installed on this host: ${err.message}` };
};

export const GIB = 1024 ** 3;
export const fmtBytes = (n: number | null | undefined): string => {
  if (n == null || !Number.isFinite(n) || n < 0) return 'unknown';
  if (n >= 1024 ** 4) return `${(n / 1024 ** 4).toFixed(1)} TiB`;
  if (n >= GIB) return `${n / GIB >= 100 ? Math.round(n / GIB) : (n / GIB).toFixed(1)} GiB`;
  if (n >= 1024 ** 2) return `${Math.round(n / 1024 ** 2)} MiB`;
  return `${Math.round(n / 1024)} KiB`;
};

export const fmtUptime = (secs: number | null | undefined): string => {
  if (secs == null) return 'unknown';
  const d = Math.floor(secs / 86400);
  const h = Math.floor((secs % 86400) / 3600);
  const m = Math.floor((secs % 3600) / 60);
  return d ? `${d}d ${h}h` : h ? `${h}h ${m}m` : `${m}m`;
};

/** Used fraction 0..1, or null when either number is unknown. */
export const usedFraction = (total: number | null | undefined, free: number | null | undefined): number | null => (total && free != null && total > 0 ? Math.min(1, Math.max(0, 1 - free / total)) : null);

export const barTone = (frac: number | null): Tone => (frac == null ? 'idle' : frac >= 0.9 ? 'bad' : frac >= 0.75 ? 'warn' : 'ok');

export const verdictTone = (v: string): Tone => (v === 'ready' ? 'ok' : v === 'ready-with-warnings' ? 'warn' : 'bad');
export const verdictWord = (v: string): string => (v === 'ready' ? 'Ready to run VMs' : v === 'ready-with-warnings' ? 'Ready, with warnings' : 'Not ready to run VMs');
export const severityTone = (s: string): Tone => (s === 'blocker' ? 'bad' : s === 'warning' ? 'warn' : 'info');

export const platformLabel = (d: Pick<HostDetails, 'platform' | 'system'>): string => `${d.platform === 'macos' ? 'macOS' : 'Linux'} ${d.system.arch}`;

/** The title of a machine: its name, falling back to a plain word. */
export const machineTitle = (d: HostDetails): string => d.system.hostname || (d.platform === 'macos' ? 'This Mac' : 'This host');

/** Plain text for a support ticket: facts only, no addresses or paths (the daemon redacts those for non-admins anyway). */
export const hostText = (d: HostDetails): string => {
  const s = d.system;
  const l = [`${machineTitle(d)}: ${s.os_name ?? '?'} ${s.os_version ?? ''}${s.os_build ? ` (${s.os_build})` : ''}, kernel ${s.kernel ?? '?'}, ${s.arch}${s.model ? `, ${s.model}` : ''}`, `Uptime: ${fmtUptime(s.uptime_secs)}`, `CPU: ${d.cpu.model ?? 'unknown'}, ${d.cpu.cores ?? '?'} cores / ${d.cpu.threads ?? '?'} threads${d.cpu.levels.length ? ` (${d.cpu.levels.map((x) => `${x.name} ${x.physical}`).join(', ')})` : ''}, virtualization: ${d.cpu.virt_extension}`, `Memory: ${fmtBytes(d.memory.total_bytes)} total, ${fmtBytes(d.memory.available_bytes)} available, swap ${fmtBytes(d.memory.swap_total_bytes)}${d.memory.pressure ? `, pressure ${d.memory.pressure}` : ''}`];
  for (const v of d.storage.volumes) l.push(`Disk (${v.role}): ${fmtBytes(v.free_bytes)} free of ${fmtBytes(v.total_bytes)}`);
  if (d.linux) l.push(`KVM: ${d.linux.kvm_present ? (d.linux.kvm_accessible ? 'present, accessible' : 'present, NOT accessible') : 'missing'}; IOMMU groups: ${d.linux.iommu_groups}; VFIO: ${d.linux.vfio_ready ? 'ready' : 'not ready'}`);
  if (d.macos) l.push(`Hypervisor.framework: ${d.macos.hypervisor_framework ? 'yes' : 'no'}; Virtualization.framework: ${d.macos.virtualization_framework ? 'yes' : 'no'}; Rosetta: ${d.macos.rosetta_installed ? 'installed' : 'not installed'}; nested virtualization: ${d.macos.nested_virtualization}`);
  l.push(`Machine type: ${d.virtualization.role}${d.virtualization.product ? ` (${d.virtualization.product})` : ''}`);
  for (const t of d.tools) l.push(`${t.name}: ${t.state === 'found' ? (t.version ?? 'found') : 'missing'}`);
  l.push(`Verdict: ${verdictWord(d.readiness.verdict)}. ${d.readiness.summary}`);
  for (const r of d.readiness.reasons) l.push(`  [${r.severity}] ${r.text}`);
  for (const u of d.unknown) l.push(`Unknown ${u.section}: ${u.reason}`);
  return l.join('\n');
};

/** One line for the Home card. */
export const environmentLine = (e: EnvironmentView): string => {
  const parts: string[] = [];
  for (const k of hostKube(e)) parts.push(`${k.name}${k.version ? ` ${k.version}` : ''} (${stateWord(k)})`);
  const rt = hostRuntimes(e).map((f) => f.name);
  if (rt.length) parts.push(joinNames(rt));
  return parts.join(' · ');
};
