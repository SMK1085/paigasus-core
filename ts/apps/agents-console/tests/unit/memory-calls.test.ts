// SPDX-License-Identifier: Apache-2.0
//
// The wrapper of the memory calls (SMA-799 PR 3, Task 9). A call that throws never reaches the panel as an
// exception. A write gives `unknown-result`, because the host may have stored the change. A read gives
// `unavailable`.
import { beforeEach, describe, expect, it, vi } from 'vitest';

const actions = vi.hoisted(() => ({
  listMemoryFilesAction: vi.fn(),
  getMemoryFileAction: vi.fn(),
  putMemoryFileAction: vi.fn(),
  deleteMemoryFileAction: vi.fn(),
}));
const { memoryCalls, settle } = await import('../../app/_components/memory-calls');
// The panel gets the actions as a prop (SMA-976), so the test passes the mocks the same way.
const { deleteCall, getCall, listCall, putCall } = memoryCalls({
  list: actions.listMemoryFilesAction,
  get: actions.getMemoryFileAction,
  put: actions.putMemoryFileAction,
  delete: actions.deleteMemoryFileAction,
});

const WRITE = { inboxPrn: 'prn:pgs:agents::o:inbox/i', path: '/a.md', content: 'x', expected: { kind: 'absent' } } as const;
const LOST = new Error('network lost');

beforeEach(() => {
  for (const mock of Object.values(actions)) mock.mockReset();
});

describe('the wrapper of the memory calls', () => {
  it('a put that throws is an unknown result', async () => {
    actions.putMemoryFileAction.mockRejectedValue(LOST);
    await expect(putCall(WRITE)).resolves.toEqual({ kind: 'unknown-result', correlationId: null });
  });

  it('a delete that throws is an unknown result', async () => {
    actions.deleteMemoryFileAction.mockRejectedValue(LOST);
    await expect(deleteCall({ inboxPrn: WRITE.inboxPrn, path: '/a.md', version: 'v1' })).resolves.toEqual({ kind: 'unknown-result', correlationId: null });
  });

  it('a read that throws is unavailable, never an unknown result', async () => {
    actions.getMemoryFileAction.mockRejectedValue(LOST);
    actions.listMemoryFilesAction.mockRejectedValue(LOST);
    await expect(getCall(WRITE.inboxPrn, '/a.md')).resolves.toEqual({ kind: 'unavailable', correlationId: null });
    await expect(listCall(WRITE.inboxPrn)).resolves.toEqual({ kind: 'unavailable', correlationId: null });
  });

  it('a call that does not throw passes its result through', async () => {
    actions.putMemoryFileAction.mockResolvedValue({ kind: 'conflict' });
    await expect(putCall(WRITE)).resolves.toEqual({ kind: 'conflict' });
    expect(actions.putMemoryFileAction).toHaveBeenCalledWith(WRITE);
  });

  it('settle returns the value for a synchronous throw', async () => {
    await expect(
      settle(
        () => {
          throw LOST;
        },
        { kind: 'unknown-result', correlationId: null },
      ),
    ).resolves.toEqual({ kind: 'unknown-result', correlationId: null });
  });
});
