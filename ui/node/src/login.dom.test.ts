// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
// @vitest-environment jsdom

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';


type Login = { init: (w: Window, o?: Record<string, unknown>) => { ready: Promise<void> }; clock: (n: number) => string; apiBase: (l: { pathname: string }) => string; nextHash: (l: { search: string }) => string; endedText: (l: { search: string }) => string };
const file = (n: string) => fileURLToPath(new URL('../public/' + n, import.meta.url));
const html = readFileSync(file('login.html'), 'utf8');
const css = readFileSync(file('login.css'), 'utf8');
const code = readFileSync(file('login.js'), 'utf8');

const mod: { exports: Login } = { exports: {} as Login };
new Function('module', code)(mod);
const L = mod.exports;

const json = (status: number, body: unknown, headers: Record<string, string> = {}) =>
  ({ ok: status >= 200 && status < 300, status, headers: { get: (k: string) => headers[k] ?? null }, json: async () => body }) as unknown as Response;

const session = { login_enabled: true, authenticated: false, version: '0.4.34' };
const el = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const type = (id: string, v: string) => { const i = el<HTMLInputElement>(id); i.value = v; i.dispatchEvent(new Event('input', { bubbles: true })); };
const submit = () => el('form').dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
const tick = (ms = 50) => vi.advanceTimersByTimeAsync(ms);

let go: ReturnType<typeof vi.fn>;
let fetchMock: ReturnType<typeof vi.fn>;
async function boot(sess: unknown = session, loginReply?: () => Promise<Response>) {
  document.documentElement.innerHTML = html.replace(/^[\s\S]*?<html[^>]*>/, '').replace(/<\/html>[\s\S]*$/, '');
  go = vi.fn();
  fetchMock = vi.fn(async (url: string) => (String(url).endsWith('/v1/auth/session') ? json(200, sess) : loginReply ? loginReply() : json(401, { code: 'INVALID_CREDENTIALS', error: 'x' })));
  const c = L.init(window, { fetch: fetchMock, go });
  await c.ready;
}
const loginCalls = () => fetchMock.mock.calls.filter((c) => String(c[0]).endsWith('/v1/auth/login'));

beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => { vi.useRealTimers(); });

const setUrl = (q: string) => window.history.replaceState(null, '', '/console/login.html' + q);
afterEach(() => setUrl(''));

describe('returning to the page the user was on', () => {
  it('validates the route to return to: only a same-page #/ fragment', () => {
    const at = (search: string) => L.nextHash({ search });
    expect(at('?next=%23%2Fmachines%2Fweb%3Ftab%3Ddisks')).toBe('#/machines/web?tab=disks');
    expect(at('?ended=idle&n=240&next=%23%2Fhost')).toBe('#/host');
    for (const bad of ['?next=https%3A%2F%2Fevil.example%2F', '?next=%2F%2Fevil.example', '?next=javascript%3Aalert(1)', '?next=%23%2F%3Cscript%3E', '?next=%23%2Ftoken%00', '?next=%E0%A4%A', '?next=%23%2Ftoken', '']) expect(at(bad)).toBe('');
  });

  it('says why the session ended, in numbers only', () => {
    expect(L.endedText({ search: '?ended=idle&n=240' })).toContain('Your session ended after 240 minutes of inactivity');
    expect(L.endedText({ search: '?ended=idle&n=1' })).toContain('after 1 minute of inactivity');
    expect(L.endedText({ search: '?ended=max&n=24' })).toContain('24-hour limit');
    expect(L.endedText({ search: '?ended=%3Cb%3E&n=5' })).toBe('');
    expect(L.endedText({ search: '' })).toBe('');
  });

  it('shows the message and, after signing in, goes back to the same route', async () => {
    setUrl('?next=%23%2Fmachines%2Fweb&ended=idle&n=240');
    await boot(session, async () => json(200, { ok: true }));
    expect(el('ended').hidden).toBe(false);
    expect(el('ended').textContent).toContain('Your session ended after 240 minutes of inactivity');
    type('username', 'alice');
    el('next').click();
    await tick();
    type('password', 'a long enough password');
    submit();
    await tick();
    expect(go).toHaveBeenCalledWith('./#/machines/web');
  });

  it('an already signed-in visitor is sent straight back to the route', async () => {
    setUrl('?next=%23%2Fhost');
    await boot({ ...session, authenticated: true });
    expect(go).toHaveBeenCalledWith('./#/host');
    expect(el('ended').hidden).toBe(true);
  });
});

