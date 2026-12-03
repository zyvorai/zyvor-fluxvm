import { describe, expect, it } from 'vitest';
import { keysProblem, parseKeys, userProblem } from './sshkeys';

const ed = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIabc me@mac';

describe('ssh keys', () => {
  it('splits lines and drops blanks and comments', () => {
    expect(parseKeys(`\n# mine\n  ${ed}  \n\n`)).toEqual([ed]);
  });
  it('accepts public keys and refuses junk', () => {
    expect(keysProblem(ed)).toBe('');
    expect(keysProblem('')).toMatch(/at least one/);
    expect(keysProblem('hello world')).toMatch(/Not a public SSH key/);
  });
  it('refuses a private key before it is sent', () => {
    expect(keysProblem('-----BEGIN OPENSSH PRIVATE KEY-----\nabc')).toMatch(/private key/);
  });
  it('checks the user name', () => {
    expect(userProblem('root')).toBe('');
    expect(userProblem('a b')).not.toBe('');
  });
});
