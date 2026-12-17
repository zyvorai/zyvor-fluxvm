// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import type { Crumb, NavGroup } from '@fluxvm/ui-core';

/** Home › Group › Page › Machine, from the nav's own structure. The home page and unknown pages get none. */
export function crumbsFor(path: string, groups: NavGroup[], machineName?: string): Crumb[] {
  if (path === '/' || path === '') return [];
  const out: Crumb[] = [{ label: 'Home', to: '/' }];
  const hit = groups.flatMap((g) => g.items.map((i) => ({ g, i }))).filter(({ i }) => i.to !== '/' && (path === i.to || path.startsWith(i.to + '/'))).sort((a, b) => b.i.to.length - a.i.to.length)[0];
  if (!hit) return out.length > 1 ? out : [];
  // A group with one real page (Machines, Agents) is not a level of its own.
  const own = hit.g.items.filter((i) => i.to !== '/');
  if (own.length > 1 && hit.g.label !== 'Home' && hit.g.label !== hit.i.label) out.push({ label: hit.g.label });
  out.push({ label: hit.i.label, to: hit.i.to });
  const rest = path.slice(hit.i.to.length).split('/').filter(Boolean);
  if (rest.length) out.push({ label: machineName ?? decodeURIComponent(rest[0]) });
  return out;
}
