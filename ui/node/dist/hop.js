// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Same-site hop. The daemon serves this (not Studio) when a cross-site link opens Studio without its SameSite=Strict
// cookie: navigating again from our own origin makes the browser send the cookie. The #/route is kept; `_hop=1` is the loop
// guard (Studio removes it once loaded).
(function () {
  var l = window.location;
  if (/[?&]_hop=1(&|$)/.test(l.search)) return;
  l.replace(l.pathname + (l.search ? l.search + '&' : '?') + '_hop=1' + l.hash);
})();
