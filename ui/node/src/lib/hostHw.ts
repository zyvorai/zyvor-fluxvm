// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The shapes and words of the Host hardware pages: `GET /v1/host/storage`, `/v1/host/mdev` (+ create and delete), `/v1/host/overview`,
// `/v1/host/apple/capabilities` and `/v1/host/apple/ipsw`, and the GPU bind and release bodies. Pure, so it is unit-tested.
import type { Tone } from './kube';

export const fmtBytes = (n: number | null | undefined): string => {
  if (n == null || !Number.isFinite(n)) return '—';
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  const i = Math.min(units.length - 1, n > 0 ? Math.floor(Math.log2(n) / 10) : 0);
  return `${+(n / 1024 ** i).toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
};

// ---- storage -------------------------------------------------------------------------------------------------------------------
export interface Usage { allocated_bytes: number; logical_bytes: number; files: number }
export interface StorageReport {
  volume: { path: string; total_bytes: number | null; free_bytes: number | null };
  vms: { vm_id: string; name: string; status: string; disk: Usage; other: Usage }[];
  branches: { id: string; name: string; usage: Usage }[];
  images: Usage;
  state_dir: Usage;
  note?: string;
}

export interface StorageRow { key: string; kind: 'machine' | 'branch' | 'images'; name: string; status: string; bytes: number }

/** Every consumer of space in one list, biggest first. A machine counts its disk and everything else in its folder. */
export function storageRows(r: StorageReport): StorageRow[] {
  const rows: StorageRow[] = [
    ...r.vms.map((v) => ({ key: `vm:${v.vm_id}`, kind: 'machine' as const, name: v.name, status: v.status, bytes: v.disk.allocated_bytes + v.other.allocated_bytes })),
    ...r.branches.map((b) => ({ key: `branch:${b.id}`, kind: 'branch' as const, name: b.name, status: 'saved', bytes: b.usage.allocated_bytes })),
  ];
  if (r.images.allocated_bytes > 0) rows.push({ key: 'images', kind: 'images', name: 'Downloaded base images', status: '', bytes: r.images.allocated_bytes });
  return rows.sort((a, b) => b.bytes - a.bytes || a.name.localeCompare(b.name));
}

/** Share of the volume that is used (0-100), or null when the daemon could not read the volume. */
export const volumeUsedPercent = (v: StorageReport['volume']): number | null =>
  v.total_bytes && v.free_bytes != null && v.total_bytes > 0 ? Math.round(((v.total_bytes - v.free_bytes) / v.total_bytes) * 100) : null;

/** Plain-words state of the free space; the daemon refuses new machines when it runs out. */
export function volumeTone(percentUsed: number | null): 'ok' | 'warn' | 'bad' | 'info' {
  if (percentUsed == null) return 'info';
  return percentUsed >= 95 ? 'bad' : percentUsed >= 85 ? 'warn' : 'ok';
}

// ---- mediated devices ----------------------------------------------------------------------------------------------------------
export interface MdevType { id: string; name?: string; description?: string; device_api?: string; available_instances: number; framebuffer_mib?: number; mig?: { slices: number; memory_gib: number } }
export interface MdevParent { parent: string; pci: boolean; vendor_id?: number; device_id?: number; numa_node?: number; types: MdevType[] }
export interface MdevInstance { uuid: string; parent: string; type_id: string; iommu_group?: number; allocated: boolean; held: boolean }
export interface MdevInventory { parents: MdevParent[]; instances: MdevInstance[] }

/** The older mock and some hosts answer `{types: []}`: read what is there, never invent. */
export const mdevOf = (d: unknown): MdevInventory => {
  const o = (d && typeof d === 'object' ? d : {}) as Partial<MdevInventory>;
  return { parents: Array.isArray(o.parents) ? o.parents : [], instances: Array.isArray(o.instances) ? o.instances : [] };
};

/** Why an instance cannot be removed now (the daemon refuses it), or null. */
export const mdevBusy = (i: Pick<MdevInstance, 'allocated' | 'held'>): string | null =>
  i.allocated ? 'A machine lists this device.' : i.held ? 'A process has this device open.' : null;

export const MDEV_UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export interface MdevDraft { parent: string; type: string; uuid: string }
/** The create form's problem in words, or ''. The UUID is optional: the daemon makes one, and a retry with the same UUID is safe. */
export function mdevProblem(d: MdevDraft, inv: MdevInventory): string {
  if (!d.parent) return 'Choose the device that creates it.';
  const p = inv.parents.find((x) => x.parent === d.parent);
  if (!p) return `${d.parent} is not a mediated-device parent on this host.`;
  if (!d.type) return 'Choose a type.';
  const t = p.types.find((x) => x.id === d.type);
  if (!t) return `${d.parent} has no type ${d.type}.`;
  if (t.available_instances < 1) return `${d.parent} has no ${d.type} instance left.`;
  if (d.uuid.trim() && !MDEV_UUID.test(d.uuid.trim())) return 'The UUID must look like 6b2f7b0e-2f0a-4a77-9a3e-0d5f5e9f1c11, or be left empty.';
  return '';
}
export const mdevBody = (d: MdevDraft): { parent: string; type: string; uuid?: string } => ({ parent: d.parent, type: d.type, ...(d.uuid.trim() ? { uuid: d.uuid.trim().toLowerCase() } : {}) });
export const typeLabel = (t: MdevType): string => [t.name ?? t.id, t.framebuffer_mib ? `${t.framebuffer_mib} MiB video memory` : '', `${t.available_instances} left`].filter(Boolean).join(' · ');

// ---- GPU bind / release --------------------------------------------------------------------------------------------------------
export const BDF = /^[0-9a-f]{4}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]$/i;
/** `vram_gib` is optional; empty means "do not record one". */
export function gpuBindBody(bdf: string, vram: string): { bdf: string; vram_gib?: number } {
  const n = Number(vram);
  return { bdf: bdf.trim().toLowerCase(), ...(vram.trim() && Number.isInteger(n) && n > 0 ? { vram_gib: n } : {}) };
}
export const vramProblem = (vram: string): string => (!vram.trim() || (Number.isInteger(Number(vram)) && Number(vram) > 0 && Number(vram) <= 4096) ? '' : 'Video memory is a whole number of GiB, such as 24.');
/** The two-step confirmation: the device address typed again. */
export const typedMatches = (typed: string, expected: string): boolean => !!expected && typed.trim().toLowerCase() === expected.trim().toLowerCase();

export const BIND_WARNING = 'Binding moves the device and every other function in its IOMMU group off the host driver, to vfio-pci. The host loses them (including any display on them) until you release them, and a driver that is in use may refuse to let go.';
export const RELEASE_WARNING = 'Releasing hands the whole IOMMU group back to the host. A machine that holds the group blocks it.';

// ---- Apple host ----------------------------------------------------------------------------------------------------------------
export interface Capability { feature: string; supported: boolean; note: string; min_macos: number; available_here: boolean | null; reason: string | null }
export interface CapabilityReport { os_version: string | null; probed: boolean; items: Capability[] }
export const capabilityOf = (d: unknown): CapabilityReport => {
  const o = (d && typeof d === 'object' ? d : {}) as Partial<CapabilityReport>;
  return { os_version: o.os_version ?? null, probed: !!o.probed, items: Array.isArray(o.items) ? o.items : [] };
};
export const capabilityWord = (c: Capability): { tone: Tone; text: string } =>
  c.available_here === true ? { tone: 'ok', text: 'available' } : c.available_here === false ? { tone: 'bad', text: 'not here' } : c.supported ? { tone: 'idle', text: 'not checked' } : { tone: 'bad', text: 'unsupported' };

export interface IpswStatus { url: string; build_version: string; os_version: string; supported: boolean; min_cpus?: number | null; min_memory_bytes?: number | null; downloaded: boolean; path?: string }
export const IPSW_SIZE_WARNING = 'The restore image is about 25 GB. It downloads into the node\'s image cache and can be resumed, so it is safe to stop and ask again.';

export interface Overview {
  daemon: { version: string; uptime_seconds: number | null };
  host: { os_version?: string | null; cpu_count?: number | null; memory_total_mib?: number | null; memory_available_mib?: number | null; memory_pressure?: string | null; nested_virtualization?: boolean | null; rosetta?: string | null };
  vms: { total: number; by_status: Record<string, number>; by_backend: Record<string, number> };
  branches: number;
  usage: { vm_id: string; name: string; status: string | null; cpu_seconds_total: number; rss_bytes: number }[];
  helpers: Record<string, boolean>;
  networking?: { vm_networking_entitlement?: boolean | null; netobs_enabled?: boolean };
}
export const uptimeWord = (s: number | null | undefined): string => {
  if (s == null) return '—';
  if (s < 90) return `${Math.round(s)} s`;
  if (s < 5400) return `${Math.round(s / 60)} min`;
  return s < 172800 ? `${+(s / 3600).toFixed(1)} h` : `${Math.round(s / 86400)} days`;
};
