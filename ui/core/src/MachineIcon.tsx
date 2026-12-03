// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useId } from 'react';

/**
 * The FluxVM machine mark: an isometric cube charged with a bolt. `tile` puts it on a glowing squircle for page
 * headers; without it the bare cube stays readable at menu size. Decorative, so hidden from screen readers.
 */
export function MachineIcon({ size = 16, tile = false }: { size?: number; tile?: boolean }) {
  // Gradient ids must be unique per instance: a hidden duplicate would otherwise take the paint away from the others.
  const id = useId().replace(/:/g, '');
  const paint = (n: string) => `url(#${id}${n})`;
  const stops = (n: string, from: string, to: string) => (
    <linearGradient id={id + n} x1="0" y1="0" x2="1" y2="1">
      <stop offset="0" stopColor={from} />
      <stop offset="1" stopColor={to} />
    </linearGradient>
  );
  return (
    <svg className={tile ? 'fx-machine-mark is-tile' : 'fx-machine-mark'} width={size} height={size} viewBox={tile ? '0 0 64 64' : '12 9 40 46'} aria-hidden focusable="false">
      <defs>
        {stops('bg', '#1b2150', '#0b0d22')}
        {stops('top', '#c8f4ff', '#64d2ff')}
        {stops('left', '#2f9bff', '#0a5fd6')}
        {stops('right', '#8a7bff', '#bf5af2')}
        {stops('rim', '#64d2ff', '#bf5af2')}
        <radialGradient id={id + 'glow'}>
          <stop offset="0" stopColor="#4f8dff" stopOpacity=".75" />
          <stop offset="1" stopColor="#4f8dff" stopOpacity="0" />
        </radialGradient>
      </defs>
      {tile ? (
        <>
          <rect x="1" y="1" width="62" height="62" rx="18" fill={paint('bg')} stroke={paint('rim')} strokeWidth="1.5" />
          <circle cx="32" cy="34" r="27" fill={paint('glow')} />
        </>
      ) : null}
      <g strokeLinejoin="round" strokeWidth="2">
        <path d="M32 12 49 22 32 32 15 22Z" fill={paint('top')} stroke={paint('top')} />
        <path d="M15 22 32 32V52L15 42Z" fill={paint('left')} stroke={paint('left')} />
        <path d="M49 22 32 32V52L49 42Z" fill={paint('right')} stroke={paint('right')} />
        <path d="M36.5 19 22.500 36.500H30.500L27 48 42 29.500H33.500Z" fill="#fff" stroke="#0b1a4a" strokeOpacity=".35" strokeWidth="1.2" />
      </g>
    </svg>
  );
}
