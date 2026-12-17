// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The role for the Platform, Network and Host pages, built on the shared role detection in ./role (cookie session, or the admin-only
// probe for a bearer token). The daemon is the authority: every changing route checks the role itself, so this only spares a click
// that would be refused, and says why the control is off. An unknown role leaves controls on.
import { useEffect, useState } from 'react';
import { detectRole, type Role } from './role';

export type { Role };

/** A control for a change is usable unless the role is known to be read-only. */
export const canChange = (r: Role): boolean => r !== 'read-only';

/** The sentence shown next to a disabled control. */
export const DENIED = 'Changing this needs the admin role. You are signed in as read-only.';
export const denied = (r: Role): string | undefined => (canChange(r) ? undefined : DENIED);

let cached: Promise<Role> | null = null;
/** Detects the role once per page load. */
export const loadRole = (): Promise<Role> => (cached ??= detectRole().catch(() => 'unknown' as Role));
export const resetRole = (): void => { cached = null; };

export function useGate(): Role {
  const [role, setRole] = useState<Role>('unknown');
  useEffect(() => {
    let live = true;
    void loadRole().then((r) => live && setRole(r));
    return () => { live = false; };
  }, []);
  return role;
}
