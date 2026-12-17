// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import {
  approvalIdFrom, branchProblem, changeTotal, changeWords, chunkPlan, detailText, diffLines, droppedBy, filePathProblem, filterSteps, fmtBytes, gitTone, gitWord, isHex64, joinPath, maskSecret,
  parentPath, pathProblem, planWords, portProblem, replayTone, secondsProblem, sha256Hex, shq, splitPaths, sshCommand, stepTone, toB64Utf8, topLevelPath, undoTarget, utf8Text, warmProblem, type RewindPoint, type Step,
} from './agentSession';

describe('approvals', () => {
  it('finds the approval id in the daemon text', () => {
    const id = 'aaaaaaaa-0000-0000-0000-000000000001';
    expect(approvalIdFrom(`this command needs an operator's approval (approval_id ${id}): approve it with POST`)).toBe(id);
    expect(approvalIdFrom('nothing here')).toBeNull();
    expect(approvalIdFrom('approval_id not-a-uuid-at-all-not-a-uuid-at-all-xx')).toBeNull();
  });
});

describe('paths and names', () => {
  it('follows the daemon file path rule', () => {
    expect(pathProblem('/workspace/a.txt')).toBe('');
    expect(pathProblem('workspace')).toMatch(/start with/);
    expect(pathProblem('/a/../b')).toMatch(/\.\./);
    expect(pathProblem('/a\nb')).toMatch(/newline/);
    expect(pathProblem('/' + 'x'.repeat(4100))).toMatch(/4096/);
    expect(filePathProblem('/workspace/')).toMatch(/file/);
    expect(filePathProblem('/workspace/a')).toBe('');
  });
  it('joins and splits', () => {
    expect(joinPath('/', 'a')).toBe('/a');
    expect(joinPath('/workspace/', 'a')).toBe('/workspace/a');
    expect(parentPath('/workspace/src')).toBe('/workspace');
    expect(parentPath('/workspace')).toBe('/');
    expect(parentPath('/')).toBe('/');
  });
  it('knows a top level path (the daemon refuses to delete those)', () => {
    expect(topLevelPath('/')).toBe(true);
    expect(topLevelPath('/etc')).toBe(true);
    expect(topLevelPath('/etc/')).toBe(true);
    expect(topLevelPath('/workspace/a')).toBe(false);
  });
  it('accepts the branch names git accepts and refuses option look-alikes', () => {
    for (const ok of ['main', 'feature/x-1', 'v1.2']) expect(branchProblem(ok)).toBe('');
    for (const bad of ['', '-x', '/x', '.x', 'x/', 'x.', 'a..b', 'a//b', 'a@{b', 'a.lock', 'sp ace']) expect(branchProblem(bad), bad).not.toBe('');
  });
  it('checks ports and seconds', () => {
    expect(portProblem('3000')).toBe('');
    expect(portProblem('0')).not.toBe('');
    expect(portProblem('70000')).not.toBe('');
    expect(portProblem('80', 1024)).not.toBe('');
    expect(secondsProblem('60', 3600)).toBe('');
    expect(secondsProblem('0', 3600)).not.toBe('');
    expect(secondsProblem('90000', 86400)).toMatch(/86,400/);
    expect(warmProblem('64')).toBe('');
    expect(warmProblem('65')).not.toBe('');
    expect(warmProblem('1.5')).not.toBe('');
  });
  it('splits path lists', () => expect(splitPaths('/a, /b\n/c,, ')).toEqual(['/a', '/b', '/c']));
  it('is hex only for 64 hex digits', () => {
    expect(isHex64('a'.repeat(64))).toBe(true);
    expect(isHex64('g'.repeat(64))).toBe(false);
    expect(isHex64('a'.repeat(63))).toBe(false);
  });
});

describe('secrets', () => {
  it('masks all but the ends', () => {
    expect(maskSecret('0123456789abcdef0123456789abcdef')).toBe('012345…cdef');
    expect(maskSecret('short')).toBe('••••');
    expect(maskSecret('0123456789abcdef0123456789abcdef')).not.toContain('6789abcdef0123');
  });
});

describe('sizes and chunks', () => {
  it('formats bytes', () => {
    expect(fmtBytes(0)).toBe('0 B');
    expect(fmtBytes(1536)).toBe('1.5 KiB');
    expect(fmtBytes(5 * 1024 * 1024)).toBe('5.0 MiB');
    expect(fmtBytes(null)).toBe('—');
  });
  it('plans chunks and resumes mid file', () => {
    expect(chunkPlan(10, 4)).toEqual([{ offset: 0, length: 4 }, { offset: 4, length: 4 }, { offset: 8, length: 2 }]);
    expect(chunkPlan(10, 4, 8)).toEqual([{ offset: 8, length: 2 }]);
    expect(chunkPlan(10, 4, 10)).toEqual([]);
    expect(chunkPlan(0, 4)).toEqual([]);
  });
  it('hashes like sha256sum', async () => {
    expect(await sha256Hex(new TextEncoder().encode('abc').buffer as ArrayBuffer)).toBe('ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad');
  });
  it('round trips text through base64', () => {
    expect(utf8Text(toB64Utf8('héllo\n✓'))).toBe('héllo\n✓');
    expect(utf8Text(btoa('ÿþ'))).toBeNull(); // not UTF-8: a binary file
  });
});