describe('sign-in page', () => {
  it('shows only the username first; the password row is inert and hidden from assistive tech', async () => {
    await boot();
    expect(document.querySelector('h1')!.textContent).toBe('Sign in to FluxVM Studio');
    expect(el('form').hidden).toBe(false);
    expect(el('card').getAttribute('data-step')).toBe('user');
    expect(el('reveal').hasAttribute('inert')).toBe(true);
    expect(el('reveal').getAttribute('aria-hidden')).toBe('true');
    expect(el<HTMLButtonElement>('next').disabled).toBe(true);
    expect(el('version').textContent).toBe('FluxVM 0.4.34');
  });

  it('Continue slides the password in and moves focus; Back returns; the step is the same for any name', async () => {
    for (const name of ['alice', 'nobody-at-all']) {
      await boot();
      type('username', name);
      expect(el<HTMLButtonElement>('next').disabled).toBe(false);
      el('next').click();
      await tick();
      expect(el('card').getAttribute('data-step')).toBe('pass');
      expect(el('reveal').hasAttribute('inert')).toBe(false);
      expect(document.activeElement).toBe(el('password'));
      expect(el<HTMLInputElement>('username').readOnly).toBe(true);
      expect(fetchMock.mock.calls.every((c) => String(c[0]).endsWith('/v1/auth/session'))).toBe(true); // nothing asked about the user
      el('back').click();
      expect(el('card').getAttribute('data-step')).toBe('user');
      expect(el<HTMLInputElement>('username').readOnly).toBe(false);
      expect(document.activeElement).toBe(el('username'));
    }
  });

  it('Enter in the username advances, Enter in the password submits', async () => {
    await boot(session, async () => json(401, {}));
    type('username', 'alice');
    el('username').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
    expect(el('card').getAttribute('data-step')).toBe('pass');
    type('password', 'some password here');
    submit();
    await tick();
    expect(loginCalls().length).toBe(1);
  });

  it('a wrong password shows a plain message, clears the field and re-enables the button', async () => {
    await boot(session, async () => json(401, { code: 'INVALID_CREDENTIALS', error: 'Incorrect username or password' }));
    type('username', 'alice');
    el('next').click();
    type('password', 'wrong');
    submit();
    await tick();
    expect(el('msg-text').textContent).toBe('Incorrect username or password');
    expect(el('msg').getAttribute('role')).toBe('alert');
    expect(el('msg').getAttribute('aria-live')).toBe('assertive');
    expect(el<HTMLInputElement>('password').value).toBe('');
    expect(el('submit').classList.contains('busy')).toBe(false);
    expect(el('card').classList.contains('shake')).toBe(true);
    const body = JSON.parse(String(loginCalls()[0][1].body));
    expect(body).toEqual({ username: 'alice', password: 'wrong' });
  });

  it('shows a spinner and refuses a second submit while the request runs', async () => {
    let release!: (r: Response) => void;
    await boot(session, () => new Promise<Response>((r) => (release = r)));
    type('username', 'alice');
    el('next').click();
    type('password', 'pw-pw-pw-pw-pw');
    submit();
    submit();
    submit();
    expect(loginCalls().length).toBe(1);
    expect(el('submit').classList.contains('busy')).toBe(true);
    expect(el<HTMLButtonElement>('submit').disabled).toBe(true);
    expect(el('submit').getAttribute('aria-busy')).toBe('true');
    release(json(200, { ok: true, csrf: 'c' }));
    await tick();
    expect(go).toHaveBeenCalledWith('./');
  });

  it('a lockout shows a countdown, blocks submitting, and ends by itself', async () => {
    await boot(session, async () => json(429, { code: 'LOCKED_OUT', retry_after_seconds: 272 }, { 'Retry-After': '272' }));
    type('username', 'alice');
    el('next').click();
    type('password', 'whatever it is');
    submit();
    await tick();
    expect(el('msg-text').textContent).toBe('Too many attempts.');
    expect(el('count').textContent).toBe('Try again in 4:32');
    expect(el('count').getAttribute('aria-hidden')).toBe('true'); // only the sentence is announced, not every tick
    await tick(2000);
    expect(el('count').textContent).toBe('Try again in 4:30');
    type('password', 'another attempt');
    expect(el<HTMLButtonElement>('submit').disabled).toBe(true);
    submit();
    await tick();
    expect(loginCalls().length).toBe(1);
    await tick(271000);
    expect(el('msg-text').textContent).toBe('');
    expect(el<HTMLButtonElement>('submit').disabled).toBe(false);
  });

  it('show/hide password and the Caps Lock warning', async () => {
    await boot();
    type('username', 'alice');
    el('next').click();
    expect(el<HTMLInputElement>('password').type).toBe('password');
    el('eye').click();
    expect(el<HTMLInputElement>('password').type).toBe('text');
    expect(el('eye').getAttribute('aria-pressed')).toBe('true');
    expect(el('eye').getAttribute('aria-label')).toBe('Hide password');
    el('eye').click();
    expect(el<HTMLInputElement>('password').type).toBe('password');
    expect(el('caps').hidden).toBe(true);
    el('password').dispatchEvent(new KeyboardEvent('keydown', { key: 'a', modifierCapsLock: true, bubbles: true }));
    expect(el('caps').hidden).toBe(false);
    el('password').dispatchEvent(new KeyboardEvent('keyup', { key: 'a', bubbles: true }));
    expect(el('caps').hidden).toBe(true);
  });

  it('explains instead of showing a form when password login is off because the connection is plain HTTP', async () => {
    await boot({ login_enabled: false, authenticated: false, login_blocked_reason: 'plain HTTP' });
    expect(el('form').hidden).toBe(true);
    expect(el('notice').hidden).toBe(false);
    expect(el('notice').textContent).toContain('https://');
  });

  it('sends people with no password logins to the token page, and signed-in people to the console', async () => {
    await boot({ login_enabled: false, authenticated: false });
    expect(go).toHaveBeenCalledWith('./#/token');
    await boot({ login_enabled: true, authenticated: true });
    expect(go).toHaveBeenCalledWith('./');
  });
});

