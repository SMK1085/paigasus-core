// SPDX-License-Identifier: Apache-2.0
//
// The first render of the replay progress (SMA-799 Task 11): the text while the poller runs, and the
// link to the approvals. The poller itself has its own test (progress-poller.test.ts). A DOM test of the
// effects is not possible here: this file uses no jsdom.
import { renderToStaticMarkup } from 'react-dom/server';
import { ZoneProvider } from '@paigasus/app-shell';
import { describe, expect, it, vi } from 'vitest';

vi.mock('next/link', () => ({ default: ({ href, children }: { href: string; children?: unknown }) => <a href={href}>{children as string}</a> }));

const { ReplayProgress } = await import('../../app/_components/replay-progress');

const html = (props: { owner: boolean; initialWaiting: boolean; approvalsHref?: string | null }): string =>
  renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      <ReplayProgress
        progressAction={vi.fn()}
        inboxPrn="prn:pgs:agents::o:inbox/i"
        eventId="e"
        approvalsHref="/agents/orgs/o/inboxes/i?tab=approvals"
        reloadHref="/agents/orgs/o/inboxes/i"
        moveHref="/agents/orgs/o/inboxes/i/events/e"
        openEvent
        returnTo="/agents/x"
        {...props}
      />
    </ZoneProvider>,
  );

describe('ReplayProgress, first render', () => {
  it('shows the full pending text while the poller runs', () => {
    expect(html({ owner: true, initialWaiting: false })).toContain('The event is pending. The page updates until the run ends.');
  });

  it('can take the focus: it has tabindex -1, and no live region of its own', () => {
    const out = html({ owner: true, initialWaiting: false });
    expect(out).toContain('tabindex="-1"');
    expect(out).not.toContain('role="status"');
  });

  it('shows the link to the approvals to an owner when the thread waits', () => {
    const out = html({ owner: true, initialWaiting: true });
    expect(out).toContain('The event waits for an approval in its thread.');
    expect(out).toContain('href="/agents/orgs/o/inboxes/i?tab=approvals"');
  });

  it('shows no link to an owner who cannot approve: the page passes no link', () => {
    const out = html({ owner: true, initialWaiting: true, approvalsHref: null });
    expect(out).toContain('The event waits for an approval in its thread.');
    expect(out).not.toContain('tab=approvals');
    expect(out).not.toContain('data-testid="replay-approvals-link"');
  });

  it('shows no link to an administrator', () => {
    const out = html({ owner: false, initialWaiting: true });
    expect(out).toContain('The event waits for an approval in its thread.');
    expect(out).not.toContain('tab=approvals');
  });
});

describe('the replay copy', () => {
  it('makes no claim that no tool ran, also for a screened event', async () => {
    const { REPLAY_COPY } = await import('../../app/_components/replay-copy');
    expect(REPLAY_COPY.confirmScreened).toBe('The screen checks the event again. A tool call that already ran can run again.');
    expect(JSON.stringify(REPLAY_COPY)).not.toMatch(/No tool ran/);
  });
});

describe('openEventText', () => {
  it('names the link for a list page, and leaves the text alone otherwise', async () => {
    const { openEventText, REPLAY_COPY } = await import('../../app/_components/replay-copy');
    expect(openEventText(REPLAY_COPY.notDead, true)).toBe('The event is not dead any more. Open the event to see its state.');
    expect(openEventText(REPLAY_COPY.failure['unknown-result'], true)).toContain('Open the event to see its state.');
    expect(openEventText(REPLAY_COPY.progress.limit, true)).not.toContain('Reload');
    expect(openEventText(REPLAY_COPY.progress.failure, true)).not.toContain('Reload');
    expect(openEventText(REPLAY_COPY.notDead, false)).toBe(REPLAY_COPY.notDead);
  });
});
