// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

/** The daemon's machine-name rule. Empty is fine: it makes a name up. */
export const sandboxNameProblem = (name: string): string =>
  !name.trim() || /^[A-Za-z0-9._-]{1,63}$/.test(name.trim()) ? '' : 'Name: letters, digits, dot, dash or underscore (up to 63).';

/** A time to live is whole seconds, 0 or more. */
export const ttlProblem = (ttl: string): string => (/^\d*$/.test(ttl.trim()) ? '' : 'Time to live is a whole number of seconds, 0 or more.');
