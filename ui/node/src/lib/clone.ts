// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

/** Why Clone is unavailable for a machine in this state, or null when it is allowed. The daemon copies the disk, so it needs a stopped machine. */
export function cloneBlockedReason(status: string): string | null {
  return status === 'stopped' ? null : `Stop the machine first (it is ${status}): a running disk is not a consistent copy. Or clone from a snapshot.`;
}
