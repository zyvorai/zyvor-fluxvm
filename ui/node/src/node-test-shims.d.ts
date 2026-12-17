// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Just enough of Node's types for the sign-in page test to read the static files it checks.
declare module 'node:fs' {
  export function readFileSync(path: string, encoding: 'utf8'): string;
}
declare module 'node:url' {
  export function fileURLToPath(url: URL): string;
}
declare module 'node:path' {
  const path: { resolve(...parts: string[]): string };
  export default path;
}
declare const process: { cwd(): string };
