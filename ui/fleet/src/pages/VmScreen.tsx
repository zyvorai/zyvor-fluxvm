// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { VmDisplay, VncScreen } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import type { FleetVm } from '../lib/fleet';

const enc = encodeURIComponent;

/**
 * A VM's display through central. A `vz` guest (a Mac host) is the node's screenshot, reached at `/fleet/vms/NODE/ID/screen`; a
 * macOS guest also takes `/input`. Any other VM gets the graphical console (VNC, QEMU machines): central mints a ticket and relays
 * the node's VNC socket, under the same tunnel policy, limits and activity log as SSH. A VM without one says why.
 */
export function VmScreen({ vm, macos, canControl, notify }: { vm: FleetVm; macos: boolean; canControl: boolean; notify: Notify }) {
  const base = `/fleet/vms/${enc(vm.node)}/${enc(vm.id)}`;
  // The node answers a `vz` guest's VNC ticket with 409: it has a screenshot, not a VNC server.
  if (macos || vm.backend === 'vz') return <VmDisplay base={base} screenPath="screen" name={vm.name} canControl={canControl} notify={notify} unreachable="Central is not reachable; retrying." />;
  return <VncScreen key={`${vm.node}/${vm.id}`} ticketPath={`${base}/ws-ticket`} name={vm.name} notify={notify} footer="Clicks and keys go to the VM while it has focus, through central and the VM's node. Opening it is recorded in the activity log." />;
}
