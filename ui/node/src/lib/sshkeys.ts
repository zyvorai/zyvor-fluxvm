// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

/** One public key per line; blank lines and `#` comments are dropped. */
export const parseKeys = (text: string): string[] =>
  text.split('\n').map((l) => l.trim()).filter((l) => l && !l.startsWith('#'));

/** Why these lines cannot be sent, or '' when they can. Catches a pasted private key before it leaves the browser. */
export function keysProblem(text: string): string {
  if (/PRIVATE KEY/.test(text)) return 'That is a private key. Paste the public key (the .pub file) instead.';
  const keys = parseKeys(text);
  if (!keys.length) return 'Paste at least one public key.';
  const bad = keys.find((k) => !/^(ssh-(ed25519|rsa|dss)|ecdsa-sha2-\S+|sk-\S+)\s+[A-Za-z0-9+/=]+(\s.*)?$/.test(k));
  return bad ? `Not a public SSH key: ${bad.slice(0, 40)}` : '';
}

export const userProblem = (u: string): string => (/^[a-z_][a-z0-9_-]{0,31}$/i.test(u) ? '' : 'Enter a guest user name.');
