// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useEffect, useState } from 'react';
import { api } from './api';

/** What this daemon can do. Pages and actions consult this instead of guessing the host OS. */
export interface Capabilities {
  loaded: boolean;
  os: 'linux' | 'macos' | 'unknown';
  raw: Record<string, unknown>;
}

const none: Capabilities = { loaded: false, os: 'unknown', raw: {} };

export function detectOs(raw: Record<string, unknown>): Capabilities['os'] {
  // The daemon lists the same backends on every host. The `host` flags are compiled per OS: topology discovery and
  // hibernation are Linux-only, and the only other daemon host is macOS.
  const host = raw.host as { topology?: unknown; hibernate?: unknown } | undefined;
  if (typeof host?.topology === 'boolean') return host.topology || host.hibernate === true ? 'linux' : 'macos';
  const text = JSON.stringify(raw).toLowerCase();
  if (/(apple|vz|virtualization\.framework|macos)/.test(text) && !/(kvm|qemu)/.test(text)) return 'macos';
  if (/(kvm|qemu|cloud-hypervisor|firecracker)/.test(text)) return 'linux';
  return 'unknown';
}

export function useCapabilities(enabled: boolean): Capabilities {
  const [caps, setCaps] = useState<Capabilities>(none);
  useEffect(() => {
    if (!enabled) return;
    let live = true;
    api
      .get<Record<string, unknown>>('/v1/runtime/capabilities')
      .then((raw) => live && setCaps({ loaded: true, os: detectOs(raw), raw }))
      .catch(() => live && setCaps({ loaded: true, os: 'unknown', raw: {} }));
    return () => {
      live = false;
    };
  }, [enabled]);
  return caps;
}
