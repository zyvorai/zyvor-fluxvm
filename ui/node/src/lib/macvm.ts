// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import type { Vm } from '@fluxvm/ui-core';

export interface NetworkLink {
  mode: 'default' | 'off' | 'nat' | 'bridge';
  interface?: string | null;
  applied?: boolean;
  cards?: number;
  attached?: number;
}

type AppleRequest = { guest_os?: string; usernet?: unknown; egress_allow?: string[]; recovery?: boolean; custom_virtio?: boolean };
const appleOf = (vm: Pick<Vm, 'request'>): AppleRequest => ((vm.request as { apple?: AppleRequest } | undefined)?.apple ?? {});

/** The daemon only moves a card to NAT or a bridge when the machine was not created with a restricted network. */
export const canMove = (vm: Pick<Vm, 'request'>): boolean => {
  const a = appleOf(vm);
  const mode = (vm.request as { network?: { mode?: string } } | undefined)?.network?.mode;
  return mode !== 'none' && !a.usernet && !a.egress_allow?.length;
};

export const isMacGuest = (vm: Pick<Vm, 'request'>): boolean => appleOf(vm).guest_os === 'macos';
export const recoveryOn = (vm: Pick<Vm, 'request'>): boolean => appleOf(vm).recovery === true;
export const hasCustomVirtio = (vm: Pick<Vm, 'request'>): boolean => appleOf(vm).custom_virtio === true;

export const linkText = (l: NetworkLink | null | undefined): string => {
  if (!l) return 'Reading…';
  if (l.mode === 'off') return 'Unplugged: no network card is connected and the outbound proxy is closed. The guest agent still works.';
  if (l.mode === 'nat') return 'Moved to this Mac’s NAT.';
  if (l.mode === 'bridge') return `Moved to a bridge on ${l.interface ?? 'a host interface'}.`;
  return 'Connected as it was created.';
};

export const cliNetwork = (name: string, mode: string, iface?: string): string =>
  `fluxctl vz network ${name} ${mode}${mode === 'bridge' && iface ? ` --interface ${iface}` : ''}`;

export const SCREEN_SIZES: [number, number][] = [[1280, 800], [1920, 1080], [2560, 1440], [3840, 2160]];
export const cliResize = (name: string, w: number, h: number): string => `fluxctl vz display resize ${name} --width ${w} --height ${h}`;
