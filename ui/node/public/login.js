// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Studio sign-in page: username first, then the password slides in (progressive disclosure). Plain script, no
// dependencies, no inline code (the console CSP forbids it). The second step always appears, whether or not the user
// exists, so the page never reveals who has an account.
(function (root, factory) {
  var api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else if (root && root.document && !root.__FLUX_LOGIN_MANUAL__) api.init(root);
})(typeof window !== 'undefined' ? window : this, function () {
  'use strict';

  /** `/console/login.html` -> '' ; behind a proxy prefix `/flux/console/login.html` -> '/flux'. */
  function apiBase(loc) {
    return loc.pathname.replace(/\/console(\/.*)?$/, '').replace(/\/+$/, '');
  }

  var RESTARTING = 'FluxVM is restarting, retrying...';

  /** What a restarting daemon looks like: the connection fails, or a proxy in front answers 502/503/504. */
  function unreachable(status) { return status === 502 || status === 503 || status === 504; }

  /**
   * The Studio route to return to after signing in: `?next=%23%2Fmachines%2Fweb` -> '#/machines/web'. Only a `#/...`
   * fragment of this same page is accepted, so it can never send the browser anywhere else.
   */
  function nextHash(loc) {
    var m = /[?&]next=([^&]*)/.exec(loc.search || '');
    if (!m) return '';
    var v = '';
    try { v = decodeURIComponent(m[1]); } catch (e) { return ''; }
    return /^#\/[A-Za-z0-9\-._~\/?=&%:@,+]{0,300}$/.test(v) && v !== '#/token' ? v : '';
  }

  /** Why the user is here again: `?ended=idle&n=240` or `?ended=max&n=24`. Plain text only, from numbers. */
  function endedText(loc) {
    var q = loc.search || '';
    var k = /[?&]ended=(idle|max)(&|$)/.exec(q);
    var n = /[?&]n=(\d{1,5})(&|$)/.exec(q);
    if (!k) return '';
    var v = n ? Number(n[1]) : 0;
    if (k[1] === 'idle') return v ? 'Your session ended after ' + v + ' minute' + (v === 1 ? '' : 's') + ' of inactivity. Sign in to carry on where you were.' : 'Your session ended after a period of inactivity. Sign in to carry on where you were.';
    return v ? 'Your session reached its ' + v + '-hour limit. Sign in to carry on where you were.' : 'Your session reached its time limit. Sign in to carry on where you were.';
  }

  /** 272 -> "4:32". */
  function clock(total) {
    var s = Math.max(0, Math.ceil(total));
    var m = Math.floor(s / 60);
    var r = s % 60;
    return m + ':' + (r < 10 ? '0' : '') + r;
  }

  function init(win, opts) {
    opts = opts || {};
    var doc = win.document;
    var $ = function (id) { return doc.getElementById(id); };
    var card = $('card'), form = $('form'), user = $('username'), pass = $('password');
    var next = $('next'), submit = $('submit'), back = $('back'), eye = $('eye'), caps = $('caps');
    var reveal = $('reveal'), msg = $('msg'), msgText = $('msg-text'), count = $('count');
    var notice = $('notice'), alt = $('alt'), version = $('version'), sub = $('sub');
    var help = $('help'), setup = $('setup'), title = $('title'), copyStatus = $('copy-status');
    var doFetch = opts.fetch || win.fetch.bind(win);
    var base = apiBase(win.location);
    var step = 'user';
    var busy = false;
    var timer = 0;
    var until = 0;
    var retryMs = opts.retryMs || 1500;
    var go = opts.go || function (url) { win.location.replace(url); };
    var returnTo = './' + nextHash(win.location); // where signing in leads: the page the user was on, else Studio's home
    var endedEl = $('ended');
    var endedMsg = endedText(win.location);
    if (endedEl && endedMsg) { endedEl.textContent = endedMsg; endedEl.hidden = false; }

    function setStep(s) {
      step = s;
      card.setAttribute('data-step', s);
      var open = s === 'pass';
      if (open) { reveal.removeAttribute('inert'); reveal.setAttribute('aria-hidden', 'false'); }
      else { reveal.setAttribute('inert', ''); reveal.setAttribute('aria-hidden', 'true'); }
      user.readOnly = open;
      sync();
    }

    function sync() {
      next.disabled = busy || !user.value.trim();
      submit.disabled = busy || !pass.value || locked();
      submit.classList.toggle('busy', busy);
      submit.setAttribute('aria-busy', busy ? 'true' : 'false');
      submit.setAttribute('aria-label', busy ? 'Signing in' : 'Sign in');
    }

    function locked() { return until > Date.now(); }

    function say(text, opts2) {
      opts2 = opts2 || {};
      msgText.textContent = text;
      count.textContent = opts2.count || '';
      msg.classList.toggle('show', !!text);
      if (text && opts2.shake) {
        card.classList.remove('shake');
        void card.offsetWidth; // restart the animation
        card.classList.add('shake');
      }
    }

    function stopTimer() { if (timer) { win.clearInterval(timer); timer = 0; } }

    function lockout(seconds) {
      until = Date.now() + seconds * 1000;
      stopTimer();
      var tick = function () {
        var left = (until - Date.now()) / 1000;
        if (left <= 0) {
          stopTimer();
          until = 0;
          say('');
          sync();
          return;
        }
        // The sentence is announced once; the ticking number is visual only (aria-hidden).
        count.textContent = 'Try again in ' + clock(left);
      };
      say('Too many attempts.', { shake: true, count: 'Try again in ' + clock(seconds) });
      timer = win.setInterval(tick, 1000);
      sync();
    }

    function toPassword() {
      if (!user.value.trim()) return;
      say('');
      setStep('pass');
      // Move focus once the row is interactive. Never reveals anything about the account: this always happens.
      win.setTimeout(function () { pass.focus({ preventScroll: true }); }, 30);
    }

    function toUser() {
      stopTimer();
      until = 0;
      pass.value = '';
      say('');
      setStep('user');
      user.focus();
    }

    function showPassword(on) {
      pass.type = on ? 'text' : 'password';
      eye.setAttribute('aria-pressed', on ? 'true' : 'false');
      eye.setAttribute('aria-label', on ? 'Hide password' : 'Show password');
    }

    async function signIn() {
      if (busy || locked() || !pass.value) return;
      busy = true;
      say('');
      sync();
      var res, body = {};
      try {
        res = await doFetch(base + '/v1/auth/login', {
          method: 'POST',
          credentials: 'same-origin',
          cache: 'no-store',
          headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
          body: JSON.stringify({ username: user.value.trim(), password: pass.value }),
        });
        try { body = await res.json(); } catch (e) { body = {}; }
      } catch (e) {
        busy = false;
        say(RESTARTING, { shake: true });
        sync();
        watchDaemon();
        return;
      }
      if (unreachable(res.status)) {
        busy = false;
        say(RESTARTING, { shake: true });
        sync();
        watchDaemon();
        return;
      }
      if (res.ok) {
        pass.value = '';
        card.setAttribute('data-state', 'done');
        // Keep the spinner up while the console loads.
        go(returnTo);
        return;
      }
      busy = false;
      pass.value = '';
      if (res.status === 429) {
        var secs = Number(body.retry_after_seconds) || Number(res.headers && res.headers.get && res.headers.get('Retry-After')) || 60;
        lockout(secs);
      } else if (res.status === 401) {
        say('Incorrect username or password', { shake: true });
        pass.focus();
      } else if (body && body.error) {
        say(String(body.error), { shake: true });
      } else {
        say('Something went wrong. Try again.', { shake: true });
      }
      sync();
    }

    // After a failed sign-in because the daemon is down: ask the session endpoint until it answers, then clear the message so
    // the user can press Sign in again. The password is never sent twice on its own.
    var watching = false;
    function watchDaemon() {
      if (watching) return;
      watching = true;
      var delay = retryMs;
      var tryOnce = function () {
        doFetch(base + '/v1/auth/session', { credentials: 'same-origin', cache: 'no-store', headers: { Accept: 'application/json' } })
          .then(function (r) {
            if (unreachable(r.status)) throw new Error('down');
            watching = false;
            if (msgText.textContent === RESTARTING) say('Back online. Press Sign in to continue.');
          })
          .catch(function () {
            delay = Math.min(Math.round(delay * 1.5), 5000);
            win.setTimeout(tryOnce, delay);
          });
      };
      win.setTimeout(tryOnce, delay);
    }

    form.addEventListener('submit', function (e) {
      e.preventDefault();
      if (step === 'user') toPassword();
      else signIn();
    });
    next.addEventListener('click', toPassword);
    back.addEventListener('click', toUser);
    eye.addEventListener('click', function () { showPassword(pass.type === 'password'); pass.focus(); });
    user.addEventListener('input', sync);
    pass.addEventListener('input', sync);
    var capsCheck = function (e) {
      var on = !!(e.getModifierState && e.getModifierState('CapsLock'));
      caps.hidden = !on;
    };
    pass.addEventListener('keydown', capsCheck);
    pass.addEventListener('keyup', capsCheck);
    pass.addEventListener('blur', function () { caps.hidden = true; });
    user.addEventListener('keydown', function (e) {
      if (e.key === 'Enter') { e.preventDefault(); toPassword(); }
    });
    doc.addEventListener('keydown', function (e) {
      if (e.key === 'Escape' && step === 'pass' && !busy) toUser();
    });

    // Copy buttons next to the commands in the help and the first-run panel.
    function copyText(text) {
      var nav = win.navigator;
      if (nav && nav.clipboard && nav.clipboard.writeText) return nav.clipboard.writeText(text);
      return new Promise(function (resolve, reject) {
        try {
          var t = doc.createElement('textarea');
          t.value = text;
          t.setAttribute('readonly', '');
          t.className = 'sr-only';
          doc.body.appendChild(t);
          t.select();
          var done = doc.execCommand && doc.execCommand('copy');
          doc.body.removeChild(t);
          done ? resolve() : reject(new Error('copy failed'));
        } catch (e) { reject(e); }
      });
    }
    Array.prototype.forEach.call(doc.querySelectorAll('[data-copy]'), function (b) {
      b.addEventListener('click', function () {
        var text = b.getAttribute('data-copy');
        copyText(text).then(function () {
          b.textContent = 'Copied';
          copyStatus.textContent = 'Command copied';
          win.setTimeout(function () { b.textContent = 'Copy'; copyStatus.textContent = ''; }, 1500);
        }, function () { copyStatus.textContent = 'Could not copy. Select the command and copy it.'; });
      });
    });

    // What does this daemon offer? Decides between the form, an explanation, and the token page.
    function learn(delay) {
      delay = delay || retryMs;
      return doFetch(base + '/v1/auth/session', { credentials: 'same-origin', cache: 'no-store', headers: { Accept: 'application/json' } })
        .then(function (r) {
          if (unreachable(r.status)) throw new Error('daemon unreachable');
          return r.json();
        })
        .then(function (s) {
          notice.hidden = true;
          notice.textContent = '';
          if (s && s.version) version.textContent = 'FluxVM ' + s.version;
          if (s && s.authenticated) { go(returnTo); return; }
          card.setAttribute('data-state', 'ready');
          if (s && s.setup_required) {
            // Password login is set up but nobody can sign in yet: say how to create the first account, nothing else.
            title.textContent = 'Set up FluxVM Studio';
            sub.hidden = true;
            setup.hidden = false;
            alt.hidden = false;
            return;
          }
          if (s && s.login_enabled) {
            form.hidden = false;
            alt.hidden = false;
            help.hidden = false;
            sync();
            return;
          }
          if (s && s.login_blocked_reason) {
            sub.textContent = '';
            notice.hidden = false;
            notice.textContent = 'Password sign-in is off for this connection. This page is not secure (plain HTTP), and a password sent here could be read by others on the network. Open the https:// address of this site, or ask whoever runs FluxVM to put it behind HTTPS.';
            return;
          }
          // No password logins configured: the API-token page is the way in.
          go('./#/token');
        })
        .catch(function () {
          // Most often the daemon is restarting for a few seconds: say so and keep trying on our own.
          card.setAttribute('data-state', 'error');
          notice.hidden = false;
          notice.textContent = RESTARTING;
          return new Promise(function (resolve) {
            win.setTimeout(function () { resolve(learn(Math.min(Math.round(delay * 1.5), 5000))); }, delay);
          });
        });
    }

    var ready = opts.noLearn ? Promise.resolve() : learn();
    return { ready: ready, state: function () { return { step: step, busy: busy, locked: locked() }; }, toUser: toUser };
  }

  return { init: init, clock: clock, apiBase: apiBase, nextHash: nextHash, endedText: endedText, RESTARTING: RESTARTING };
});
