// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// `GET|POST /v1/instancetypes`, `GET|DELETE /v1/instancetypes/{name}` and `GET|POST /v1/preferences`, `GET|DELETE /v1/preferences/{name}`:
// named machine sizes (vCPUs, memory, limits) and device defaults (disk bus, secure boot, TPM). The rules here are the daemon's
// (`fluxvm_core::instancetype`), so a form says what is wrong before the request; the daemon's own text is still shown if it refuses.

import { NO_HOST_LIMITS, type Limits as HostLimits } from './sizeLimits';

export interface Limits { net_mbit_limit?: number; net_pps_limit?: number; blk_mbit_limit?: number; blk_ops_limit?: number }
export interface TypeSpec { vcpus: number; memory_mib: number; max_vcpus?: number; max_memory_mib?: number; hugepages?: boolean; cpu_model?: string; limits?: Limits }
export interface InstanceType { name: string; version: number; description?: string; builtin?: boolean; created_at?: string; spec: TypeSpec }
export type DiskBus = 'scsi' | 'virtio-blk' | 'vhost-user-blk';
export interface PrefSpec { disk_bus?: DiskBus; nic_model?: string; secure_boot?: boolean; tpm?: boolean; firmware?: string }
export interface Preference { name: string; description?: string; builtin?: boolean; created_at?: string; spec: PrefSpec }

export const DISK_BUSES: DiskBus[] = ['virtio-blk', 'scsi', 'vhost-user-blk'];

/** `name:version`, the form every create body and `GET /v1/instancetypes/{name}` takes. */
export const refOf = (t: Pick<InstanceType, 'name' | 'version'>): string => `${t.name}:${t.version}`;

/** The name rule of the daemon: 1-63 of [A-Za-z0-9._-]. */
export function classNameProblem(name: string): string {
  if (!name) return 'Give it a name.';
  if (name.length > 63) return 'Use at most 63 characters.';
  if (!/^[A-Za-z0-9._-]+$/.test(name)) return 'Use letters, digits, dot, dash and underscore.';
  return '';
}

export function memoryWords(mib: number): string {
  if (mib >= 1024 && mib % 1024 === 0) return `${mib / 1024} GiB`;
  if (mib >= 1024) return `${(mib / 1024).toFixed(1)} GiB`;
  return `${mib} MiB`;
}

/** What a class sets, in one line: `2 vCPU, 4 GiB`. */
export const sizeWords = (s: TypeSpec): string => `${s.vcpus} vCPU, ${memoryWords(s.memory_mib)}`;

export interface TypeDraft {
  name: string; version: string; description: string; vcpus: string; memory_mib: string; max_vcpus: string; max_memory_mib: string;
  hugepages: boolean; cpu_model: string; net_mbit: string; net_pps: string; blk_mbit: string; blk_ops: string; replace: boolean;
}
export const emptyTypeDraft = (): TypeDraft => ({ name: '', version: '', description: '', vcpus: '2', memory_mib: '2048', max_vcpus: '', max_memory_mib: '', hugepages: false, cpu_model: '', net_mbit: '', net_pps: '', blk_mbit: '', blk_ops: '', replace: false });

/** A form pre-filled from a stored class, to save the next version of it. */
export function draftFrom(t: InstanceType): TypeDraft {
  const s = t.spec;
  const n = (v: number | undefined) => (v === undefined ? '' : String(v));
  return { name: t.name, version: '', description: t.description ?? '', vcpus: String(s.vcpus), memory_mib: String(s.memory_mib), max_vcpus: n(s.max_vcpus), max_memory_mib: n(s.max_memory_mib), hugepages: !!s.hugepages, cpu_model: s.cpu_model ?? '', net_mbit: n(s.limits?.net_mbit_limit), net_pps: n(s.limits?.net_pps_limit), blk_mbit: n(s.limits?.blk_mbit_limit), blk_ops: n(s.limits?.blk_ops_limit), replace: false };
}

const whole = (raw: string): number | null => (/^\d+$/.test(raw.trim()) ? Number(raw.trim()) : null);

/** Every problem the daemon would refuse the draft for, keyed by field, in the daemon's words. */
export function typeProblems(d: TypeDraft, limits: HostLimits = NO_HOST_LIMITS): Record<string, string> {
  const p: Record<string, string> = {};
  const name = classNameProblem(d.name);
  if (name) p.name = name;
  if (d.version.trim() && (whole(d.version) === null || whole(d.version)! < 1)) p.version = 'Versions start at 1. Leave it empty for the next free one.';
  const v = whole(d.vcpus);
  if (v === null || v < 1) p.vcpus = 'At least 1 vCPU.';
  else if (v > limits.vcpus) p.vcpus = limits.vcpus < NO_HOST_LIMITS.vcpus ? `At most ${limits.vcpus} vCPUs on this host.` : `At most ${limits.vcpus} vCPUs.`;
  const m = whole(d.memory_mib);
  if (m === null || m < 128) p.memory_mib = 'At least 128 MiB.';
  else if (m > limits.memoryMib) p.memory_mib = `At most ${limits.memoryMib} MiB, the memory of this host.`;
  if (d.max_vcpus.trim()) {
    const x = whole(d.max_vcpus);
    if (x === null || x > 255) p.max_vcpus = 'A whole number up to 255.';
    else if (x > limits.vcpus) p.max_vcpus = `At most ${limits.vcpus} vCPUs on this host.`;
    else if (v !== null && x < v) p.max_vcpus = 'The ceiling cannot be below the vCPUs.';
  }
  if (d.max_memory_mib.trim()) {
    const x = whole(d.max_memory_mib);
    if (x === null) p.max_memory_mib = 'A whole number of MiB.';
    else if (x > NO_HOST_LIMITS.memoryMib) p.max_memory_mib = `At most ${NO_HOST_LIMITS.memoryMib} MiB.`;
    else if (m !== null && x < m) p.max_memory_mib = 'The ceiling cannot be below the memory.';
  }
  for (const [k, raw] of [['net_mbit', d.net_mbit], ['net_pps', d.net_pps], ['blk_mbit', d.blk_mbit], ['blk_ops', d.blk_ops]] as const) {
    if (raw.trim() && (whole(raw) === null || whole(raw)! < 1)) p[k] = 'A whole number, at least 1, or leave it empty for no limit.';
  }
  return p;
}

