// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import type { NavGroup } from '@fluxvm/ui-core';

// Phases add groups here as their pages land; nothing is listed that does not work.
export const NAV: NavGroup[] = [
  {
    label: 'Home',
    items: [
      { to: '/', label: 'Home', desc: 'Is everything OK, in plain words' },
      { to: '/overview', label: 'Overview', desc: 'Machine counts and live events' },
      { to: '/alerts', label: 'Alerts', desc: 'What needs attention now' },
    ],
  },
  {
    label: 'Machines',
    items: [
      { to: '/machines', label: 'Machines' },
      { to: '/branches', label: 'Branches', desc: 'Saved machines to start again' },
    ],
  },
  {
    label: 'Agents',
    items: [
      { to: '/sandboxes', label: 'Agent sandboxes', desc: 'Disposable, isolated machines' },
      { to: '/agents', label: 'Agent sessions', desc: 'Confined workspaces for agents' },
    ],
  },
  {
    label: 'Platform',
    items: [
      { to: '/network', label: 'Network', desc: 'Outbound policy, networks, groups and services', section: 'Network' },
      { to: '/network?tab=observe', label: 'Live traffic', desc: 'Flows, history and packet capture' },
      { to: '/kubernetes', label: 'Kubernetes', desc: 'Clusters, nodes and pods', section: 'Run' },
      { to: '/docker', label: 'Docker', desc: 'Containers and images of the engine' },
      { to: '/apps', label: 'Apps', desc: 'Run an image on a cluster' },
      { to: '/templates', label: 'Templates', desc: 'One-command stacks' },
      { to: '/mac', label: 'Mac', desc: 'macOS instances of fluxctl mac' },
      { to: '/mac-fleet', label: 'Mac fleet', desc: 'Capacity, thermal and disk of each Mac' },
      { to: '/images', label: 'Images', desc: 'Catalog, templates and warm pools', section: 'Storage and images' },
      { to: '/instance-types', label: 'Sizes and defaults', desc: 'Named machine sizes and device defaults' },
      { to: '/volumes', label: 'Volumes', desc: 'Disks that outlive a machine' },
      { to: '/backups', label: 'Backups', desc: 'Standalone disk copies' },
      { to: '/usage', label: 'Usage', desc: 'CPU, memory and cost per machine', section: 'Observe' },
      { to: '/host', label: 'Node', desc: 'Memory, GPUs, devices and topology' },
      { to: '/host?tab=storage', label: 'Disk use', desc: 'Where the node\'s disk goes' },
      { to: '/events', label: 'Events', desc: 'Everything that happened, live' },
      { to: '/access', label: 'Access and audit', desc: 'Quota, events and the API', section: 'Govern' },
      { to: '/audit', label: 'Audit log', desc: 'Who changed what, and when' },
      { to: '/setup', label: 'Setup guide', desc: 'Sign-in, reaching Studio, what is left to do' },
      { to: '/studio-test', label: 'Self-test', desc: 'Does Studio work against this daemon?' },
      { to: '/cheatsheet', label: 'Cheatsheet', desc: 'The commands you will want' },
    ],
  },
];