describe('first sign-in guidance', () => {
  const clip = () => {
    const writeText = vi.fn(async () => undefined);
    Object.defineProperty(window.navigator, 'clipboard', { value: { writeText }, configurable: true });
    return writeText;
  };

  it('offers a collapsed "Need an account?" with the two commands, and says there is no default account', async () => {
    await boot();
    const help = el<HTMLDetailsElement>('help');
    expect(help.hidden).toBe(false);
    expect(help.open).toBe(false);
    expect(help.querySelector('summary')!.textContent).toBe('Need an account?');
    const text = help.textContent!;
    expect(text).toContain('There is no default account');
    expect(text).toContain('fluxctl user add <name> --role <role>');
    expect(text).toContain('fluxctl user passwd <name>');
    expect(text).toContain('there is no default one');
    expect(text).toContain('Use an API token instead');
    expect(help.querySelectorAll('[data-copy]').length).toBe(2);
    // keyboard: a <summary> is a native, focusable toggle (Enter and Space), and nothing removes it from the tab order
    expect(help.querySelector('summary')!.hasAttribute('tabindex')).toBe(false);
    help.querySelector('summary')!.click();
    expect(help.open).toBe(true);
  });

  it('shows the same help whether or not the typed user exists, and never writes to it', async () => {
    const run = async (name: string) => {
      await boot(session, async () => json(401, { code: 'INVALID_CREDENTIALS', error: 'x' }));
      const before = el('help').textContent;
      type('username', name);
      el('next').click();
      type('password', 'some wrong password');
      submit();
      await tick();
      expect(el('help').textContent).toBe(before);
      return before;
    };
    expect(await run('alice')).toBe(await run('nobody-here'));
  });

  it('copy buttons put each command on the clipboard and say so', async () => {
    const writeText = clip();
    await boot();
    const [add, pw] = Array.from(document.querySelectorAll<HTMLButtonElement>('#help [data-copy]'));
    expect(add.getAttribute('aria-label')).toContain('Copy command');
    add.click();
    await tick(1);
    expect(writeText).toHaveBeenLastCalledWith('fluxctl user add <name> --role <role>');
    expect(add.textContent).toBe('Copied');
    expect(el('copy-status').textContent).toBe('Command copied');
    pw.click();
    await tick(1);
    expect(writeText).toHaveBeenLastCalledWith('fluxctl user passwd <name>');
    await tick(1600);
    expect(add.textContent).toBe('Copy');
    expect(el('copy-status').textContent).toBe('');
  });

  it('with password login set up but no users, shows only the setup panel with the first-admin command', async () => {
    const writeText = clip();
    await boot({ login_enabled: false, setup_required: true, authenticated: false });
    expect(el('form').hidden).toBe(true);
    expect(el('help').hidden).toBe(true);
    expect(el('notice').hidden).toBe(true);
    expect(el('setup').hidden).toBe(false);
    expect(el('title').textContent).toBe('Set up FluxVM Studio');
    expect(el('sub').hidden).toBe(true);
    const t = el('setup').textContent!;
    expect(t).toContain('no default account');
    expect(t).toContain('fluxctl user add <name> --role admin');
    expect(go).not.toHaveBeenCalled();
    el('setup').querySelector<HTMLButtonElement>('[data-copy]')!.click();
    await tick(1);
    expect(writeText).toHaveBeenCalledWith('fluxctl user add <name> --role admin');
  });
});

