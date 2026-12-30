// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// Each dialog of this console that runs an action shows a refusal in the commit that ends the pending state
// (SMA-1114). The check reads the dialog at the FIRST moment that the refusal shows: at that moment the
// button that goes back must be enabled, so the dialog takes Escape.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { ToastProvider } from '@paigasus/ui';
import { BindInbox } from '../../app/_components/bind-inbox';
import { ExternalAgentActions } from '../../app/_components/external-agent-actions';
import { MemoryPanel } from '../../app/_components/memory-panel';
import { TimerPanel } from '../../app/_components/timer-panel';
import type { TimerView } from '../../lib/operator-view';
import { readAtFirstAlert } from '../support/first-show';

vi.mock('next/navigation', () => ({ useRouter: () => ({ refresh: vi.fn() }), usePathname: () => '/agents' }));
vi.mock('next/link', () => ({ default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a> }));

afterEach(() => {
  cleanup();
});

const zoned = (node: ReactNode) => (
  <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
    <ToastProvider>{node}</ToastProvider>
  </ZoneProvider>
);

const FAILURE = { kind: 'failure' as const, failure: 'unknown' as const, presentation: 'degraded' as const, correlationId: 'corr-dialog' };

/** An action that gives a refusal, and one that the browser gets no answer from. */
type Fails = <T>(answer: T) => () => Promise<T>;

const REFUSED: readonly (readonly [string, Fails])[] = [
  ['a refusal', (answer) => () => Promise.resolve(answer)],
  ['a rejected action', () => () => Promise.reject(new Error('network'))],
];

/** Presses `confirm` in the open dialog and checks the button `back` at the first moment of the refusal. */
async function checkRefusal(confirm: string, back: string): Promise<void> {
  const atFirstShow = readAtFirstAlert((dialog) => within(dialog).getByRole<HTMLButtonElement>('button', { name: back }).disabled);
  fireEvent.click(within(screen.getByRole(back === 'Back' ? 'dialog' : 'alertdialog')).getByRole('button', { name: confirm }));
  await waitFor(() => {
    expect(atFirstShow()).toBeDefined();
  });
  expect(atFirstShow()).toBe(false);
}

const TIMER: TimerView = { timerId: 'timer-1', kind: 'alarm', status: 'active', scheduledAt: null, nextFireAt: null, lastFiredAt: null, backOff: false } as unknown as TimerView;

describe.each(REFUSED)('a dialog after %s', (_label, fails) => {
  it('of a change of an external agent is enabled when the refusal shows', async () => {
    render(
      zoned(
        <ExternalAgentActions
          setEnabledAction={fails(FAILURE)}
          archiveAction={fails(FAILURE)}
          agentPrn="prn:pgs:agents::o:agent/a"
          label="triage"
          version="1"
          enabled
          archived={false}
          returnTo="/agents/orgs/o"
        />,
      ),
    );
    fireEvent.click(screen.getByTestId('external-agent-disable'));
    await checkRefusal('Disable', 'Cancel');
  });

  it('of "Bind inbox" is enabled when the refusal shows', async () => {
    render(
      zoned(
        <BindInbox
          action={fails(FAILURE)}
          listAction={() => Promise.resolve({ kind: 'ok', accounts: [], truncated: false })}
          orgId="o"
          orgHref="/agents/orgs/o"
          agentPrn="prn:pgs:agents::o:agent/a"
          agentName="Triage"
          callerName="Ada"
          returnTo="/agents/orgs/o"
        />,
      ),
    );
    await act(async () => {
      fireEvent.click(screen.getByTestId('bind-inbox'));
      await Promise.resolve();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Continue' }));
    await checkRefusal('Bind inbox', 'Back');
  });

  it('of "Cancel" for a timer is enabled when the refusal shows', async () => {
    const actions = { list: vi.fn(), change: fails({ kind: 'forbidden' as const }) };
    render(
      zoned(
        <TimerPanel
          actions={actions}
          inboxPrn="prn:pgs:agents::o:inbox/i"
          filter="live"
          pageToken=""
          path="/agents/orgs/o/inboxes/i"
          keep={{}}
          nextPageToken=""
          initial={{ timers: [TIMER], access: { label: 'Owner', privateState: 'visible', owner: true } }}
          archived={false}
          returnTo="/agents/orgs/o/inboxes/i"
          firstPage="/agents/orgs/o/inboxes/i"
        />,
      ),
    );
    fireEvent.click(screen.getByTestId('timer-cancel'));
    await checkRefusal('Cancel the timer', 'Keep the timer');
  });

  it('of "Delete" for a memory file is enabled when the refusal shows', async () => {
    const file = { path: '/notes/a.md', content: 'text', version: 'v1', runActive: false, maxFileBytes: 65_536 };
    const list = () => Promise.resolve({ kind: 'ok' as const, list: { files: [], canEdit: true, runActive: false, maxFileBytes: 65_536 } });
    const actions = { list, put: vi.fn(), get: () => Promise.resolve({ kind: 'ok' as const, file }), delete: fails({ kind: 'forbidden' as const }) };
    render(
      zoned(
        <MemoryPanel
          actions={actions}
          inboxPrn="prn:pgs:agents::o:inbox/i"
          initial={{ files: [{ path: file.path, sizeBytes: 4 }], canEdit: true, runActive: false, maxFileBytes: 65_536 }}
          error={null}
          archived={false}
          returnTo="/agents/orgs/o/inboxes/i"
        />,
      ),
    );
    await act(async () => {
      fireEvent.click(screen.getByTestId('memory-open'));
      await Promise.resolve();
    });
    fireEvent.click(screen.getByTestId('memory-delete'));
    await checkRefusal('Delete the file', 'Cancel');
  });
});
