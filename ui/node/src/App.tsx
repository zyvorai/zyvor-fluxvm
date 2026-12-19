// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useCallback, useEffect, useMemo, useState, type ReactNode } from 'react';
import { Archive, Bell, BookOpen, Layers, Bot, BarChart3, Boxes, Container, Cpu, Disc3, GitBranch, HardDrive, Home, LayoutDashboard, LogOut, Network, Laptop, Package, Rocket, ScrollText, SlidersHorizontal } from 'lucide-react';
import {
  FluxMark, GlobalNav, RestartBanner, SessionBanner, endedQuery, signInUrl, LoginCard, MachineIcon, Toasts, api, authSession, cookieSignOut, getToken, navigate, onUnauthorized, setToken, toggleTheme,
  useCapabilities, useRoute, type NavGroup, type ToastItem, type Vm,
} from '@fluxvm/ui-core';
import { NAV } from './nav';
import { Overview } from './pages/Overview';
import { HomePage } from './pages/Home';
import { Machines } from './pages/Machines';
import { BackupsPage, NetworkPage } from './pages/NodePages';
import { AgentDetail, AgentsPage } from './pages/Agents';
import { SandboxDetail, SandboxesPage } from './pages/Sandboxes';
import { MachineDetail } from './pages/MachineDetail';
import { ImagesPage } from './pages/Images';
import { InstanceTypesPage } from './pages/InstanceTypes';
import { HostPage } from './pages/Host';
import { AccessPage } from './pages/Access';
import { AuditPage } from './pages/Audit';
import { AlertsBell, AlertsPage } from './pages/Alerts';
import { EventsPage } from './pages/Events';
import { BranchesPage } from './pages/Branches';
import { VolumesPage } from './pages/Volumes';
import { AppsPage } from './pages/Apps';
import { DockerPage } from './pages/Docker';
import { MacPage } from './pages/Mac';
import { MacFleetPage } from './pages/MacFleet';
import { KubernetesPage } from './pages/Kubernetes';
import { TemplatesPage } from './pages/Templates';
import { UsagePage } from './pages/Usage';
import { CheatsheetPage } from './pages/Cheatsheet';
import { QuietSelfTest, StudioTestPage } from './pages/StudioTest';
import { SetupPage } from './pages/Setup';
import { GlobalSearch, useFocusFromRoute } from './pages/GlobalSearch';
import { ConnectionPill, Crumbs, Shortcuts } from './shell';

export type Notify = (text: string, tone?: 'ok' | 'bad') => void;

const icons: Record<string, ReactNode> = { '/': <Home size={16} />, '/overview': <LayoutDashboard size={16} />, '/machines': <MachineIcon size={18} />, '/network': <Network size={16} />, '/backups': <Archive size={16} />, '/branches': <GitBranch size={16} />, '/volumes': <HardDrive size={16} />, '/kubernetes': <Container size={16} />, '/apps': <Rocket size={16} />, '/docker': <Package size={16} />, '/mac': <Laptop size={16} />, '/mac-fleet': <Laptop size={16} />, '/sandboxes': <Boxes size={16} />, '/agents': <Bot size={16} />, '/images': <Disc3 size={16} />, '/instance-types': <SlidersHorizontal size={16} />, '/host': <Cpu size={16} />, '/access': <ScrollText size={16} />, '/audit': <ScrollText size={16} />, '/events': <ScrollText size={16} />, '/alerts': <Bell size={16} />, '/templates': <Layers size={16} />, '/cheatsheet': <BookOpen size={16} />, '/usage': <BarChart3 size={16} /> };

const groupIcons: Record<string, ReactNode> = { Home: <Home size={14} />, Machines: <Laptop size={14} />, Agents: <Bot size={14} />, Platform: <Layers size={14} /> };

