// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Pure helpers for the first-run wizard (`#/setup`). Everything here turns what the daemon already reports into words and
// copy-paste commands. Nothing asks for or shows a password or token: creating a user stays a CLI action (hidden prompt).
// The types mirror crates/fluxvm-api/src/setup_api.rs (golden: ui/dev/fixture/setup-status-linux.json) and the public
// GET /v1/auth/session (crates/fluxvm-api/src/login.rs).
import type { Tone } from './kube';

export type SetupStatus = {
  schema: number;
  platform: 'linux' | 'macos' | string;
  /** `systemd` or `launchd`. */
  service_manager: 'systemd' | 'launchd' | string;
  version: string;
  listen: string;
  listen_loopback: boolean;
  tls: { enabled: boolean; mtls: boolean; trusted_proxy: boolean };
  auth: { tokens: number; oidc: boolean; login_configured: boolean; require: boolean };
};

export type SessionInfo = {
  login_enabled: boolean;
  setup_required?: boolean;
  authenticated?: boolean;
  version?: string;
  login_blocked_reason?: string;
};

/** `on`: users exist and sign-in works. `first-user`: sign-in is set up but nobody was added. `off`: no Studio login. */
export type SignIn = 'on' | 'first-user' | 'off';
export const signInState = (s: SessionInfo | null | undefined): SignIn | null => (!s ? null : s.setup_required ? 'first-user' : s.login_enabled ? 'on' : 'off');

export type ReadinessVerdict = 'ready' | 'ready-with-warnings' | 'not-ready' | string;

/** The first user is created with a hidden prompt; the config is `/etc/fluxvm.toml` on Linux (the unit passes it). */
export const addUserCommand = (platform: string): string => (platform === 'macos' ? 'fluxctl user add admin --role admin' : 'sudo fluxctl --config /etc/fluxvm.toml user add admin --role admin');

export type Restart = { label: string; cmd: string };
/**
 * The commands that make the daemon notice the new sign-in setup (it decides once, when it starts). There is no
 * `fluxctl service restart`. A Mac daemon runs under one of two launchd jobs, and which one cannot be told from the browser:
 * show both, labelled, and the command that finds the label. Linux has one systemd unit.
 */
export const restartCommands = (manager: string, platform: string): Restart[] =>
  manager === 'launchd' || platform === 'macos'
    ? [
        { label: 'Installed with fluxctl service install', cmd: 'launchctl kickstart -k gui/$(id -u)/dev.zyvor.fluxvm' },
        { label: 'Installed by Homebrew', cmd: 'brew services restart zyvorai/tap/fluxvm' },
        { label: 'Not sure which? List the job; its label shows which one runs the daemon', cmd: 'launchctl list | grep -i fluxvm' },
      ]
    : [{ label: 'The systemd service', cmd: 'sudo systemctl restart fluxvm' }];

export const portOf = (listen: string): string => listen.match(/:(\d{1,5})$/)?.[1] ?? '7788';

/** Port forward from a laptop; the daemon stays on loopback and nothing is published. */
export const tunnelCommand = (listen: string, host: string): string => {
  const p = portOf(listen);
  return `ssh -N -L ${p}:127.0.0.1:${p} -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 USER@${host}`;
};
export const tunnelUrl = (listen: string): string => `http://127.0.0.1:${portOf(listen)}/console/`;

export const publishPlanCommand = (mode: 'proxy' | 'gateway' = 'proxy'): string => `fluxctl studio publish --mode ${mode} --host studio.example.com --allow-cidr 203.0.113.0/24`;
export const publishApplyCommand = (mode: 'proxy' | 'gateway' = 'proxy'): string => `sudo ${publishPlanCommand(mode)} --apply`;

export type Reach = { kind: 'tunnel' | 'https' | 'proxy' | 'plain'; title: string; text: string };
/** How to reach this Studio from another machine, from what the daemon is configured to do. */
export function reachAdvice(s: SetupStatus): Reach {
  if (s.tls.enabled) return { kind: 'https', title: 'Direct HTTPS', text: `The daemon serves TLS itself on ${s.listen}. Open https://HOST:${portOf(s.listen)}/console/ from a machine that trusts its certificate.` };
  if (s.tls.trusted_proxy) return { kind: 'proxy', title: 'Behind a TLS proxy', text: 'A proxy or gateway in front terminates TLS, so open the address it publishes (https://...). Password sign-in needs the proxy to send X-Forwarded-Proto: https.' };
  if (s.listen_loopback) return { kind: 'tunnel', title: 'Loopback only', text: `The daemon listens on ${s.listen}, so nothing outside this machine can reach it. From a laptop use the ssh tunnel below, or publish it behind HTTPS.` };
  return { kind: 'plain', title: 'Open address, no TLS', text: `The daemon listens on ${s.listen} without TLS and no proxy is declared. The daemon refuses password sign-in on such an address: put TLS in front (publish below) or listen on 127.0.0.1 and use the ssh tunnel.` };
}

export type StepState = 'done' | 'todo' | 'optional' | 'unknown';
export const stepTone = (s: StepState): Tone => (s === 'done' ? 'ok' : s === 'todo' ? 'warn' : s === 'optional' ? 'info' : 'idle');
export const stepWord = (s: StepState): string => (s === 'done' ? 'Done' : s === 'todo' ? 'To do' : s === 'optional' ? 'Optional' : 'Not known');

export function hostStep(verdict: ReadinessVerdict | null): StepState {
  return verdict == null ? 'unknown' : verdict === 'not-ready' ? 'todo' : 'done';
}
export function signInStep(si: SignIn | null): StepState {
  return si == null ? 'unknown' : si === 'on' ? 'done' : si === 'first-user' ? 'todo' : 'optional';
}

/** True while Home should point at the wizard: the host cannot run VMs yet, or sign-in is not finished or not set up. */
export function setupIncomplete(verdict: ReadinessVerdict | null, si: SignIn | null): boolean {
  return hostStep(verdict) === 'todo' || (si != null && si !== 'on');
}

export const HIDE_KEY = 'fluxvm.setup.hidden';
