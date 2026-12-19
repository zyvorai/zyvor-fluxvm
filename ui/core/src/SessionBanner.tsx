// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useCallback, useEffect, useState } from 'react';
import { authSession, cookieSignOut } from './api';
import { type Expiry, expirySoon, forgetSessionClock, signInUrl } from './sessionClock';

const clockText = (ms: number): string => new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
const minutes = (s: number): string => (s <= 60 ? 'less than a minute' : `${Math.ceil(s / 60)} minutes`);

/** A non-blocking strip shown within 5 minutes of the session's idle or absolute end. Nothing here ends the session by itself. */
export function SessionBanner() {
  const [soon, setSoon] = useState<Expiry | null>(null);
  const [busy, setBusy] = useState(false);
  const check = useCallback(() => setSoon(expirySoon()), []);
  useEffect(() => {
    check();
    const t = setInterval(check, 15_000);
    document.addEventListener('visibilitychange', check);
    return () => {
      clearInterval(t);
      document.removeEventListener('visibilitychange', check);
    };
  }, [check]);
  const stay = async () => {
    setBusy(true);
    await authSession(); // an authenticated request: the daemon moves the idle limit, and the clock is re-read
    setBusy(false);
    check();
  };
  const again = async () => {
    // Sign out first, so the sign-in page shows the form (not "already signed in"), then come back to this page.
    const to = signInUrl(location, '');
    await cookieSignOut();
    forgetSessionClock();
    location.assign(to);
  };
  if (!soon) return null;
  if (soon.kind === 'idle')
    return (
      <div className="fx-session" role="status" aria-live="polite">
        <span>
          <strong>You will be signed out in {minutes(soon.secondsLeft)}</strong> because this session has been idle.
        </span>
        <button type="button" onClick={stay} disabled={busy}>
          Stay signed in
        </button>
      </div>
    );
  return (
    <div className="fx-session" role="status" aria-live="polite">
      <span>
        <strong>Your session ends at {clockText(soon.atMs)}</strong> (its time limit; activity does not extend it).
      </span>
      <button type="button" onClick={again}>
        Sign in again
      </button>
    </div>
  );
}