export function App() {
  const route = useRoute();
  const [auth, setAuth] = useState<'checking' | 'in' | 'out'>('checking');
  const [palette, setPalette] = useState(false);
  const [help, setHelp] = useState(false);
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const [vms, setVms] = useState<Vm[]>([]);
  const [loginOffered, setLoginOffered] = useState(false);
  const caps = useCapabilities(auth === 'in');
  useFocusFromRoute(route);

  const notify = useCallback<Notify>((text, tone = 'ok') => {
    const id = Date.now() + Math.random();
    setToasts((t) => [...t, { id, text, tone }]);
    setTimeout(() => setToasts((t) => t.filter((x) => x.id !== id)), 4200);
  }, []);

  useEffect(() => onUnauthorized(() => setAuth('out')), []);
  useEffect(() => {
    // A cookie session (username and password) gives the CSRF token that changing requests need; a bearer token does not.
    (getToken() ? Promise.resolve(null) : authSession()).then(() =>
      api
        .get<{ items: Vm[] }>('/v1/vms')
        .then((r) => (setVms(r.items ?? []), setAuth('in')))
        .catch(() => setAuth((a) => (a === 'checking' ? 'out' : a))),
    );
  }, []);
  // Signed out: if this daemon has password logins, the sign-in page is the front door (the token card stays reachable at #/token).
  useEffect(() => {
    if (auth !== 'out') return;
    // Read why before asking again: the answer forgets the session this browser knew about.
    const why = endedQuery();
    authSession().then((s) => {
      const offered = !!s && (s.login_enabled || !!s.login_blocked_reason || !!s.setup_required);
      setLoginOffered(offered);
      // Keep the route, and say why when a session ended, so signing in brings the user back to the same page.
      if (offered && location.hash !== '#/token') location.replace(signInUrl(location, why));
    });
  }, [auth]);
  const signOut = useCallback(() => {
    setToken('');
    void cookieSignOut().then(() => setAuth('out'));
  }, []);
  useEffect(() => {
    const f = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setPalette((p) => !p);
      }
    };
    window.addEventListener('keydown', f);
    return () => window.removeEventListener('keydown', f);
  }, []);

  const groups: NavGroup[] = useMemo(() => NAV.map((g) => ({ ...g, icon: groupIcons[g.label], items: g.items.map((i) => ({ ...i, icon: icons[i.to] })) })), []);
  if (auth === 'checking') return null;
  if (auth === 'out')
    return (
      <LoginCard
        logo={<FluxMark size={56} animate />}
        product="FluxVM Studio"
        blurb="Every machine, sandbox and agent on this node — in one calm place."
        help={<div className="fx-login-help-body"><p>It is a bearer token from the daemon's config: an <code>[[auth.tokens]]</code> entry (its <code>token</code> value). Read it on the machine running the daemon:</p><pre>grep -A3 'auth.tokens' /etc/fluxvm.toml</pre><p>No <code>[[auth.tokens]]</code> at all? Then the daemon is open on loopback, so leave the field empty if Continue is enabled, or add an entry and restart the daemon.</p></div>}
        sso={loginOffered ? { label: 'Sign in with username and password', href: './login.html' } : undefined}
        onSignedIn={() => (setAuth('in'), navigate('/'))}
      />
    );

  const detailId = route.segs[0] === 'machines' && route.segs[1] ? route.segs[1] : '';
  const subId = route.segs[1] ?? '';
  const page = detailId ? <MachineDetail id={detailId} notify={notify} /> : route.segs[0] === 'sandboxes' && subId ? <SandboxDetail id={subId} notify={notify} /> : route.segs[0] === 'agents' && subId ? <AgentDetail id={subId} notify={notify} /> : route.path === '/sandboxes' ? <SandboxesPage notify={notify} /> : route.path === '/agents' ? <AgentsPage notify={notify} /> : route.path === '/' ? <HomePage notify={notify} /> : route.path === '/overview' ? <Overview vms={vms} setVms={setVms} /> : route.path === '/network' ? <NetworkPage notify={notify} /> : route.path === '/backups' ? <BackupsPage notify={notify} /> : route.path === '/branches' ? <BranchesPage notify={notify} /> : route.path === '/volumes' ? <VolumesPage notify={notify} /> : route.path === '/kubernetes' ? <KubernetesPage notify={notify} /> : route.path === '/apps' ? <AppsPage notify={notify} /> : route.path === '/docker' ? <DockerPage notify={notify} /> : route.path === '/templates' ? <TemplatesPage notify={notify} /> : route.path === '/cheatsheet' ? <CheatsheetPage notify={notify} /> : route.path === '/studio-test' ? <StudioTestPage notify={notify} /> : route.path === '/setup' ? <SetupPage notify={notify} /> : route.path === '/usage' ? <UsagePage notify={notify} /> : route.path === '/mac' ? <MacPage notify={notify} /> : route.path === '/mac-fleet' ? <MacFleetPage notify={notify} /> : route.path === '/instance-types' ? <InstanceTypesPage notify={notify} /> : route.path === '/images' ? <ImagesPage notify={notify} macos={caps.os === 'macos'} /> : route.path === '/host' ? <HostPage notify={notify} os={caps.os} /> : route.path === '/access' ? <AccessPage notify={notify} /> : route.path === '/audit' ? <AuditPage notify={notify} /> : route.path === '/events' ? <EventsPage notify={notify} /> : route.path === '/alerts' ? <AlertsPage notify={notify} /> : route.path.startsWith('/machines') ? <Machines vms={vms} setVms={setVms} notify={notify} q={route.query.get('q') ?? ''} /> : <HomePage notify={notify} />;
  return (
    <>
      <GlobalNav
        brand={<><span className="fx-logo" /> FluxVM</>}
        groups={groups}
        active={route.path}
        onPalette={() => setPalette(true)}
        right={<><ConnectionPill /><QuietSelfTest notify={notify} /><AlertsBell /><button className="fx-icon-btn" aria-label="Sign out" onClick={signOut}><LogOut size={16} /></button></>}
      />
      <RestartBanner />
      <SessionBanner />
      <main className="fx-page"><Crumbs path={route.path} groups={groups} /><div key={route.path} className="fx-page-in">{page}</div></main>
      <Shortcuts help={help} setHelp={setHelp} onSearch={() => setPalette(true)} />
      <GlobalSearch open={palette} onClose={() => setPalette(false)} vms={vms} groups={groups} onTheme={() => void toggleTheme()} onShortcuts={() => setHelp(true)} onCopy={(cmd) => navigator.clipboard.writeText(cmd).then(() => notify('Copied: ' + cmd), () => notify('Copy blocked by the browser', 'bad'))} onSignOut={signOut} />
      <Toasts items={toasts} />
    </>
  );
}
