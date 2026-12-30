// SPDX-License-Identifier: Apache-2.0
//
// The timer panel and the cancel dialog, as static markup. This file uses no jsdom, so a click, a focus
// and a timer have browser tests. Here: what each state renders.
import { renderToStaticMarkup } from 'react-dom/server';
import type { ReactNode } from 'react';
import { InboxAccess } from '@paigasus/sdk/agents';
import { describe, expect, it, vi } from 'vitest';
import { accessOf, type TimerListView, type TimerView } from '../../lib/operator-view';

const ACTIONS = { list: vi.fn(), change: vi.fn() };
vi.mock('next/link', () => ({
  default: ({ href, children, ...rest }: { href: string; children?: ReactNode }) => (
    <a href={href} {...rest}>
      {children}
    </a>
  ),
}));

const { ToastProvider } = await import('@paigasus/ui');
const { TimerPanel, NoticeBody } = await import('../../app/_components/timer-panel');
const { TimerCancelDialogText } = await import('../../app/_components/timer-cancel');
const { TIMER_COPY } = await import('../../app/_components/timer-copy');

const at = (text: string): TimerView['nextFireAt'] => ({ iso: '2026-12-22T08:00:00Z', text, zone: 'own' });
function view(over: Partial<TimerView> = {}): TimerView {
  return {
    timerId: 't1',
    kind: 'follow-up',
    status: 'active',
    cron: null,
    tz: null,
    createdAt: at('1 Dec 2026, 08:00 UTC'),
    scheduledAt: at('22 Dec 2026, 08:00 UTC'),
    nextFireAt: at('22 Dec 2026, 08:00 UTC'),
    lastFiredAt: null,
    fireCount: 0,
    fireAttempts: 0,
    zoneFallback: false,
    backOff: false,
    duePast: false,
    privateState: 'visible',
    note: 'a note',
    failure: null,
    ...over,
  };
}
const list = (timers: TimerView[], access: InboxAccess = InboxAccess.OWNER): TimerListView => ({ timers, access: accessOf(access) });

const panel = (initial: TimerListView, archived = false, nextPageToken = ''): string =>
  renderToStaticMarkup(
    <ToastProvider>
      <TimerPanel
        actions={ACTIONS}
        inboxPrn="prn:pgs:agents::o:inbox/i"
        filter="live"
        pageToken=""
        path="/agents/orgs/o/inboxes/i"
        keep={{ tab: 'timers', timers: 'live' }}
        nextPageToken={nextPageToken}
        initial={initial}
        archived={archived}
        returnTo="/agents/orgs/o/inboxes/i?tab=timers"
        firstPage="/agents/orgs/o/inboxes/i?tab=timers"
      />
    </ToastProvider>,
  );

/** The opening tag of the button with a test id. The order of its attributes does not matter. */
const buttonTag = (html: string, testId: string): string => new RegExp(`<button[^>]*data-testid="${testId}"[^>]*>`).exec(html)?.[0] ?? '';

describe('the timer panel', () => {
  it('gives an active row Pause and Cancel, a paused row Resume and Cancel, a failed row none', () => {
    const html = panel(list([view({ timerId: 'a' }), view({ timerId: 'p', status: 'paused' }), view({ timerId: 'f', status: 'failed', failure: 'x' })]));
    const rows = html.split('data-testid="timer-row"').slice(1);
    expect(rows).toHaveLength(3);
    expect(rows[0]).toContain('data-testid="timer-pause"');
    expect(rows[0]).toContain('data-testid="timer-cancel"');
    expect(rows[0]).not.toContain('data-testid="timer-resume"');
    expect(rows[1]).toContain('data-testid="timer-resume"');
    expect(rows[1]).toContain('data-testid="timer-cancel"');
    expect(rows[1]).not.toContain('data-testid="timer-pause"');
    expect(rows[2]).not.toContain('<button');
  });

  it('disables each button before hydration', () => {
    const html = panel(list([view()]));
    expect(buttonTag(html, 'timer-pause')).toContain('disabled=""');
    expect(buttonTag(html, 'timer-cancel')).toContain('disabled=""');
  });

  it('gives an archived agent no button', () => {
    expect(panel(list([view()]), true)).not.toContain('<button');
  });

  it('gives an admin buttons and no note', () => {
    const html = panel(list([view({ privateState: 'owner-only', note: null })], InboxAccess.ADMIN));
    expect(html).toContain('data-testid="timer-pause"');
    expect(html).toContain('Only the owner can see this');
  });

  it('renders a note with a script tag as text', () => {
    const html = panel(list([view({ note: '<script>alert(1)</script>' })]));
    expect(html).not.toContain('<script>');
    expect(html).toContain('&lt;script&gt;');
  });

  it('renders the Next link inside the panel from the page token, with the kept query', () => {
    const html = panel(list([view()]), false, 'tok-2');
    expect(html).toContain('href="/agents/orgs/o/inboxes/i?tab=timers&amp;timers=live&amp;pageToken=tok-2"');
    expect(html).toContain('Timers pages');
    expect(panel(list([view()]))).not.toContain('pageToken=');
  });

  it('mounts the notice region with no text', () => {
    expect(panel(list([view()]))).toMatch(/aria-live="polite"[^>]*data-testid="timer-notice"[^>]*><\/div>/);
  });
});

describe('the timer notices with a correlation id', () => {
  const notice = (kind: 'unavailable' | 'unknown-result'): string =>
    renderToStaticMarkup(<NoticeBody notice={{ kind, correlationId: 'corr-123' }} returnTo="/r" firstPage="/f" canLoad onLoad={() => undefined} />);

  it('shows the reference for unavailable and unknown-result', () => {
    expect(notice('unavailable')).toContain('<code data-testid="correlation-id">corr-123</code>');
    expect(notice('unknown-result')).toContain('<code data-testid="correlation-id">corr-123</code>');
  });

  it('shows the reference for a failed reload', () => {
    const html = renderToStaticMarkup(<NoticeBody notice={{ kind: 'reload-failed', correlationId: 'corr-123' }} returnTo="/r" firstPage="/f" canLoad onLoad={() => undefined} />);
    expect(html).toContain('<code data-testid="correlation-id">corr-123</code>');
  });

  it('gives a failed reload the Load the list button, and disables it when it cannot load', () => {
    const html = (canLoad: boolean): string =>
      renderToStaticMarkup(<NoticeBody notice={{ kind: 'reload-failed', correlationId: null }} returnTo="/r" firstPage="/f" canLoad={canLoad} onLoad={() => undefined} />);
    expect(html(true)).toMatch(/<button[^>]*data-testid="timer-reload"[^>]*>Load the list<\/button>/);
    expect(html(true)).not.toMatch(/<button[^>]*disabled=""/);
    expect(buttonTag(html(false), 'timer-reload')).toContain('disabled=""');
  });
});

describe('the cancel dialog text', () => {
  it('says that a cancel is final', () => {
    const html = renderToStaticMarkup(<TimerCancelDialogText />);
    expect(html).toContain('A cancel is final. The timer does not fire again. You cannot undo it.');
    expect(TIMER_COPY.cancelTitle).toBe('Cancel this timer?');
  });
});
