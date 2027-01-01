// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Upper bounds for the size forms, so an impossible machine is refused while it is typed and not when it fails to start.

import { useEffect, useState } from 'react';
import { api, fmtMiB, type NodeStats } from '@fluxvm/ui-core';

export interface Limits { vcpus: number; memoryMib: number; diskGib: number }

/** When the host is not known: the daemon stores vCPUs in a byte, and nothing real has more than 16 TiB of memory. */
export const NO_HOST_LIMITS: Limits = { vcpus: 255, memoryMib: 16 * 1024 * 1024, diskGib: 64 * 1024 };

/** No machine gets more memory than the host has. A Mac also refuses more vCPUs than it has cores; QEMU does not. */
export function limitsFor(host: { cpus?: number; memory_total_mib?: number | null } | null | undefined, mac: boolean): Limits {
  return {
    ...NO_HOST_LIMITS,
    vcpus: mac && host?.cpus ? Math.min(host.cpus, NO_HOST_LIMITS.vcpus) : NO_HOST_LIMITS.vcpus,
    memoryMib: host?.memory_total_mib || NO_HOST_LIMITS.memoryMib,
  };
}

export function sizeLimitProblem(s: { vcpus: number; memory_mib: number; disk: number }, l: Limits): string {
  if (s.vcpus > l.vcpus) return `At most ${l.vcpus} vCPUs on this host.`;
  if (s.memory_mib > l.memoryMib) return `At most ${l.memoryMib} MiB of memory (${fmtMiB(l.memoryMib)}) on this host.`;
  if (s.disk > l.diskGib) return `At most ${l.diskGib} GiB of disk.`;
  return '';
}

/** The bounds on this host. `GET /v1/host/apple` answers only on a Mac, so every size form decides the same way. */
export function useSizeLimits(): Limits {
  const [host, setHost] = useState<NodeStats['host'] | null>(null);
  const [mac, setMac] = useState(false);
  useEffect(() => {
    let live = true;
    api.get<NodeStats>('/v1/stats').then((r) => live && setHost(r?.host ?? null)).catch(() => undefined);
    api.get<unknown>('/v1/host/apple').then((r) => live && setMac(!!r)).catch(() => undefined);
    return () => { live = false; };
  }, []);
  return limitsFor(host, mac);
}