describe('accessibility and hygiene of the static files', () => {
  beforeEach(() => { document.documentElement.innerHTML = html.replace(/^[\s\S]*?<html[^>]*>/, '').replace(/<\/html>[\s\S]*$/, ''); });

  it('inputs have labels, the right autocomplete and 16px+ text', () => {
    for (const [id, ac] of [['username', 'username'], ['password', 'current-password']] as const) {
      const i = el<HTMLInputElement>(id);
      expect(document.querySelector(`label[for="${id}"]`)).not.toBeNull();
      expect(i.getAttribute('autocomplete')).toBe(ac);
      expect(i.required).toBe(true);
    }
    expect(el<HTMLInputElement>('username').getAttribute('autocapitalize')).toBe('none');
    expect(css).toMatch(/\.field input \{[^}]*font-size: 17px/);
    for (const id of ['next', 'submit', 'eye']) expect(el(id).getAttribute('aria-label')).toBeTruthy();
    expect(el('eye').getAttribute('aria-pressed')).toBe('false');
    expect(document.querySelectorAll('h1').length).toBe(1);
    expect(el('card').getAttribute('aria-labelledby')).toBe('title');
    expect(html).toMatch(/name="viewport" content="width=device-width,initial-scale=1/);
    expect(html).not.toMatch(/\bautofocus\b/);
  });

  it('has no inline script or style, no web fonts and no external requests (the docs link is a plain anchor)', () => {
    for (const s of Array.from(document.querySelectorAll('script'))) expect(s.getAttribute('src')).toMatch(/^\.\//);
    expect(html).not.toMatch(/<script(?![^>]*\bsrc=)/);
    expect(html).not.toMatch(/\sstyle=/);
    expect(css).not.toMatch(/@import|@font-face|url\(/);
    expect(code.replace(/^\s*\/\/.*$/gm, '')).not.toMatch(/https?:\/\/[a-z0-9]/i);
    const external = Array.from(document.querySelectorAll('[src],[href]'))
      .map((n) => n.getAttribute('src') ?? n.getAttribute('href') ?? '')
      .filter((u) => /^https?:/.test(u));
    expect(external).toEqual(['https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/public-access.md']);
    expect(document.querySelector('a[href^="https:"]')!.getAttribute('rel')).toContain('noopener');
    expect(css).toMatch(/font-family: var\(--font\)/);
    expect(css).toMatch(/--font: -apple-system, BlinkMacSystemFont, "SF Pro Text"/);
  });

  it('honours reduced motion, high contrast, forced colours and both themes', () => {
    expect(css).toContain('prefers-reduced-motion: reduce');
    expect(css).toContain('prefers-contrast: more');
    expect(css).toContain('forced-colors: active');
    expect(css).toContain('[data-theme="dark"]');
    expect(css).toContain('backdrop-filter');
    expect(css).toMatch(/\.card \{[^}]*background: var\(--card-solid\)/); // solid fallback
    expect(css).toMatch(/:focus-visible/);
  });

  it('formats the countdown', () => {
    expect(L.clock(272)).toBe('4:32');
    expect(L.clock(59.2)).toBe('1:00');
    expect(L.clock(5)).toBe('0:05');
    expect(L.apiBase({ pathname: '/flux/console/login.html' })).toBe('/flux');
    expect(L.apiBase({ pathname: '/console/login.html' })).toBe('');
  });

  describe('while the daemon restarts', () => {
    const bootDown = (fetchImpl: (url: string) => Promise<Response>) => {
      document.documentElement.innerHTML = html.replace(/^[\s\S]*?<html[^>]*>/, '').replace(/<\/html>[\s\S]*$/, '');
      go = vi.fn();
      fetchMock = vi.fn(fetchImpl);
      return L.init(window, { fetch: fetchMock, go });
    };

    it('says it is restarting (not a dead end) and shows the form on its own once the daemon answers', async () => {
      let up = false;
      bootDown(async (url) => {
        if (!up) throw new TypeError('Failed to fetch');
        return String(url).endsWith('/v1/auth/session') ? json(200, session) : json(401, {});
      });
      await tick(10);
      expect(el('notice').hidden).toBe(false);
      expect(el('notice').textContent).toBe('FluxVM is restarting, retrying...');
      expect(el('form').hidden).toBe(true);
      const before = fetchMock.mock.calls.length;
      await tick(10_000); // keeps trying, with backoff
      expect(fetchMock.mock.calls.length).toBeGreaterThan(before);
      expect(el('notice').hidden).toBe(false);
      up = true;
      await tick(10_000);
      expect(el('form').hidden).toBe(false);
      expect(el('notice').hidden).toBe(true);
      expect(el('card').getAttribute('data-state')).toBe('ready');
      expect(go).not.toHaveBeenCalled();
    });

    it('treats a proxy 502/503/504 like an unreachable daemon', async () => {
      let status = 503;
      bootDown(async () => (status === 200 ? json(200, session) : json(status, {})));
      await tick(10);
      expect(el('notice').textContent).toBe('FluxVM is restarting, retrying...');
      status = 200;
      await tick(10_000);
      expect(el('form').hidden).toBe(false);
    });

    it('a sign-in that hits the restart says so, keeps the form, and offers to continue when the daemon is back', async () => {
      let up = true;
      await boot(session, async () => {
        throw new TypeError('Failed to fetch');
      });
      type('username', 'dana');
      el('next').click();
      await tick();
      type('password', 'dummy-password');
      fetchMock.mockImplementation(async (url: string) => {
        if (!up) throw new TypeError('Failed to fetch');
        return String(url).endsWith('/v1/auth/session') ? json(200, session) : json(401, {});
      });
      up = false;
      submit();
      await tick(10);
      expect(el('msg-text').textContent).toBe('FluxVM is restarting, retrying...');
      expect(el<HTMLInputElement>('password').value).toBe('dummy-password');
      expect(loginCalls().length).toBe(1);
      up = true;
      await tick(10_000);
      expect(el('msg-text').textContent).toMatch(/Back online/);
      expect(loginCalls().length).toBe(1); // never re-sent on its own
    });
  });
});
