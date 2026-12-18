// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { type SetupStatus, addUserCommand, hostStep, portOf, publishApplyCommand, publishPlanCommand, reachAdvice, restartCommands, setupIncomplete, signInState, signInStep, stepTone, tunnelCommand, tunnelUrl } from './setup';

// The real shape: written by the Rust test `setup_status_golden`, not a hand-made mock.
const golden = JSON.parse(fs.readFileSync(path.resolve(process.cwd(), '../dev/fixture/setup-status-linux.json'), 'utf8')) as SetupStatus;
const status = (over: Partial<SetupStatus> = {}): SetupStatus => ({ ...golden, ...over });

describe('sign-in state', () => {
  it('reads the public session', () => {
    expect(signInState({ login_enabled: true })).toBe('on');
    expect(signInState({ login_enabled: false, setup_required: true })).toBe('first-user');
    expect(signInState({ login_enabled: false })).toBe('off');
    expect(signInState(null)).toBeNull();
  });
  it('steps', () => {
    expect(signInStep('on')).toBe('done');
    expect(signInStep('first-user')).toBe('todo');
    expect(signInStep('off')).toBe('optional');
    expect(signInStep(null)).toBe('unknown');
    expect(stepTone('todo')).toBe('warn');
    expect(hostStep('not-ready')).toBe('todo');
    expect(hostStep('ready-with-warnings')).toBe('done');
    expect(hostStep(null)).toBe('unknown');
  });
  it('is incomplete until the host is ready and sign-in is on; unknown facts do not nag', () => {
    expect(setupIncomplete('ready', 'on')).toBe(false);
    expect(setupIncomplete('ready-with-warnings', 'on')).toBe(false);
    expect(setupIncomplete('not-ready', 'on')).toBe(true);
    expect(setupIncomplete('ready', 'first-user')).toBe(true);
    expect(setupIncomplete('ready', 'off')).toBe(true);
    expect(setupIncomplete(null, null)).toBe(false);
  });
});

describe('commands', () => {
  it('create the first user at a hidden prompt: no password or token on the command line', () => {
    for (const p of ['linux', 'macos']) {
      const c = addUserCommand(p);
      expect(c).toContain('fluxctl');
      expect(c).toContain('user add admin --role admin');
      expect(c).not.toMatch(/password|passwd|token|--pass|-p /i);
    }
    expect(addUserCommand('linux')).toBe('sudo fluxctl --config /etc/fluxvm.toml user add admin --role admin');
    expect(addUserCommand('macos').startsWith('sudo')).toBe(false);
  });
  it('restart per service manager: both Mac launchd jobs, labelled, plus how to tell which', () => {
    expect(restartCommands('systemd', 'linux')).toEqual([{ label: 'The systemd service', cmd: 'sudo systemctl restart fluxvm' }]);
    const mac = restartCommands('launchd', 'macos');
    expect(mac.map((r) => r.cmd)).toEqual(['launchctl kickstart -k gui/$(id -u)/dev.zyvor.fluxvm', 'brew services restart zyvorai/tap/fluxvm', 'launchctl list | grep -i fluxvm']);
    expect(mac[0]!.label).toContain('fluxctl service install');
    expect(mac[1]!.label).toContain('Homebrew');
    expect(restartCommands('x', 'macos').length).toBe(3);
  });
  it('ssh tunnel uses the configured port', () => {
    expect(portOf('127.0.0.1:7788')).toBe('7788');
    expect(portOf('[::1]:9000')).toBe('9000');
    expect(portOf('weird')).toBe('7788');
    expect(tunnelCommand('127.0.0.1:9000', 'build-1')).toBe('ssh -N -L 9000:127.0.0.1:9000 -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 USER@build-1');
    expect(tunnelUrl('127.0.0.1:9000')).toBe('http://127.0.0.1:9000/console/');
  });
  it('publish plan comes before apply', () => {
    expect(publishPlanCommand()).not.toContain('--apply');
    expect(publishApplyCommand()).toBe(`sudo ${publishPlanCommand()} --apply`);
    expect(publishPlanCommand('gateway')).toContain('--mode gateway');
  });
});

describe('reachAdvice', () => {
  it('loopback, own TLS, proxy, open', () => {
    expect(reachAdvice(status()).kind).toBe('tunnel');
    expect(reachAdvice(status({ listen: '0.0.0.0:7788', listen_loopback: false, tls: { enabled: true, mtls: false, trusted_proxy: false } })).kind).toBe('https');
    expect(reachAdvice(status({ tls: { enabled: false, mtls: false, trusted_proxy: true } })).kind).toBe('proxy');
    const open = reachAdvice(status({ listen: '0.0.0.0:7788', listen_loopback: false }));
    expect(open.kind).toBe('plain');
    expect(open.text).toContain('refuses password sign-in');
  });
});
