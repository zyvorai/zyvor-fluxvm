// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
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

/** Whether the machine has a network card at all: what the runner reports, else how it was created. */
export const hasCard = (vm: Pick<Vm, 'request'>, l: NetworkLink | null | undefined): boolean =>
  l?.cards !== undefined ? l.cards > 0 : (vm.request as { network?: { mode?: string } } | undefined)?.network?.mode !== 'none';

export const linkBadge = (vm: Pick<Vm, 'request' | 'status'>, l: NetworkLink): { label: string; tone: 'ok' | 'warn' | 'idle' } => {
  if (!hasCard(vm, l)) return { label: 'no network card', tone: 'idle' };
  if (l.mode !== 'off') return { label: 'connected', tone: 'ok' };
  return vm.status === 'running' && !l.applied ? { label: 'unplug not confirmed', tone: 'warn' } : { label: 'unplugged', tone: 'warn' };
};

export const linkText = (l: NetworkLink | null | undefined, vm?: Pick<Vm, 'request' | 'status'>): string => {
  if (!l) return 'Reading…';
  if (vm && !hasCard(vm, l)) return 'This machine was created without a network card. The guest agent still works.';
  if (vm?.status === 'running' && l.mode === 'off' && !l.applied) return 'Saved as unplugged for the next start, but the running machine has not confirmed it: it may still be connected.';
  if (l.mode === 'off') return 'Unplugged: no network card is connected and the outbound proxy is closed. The guest agent still works.';
  if (l.mode === 'nat') return 'Moved to this Mac’s NAT.';
  if (l.mode === 'bridge') return `Moved to a bridge on ${l.interface ?? 'a host interface'}.`;
  return 'Connected as it was created.';
};

export const cliNetwork = (name: string, mode: string, iface?: string): string =>
  `fluxctl vz network ${name} ${mode}${mode === 'bridge' && iface ? ` --interface ${iface}` : ''}`;

export const SCREEN_SIZES: [number, number][] = [[1280, 800], [1920, 1080], [2560, 1440], [3840, 2160]];
export const cliResize = (name: string, w: number, h: number): string => `fluxctl vz display resize ${name} --width ${w} --height ${h}`;
