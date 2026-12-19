// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import '@fluxvm/ui-core';
import './app.css';
import { App } from './App';

// A cross-site link first goes through the daemon's same-origin hop (`?_hop=1`); drop the flag so it is not bookmarked.
if (/[?&]_hop=1(&|$)/.test(location.search)) {
  const q = location.search.replace(/([?&])_hop=1(&|$)/, (_m, a: string, b: string) => (b ? a : '')).replace(/[?&]$/, '');
  history.replaceState(null, '', location.pathname + q + location.hash);
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