/** The `POST /v1/instancetypes` body. Empty optional fields are left out so the daemon applies its own defaults. */
export function typeBody(d: TypeDraft): Record<string, unknown> {
  const spec: Record<string, unknown> = { vcpus: Number(d.vcpus), memory_mib: Number(d.memory_mib) };
  if (d.max_vcpus.trim()) spec.max_vcpus = Number(d.max_vcpus);
  if (d.max_memory_mib.trim()) spec.max_memory_mib = Number(d.max_memory_mib);
  if (d.hugepages) spec.hugepages = true;
  if (d.cpu_model.trim()) spec.cpu_model = d.cpu_model.trim();
  const limits: Limits = {};
  if (d.net_mbit.trim()) limits.net_mbit_limit = Number(d.net_mbit);
  if (d.net_pps.trim()) limits.net_pps_limit = Number(d.net_pps);
  if (d.blk_mbit.trim()) limits.blk_mbit_limit = Number(d.blk_mbit);
  if (d.blk_ops.trim()) limits.blk_ops_limit = Number(d.blk_ops);
  if (Object.keys(limits).length) spec.limits = limits;
  const body: Record<string, unknown> = { name: d.name.trim(), spec };
  if (d.version.trim()) body.version = Number(d.version);
  if (d.description.trim()) body.description = d.description.trim();
  if (d.replace) body.replace = true;
  return body;
}

/** A readable list of the limits a class sets (`network 100 Mbit/s`), or an empty string. */
export function limitsWords(l: Limits | undefined): string {
  if (!l) return '';
  return [l.net_mbit_limit ? `network ${l.net_mbit_limit} Mbit/s` : '', l.net_pps_limit ? `${l.net_pps_limit} packets/s` : '', l.blk_mbit_limit ? `disk ${l.blk_mbit_limit} Mbit/s` : '', l.blk_ops_limit ? `${l.blk_ops_limit} disk ops/s` : ''].filter(Boolean).join(', ');
}

export interface PrefDraft { name: string; description: string; disk_bus: '' | DiskBus; nic_model: string; secure_boot: '' | 'yes' | 'no'; tpm: '' | 'yes' | 'no'; firmware: string; replace: boolean }
export const emptyPrefDraft = (): PrefDraft => ({ name: '', description: '', disk_bus: '', nic_model: '', secure_boot: '', tpm: '', firmware: '', replace: false });
export function prefDraftFrom(p: Preference): PrefDraft {
  const yn = (v: boolean | undefined): '' | 'yes' | 'no' => (v === undefined ? '' : v ? 'yes' : 'no');
  return { name: p.name, description: p.description ?? '', disk_bus: p.spec.disk_bus ?? '', nic_model: p.spec.nic_model ?? '', secure_boot: yn(p.spec.secure_boot), tpm: yn(p.spec.tpm), firmware: p.spec.firmware ?? '', replace: false };
}
export function prefProblems(d: PrefDraft): Record<string, string> {
  const p: Record<string, string> = {};
  const name = classNameProblem(d.name);
  if (name) p.name = name;
  if (d.firmware.trim() && !d.firmware.trim().startsWith('/')) p.firmware = 'Use an absolute path on the node.';
  return p;
}
export function prefBody(d: PrefDraft): Record<string, unknown> {
  const spec: Record<string, unknown> = {};
  if (d.disk_bus) spec.disk_bus = d.disk_bus;
  if (d.nic_model.trim()) spec.nic_model = d.nic_model.trim();
  if (d.secure_boot) spec.secure_boot = d.secure_boot === 'yes';
  if (d.tpm) spec.tpm = d.tpm === 'yes';
  if (d.firmware.trim()) spec.firmware = d.firmware.trim();
  const body: Record<string, unknown> = { name: d.name.trim(), spec };
  if (d.description.trim()) body.description = d.description.trim();
  if (d.replace) body.replace = true;
  return body;
}
export function prefWords(s: PrefSpec): string {
  const yn = (v: boolean | undefined, w: string) => (v === undefined ? '' : `${w} ${v ? 'on' : 'off'}`);
  return [s.disk_bus ? `disk ${s.disk_bus}` : '', s.nic_model ? `NIC ${s.nic_model}` : '', yn(s.secure_boot, 'secure boot'), yn(s.tpm, 'TPM'), s.firmware ? 'custom firmware' : ''].filter(Boolean).join(', ');
}

/** The daemon's refusal in the person's terms when it is a role problem; otherwise its own text, unchanged. */
export function changeError(message: string): string {
  return /\badmin\b|403|forbidden/i.test(message) ? 'This needs an admin token or an admin user. You are signed in read-only.' : message;
}