describe('git', () => {
  it('words and tones for a status pair', () => {
    expect(gitWord({ index: '?', worktree: '?', path: 'a' })).toBe('untracked');
    expect(gitWord({ index: ' ', worktree: 'M', path: 'a' })).toBe('modified');
    expect(gitWord({ index: 'A', worktree: ' ', path: 'a' })).toBe('added (staged)');
    expect(gitWord({ index: 'M', worktree: 'M', path: 'a' })).toBe('modified, then changed again');
    expect(gitTone({ index: 'U', worktree: 'U', path: 'a' })).toBe('bad');
    expect(gitTone({ index: '?', worktree: '?', path: 'a' })).toBe('warn');
  });
  it('classifies diff lines', () => {
    const k = diffLines('diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n c').map((l) => l.kind);
    expect(k).toEqual(['meta', 'meta', 'meta', 'hunk', 'del', 'add', 'ctx']);
  });
});

describe('ssh', () => {
  it('quotes only what needs it', () => {
    expect(shq('plain-1.2/x')).toBe('plain-1.2/x');
    expect(shq("it's")).toBe("'it'\\''s'");
  });
  it('builds the command for an address and for a vsock socket', () => {
    expect(sshCommand({ user: 'agent', host: '10.0.2.20', identity_file: '/k/id', ssh_options: ['-o', 'StrictHostKeyChecking=yes'] })).toBe('ssh -i /k/id -o StrictHostKeyChecking=yes agent@10.0.2.20');
    expect(sshCommand({ user: 'agent', host: null, vsock_socket: '/run/vsock.sock', identity_file: '/k/id' })).toContain('ProxyCommand=');
  });
});

const pts: RewindPoint[] = [1, 2, 3].map((n) => ({ tag: 'rw-' + n, memory: false, created_at: '2026-01-01T00:00:00Z', trigger: 'exec', command: 'c' + n }));
describe('rewind', () => {
  it('goes back n steps from the newest point', () => {
    expect(undoTarget(pts, 1)).toBe(2);
    expect(undoTarget(pts, 3)).toBe(0);
  });
  it('counts the points an undo drops', () => {
    expect(droppedBy(pts, 2)).toBe(0);
    expect(droppedBy(pts, 0)).toBe(2);
    expect(droppedBy([], 0)).toBe(0);
  });
});

const steps: Step[] = [
  { seq: 0, ts: 't', source: 'vm', kind: 'vm.started', detail: { vm: 'a' } },
  { seq: 1, ts: 't', source: 'ledger', kind: 'exec', detail: { command: 'make test' } },
  { seq: 2, ts: 't', source: 'ledger', kind: 'exec.refused', detail: { reason: 'blocked' } },
];
describe('timeline', () => {
  it('filters by source and text', () => {
    expect(filterSteps(steps, 'all', '').length).toBe(3);
    expect(filterSteps(steps, 'vm', '').map((s) => s.seq)).toEqual([0]);
    expect(filterSteps(steps, 'ledger', 'make').map((s) => s.seq)).toEqual([1]);
    expect(filterSteps(steps, 'all', 'BLOCKED').map((s) => s.seq)).toEqual([2]);
  });
  it('tones refusals as bad and machine steps as info', () => {
    expect(stepTone(steps[2])).toBe('bad');
    expect(stepTone(steps[0])).toBe('info');
    expect(stepTone(steps[1])).toBe('ok');
  });
  it('shortens long details', () => expect(detailText({ x: 'y'.repeat(300) }, 20).length).toBe(20));
});

describe('promote and replay', () => {
  it('summarises a plan', () => {
    expect(planWords({ apply: [{ path: '/a', kind: 'added' }], already_applied: [], conflicts: [], untouched: 0 })).toBe('1 to apply');
    expect(planWords({ apply: [], already_applied: ['/b'], conflicts: [{ path: '/c', reason: 'x' }], untouched: 0 })).toBe('0 to apply, 1 in conflict, 1 already there');
  });
  it('tones a replayed step', () => {
    expect(replayTone({ step: 1, command: 'a', status: 'ok', same_exit_code: true })).toBe('ok');
    expect(replayTone({ step: 1, command: 'a', status: 'ok', same_exit_code: false })).toBe('warn');
    expect(replayTone({ step: 1, command: 'a', status: 'refused' })).toBe('bad');
  });
});

describe('sandbox changes', () => {
  it('counts and words them', () => {
    expect(changeTotal(undefined)).toBe(0);
    expect(changeWords({ added: ['a'], modified: ['b', 'c'], deleted: [] })).toBe('1 added, 2 changed');
    expect(changeWords({ added: [], modified: [], deleted: [] })).toBe('no changes');
  });
});
