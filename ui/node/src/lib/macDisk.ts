// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The shape of `GET /v1/mac/disk` (schema 1): disk used by macOS images, instances and named volumes, and a preview of what a prune
// would free. Read-only: the daemon deletes nothing here; it hands back the `fluxctl mac system` commands.
export interface MacDisk {
  schema: number;
  disk: { free_bytes: number | null; total_bytes: number | null };
  images_bytes: number;
  instances: { count: number; bytes: number; stopped: { name: string; bytes: number }[] };
  volumes: { name: string; bytes: number; used_by: string[] }[];
  prune_preview: { would_free_bytes: number; with_volumes_would_free_bytes: number; note: string };
  fluxctl: { df: string; prune_preview: string; prune: string };
}

/** Used share of the volume (0-100), or null when the daemon could not read it. */
export const diskUsedPercent = (d: MacDisk['disk']): number | null =>
  d.total_bytes && d.free_bytes != null && d.total_bytes > 0 ? Math.round(((d.total_bytes - d.free_bytes) / d.total_bytes) * 100) : null;

/** Volumes no instance uses: the ones `prune --volumes` would remove. */
export const unusedVolumes = (v: MacDisk['volumes']): MacDisk['volumes'] => v.filter((x) => x.used_by.length === 0);

/** What Studio is, in words: it shows what is there and the commands; the terminal deletes. */
export const MAC_DISK_NOTE = 'Studio only shows this. Removing images, instances or volumes is done in a terminal, where the dry run and the deletion are one command apart.';
