// SPDX-License-Identifier: Apache-2.0
//
// The model of the replay dialogs (SMA-799 Task 11): what the form of each stage sends, and who sees the
// second dialog. The flag `confirmEndApproval` is a literal of the form of the stage. It is no state that
// a dismissed dialog can leave behind.
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { ReplayFields, ReplayForm, replayStage } from '../../app/_components/replay-model';

const html = (stage: 'first' | 'second'): string => renderToStaticMarkup(<ReplayFields stage={stage} inboxPrn="prn:pgs:agents::o:inbox/i" eventId="e" />);

describe('ReplayFields', () => {
  it('sends the flag false in the first stage', () => {
    expect(html('first')).toContain('name="confirmEndApproval" value="false"');
    expect(html('first')).not.toContain('value="true"');
  });

  it('sends the flag true only in the second stage', () => {
    expect(html('second')).toContain('name="confirmEndApproval" value="true"');
    expect(html('second')).not.toContain('value="false"');
  });

  it('carries the inbox PRN and the event id as hidden fields', () => {
    expect(html('first')).toContain('name="inboxPrn"');
    expect(html('first')).toContain('name="eventId"');
  });
});

describe('replayStage', () => {
  const confirm = { kind: 'confirm-end-approval' } as const;

  it('opens the second dialog for an owner', () => {
    expect(replayStage(confirm, { owner: true, dismissed: false })).toBe('second');
  });

  it('never opens the second dialog for an administrator: the refusal shows instead', () => {
    expect(replayStage(confirm, { owner: false, dismissed: false })).toBe('refused');
  });

  it('closes the second dialog when the user closed it', () => {
    expect(replayStage(confirm, { owner: true, dismissed: true })).toBe('closed');
  });

  it('shows the refusal for a failure ends-approval, also for an owner', () => {
    expect(replayStage({ kind: 'failure', failure: 'ends-approval', correlationId: null }, { owner: true, dismissed: false })).toBe('refused');
  });

  it('shows no second dialog for any other state', () => {
    for (const state of [null, { kind: 'replayed', waitingOnApproval: false }, { kind: 'not-dead' }] as const) {
      expect(replayStage(state, { owner: true, dismissed: false })).toBe('closed');
    }
  });
});

describe('ReplayForm', () => {
  const form = (pending: boolean, slow = false): string =>
    renderToStaticMarkup(
      <ReplayForm
        slow={slow}
        slowNotice={<a href="/x">Open the event</a>}
        stage="second"
        inboxPrn="prn:pgs:agents::o:inbox/i"
        eventId="e"
        pending={pending}
        submitLabel="Go"
        submitTestId="go"
        cancelLabel="Cancel"
        onCancel={() => undefined}
        action={() => undefined}
      />,
    );
  const buttons = (html: string): string[] => html.match(/<button[^>]*>/g) ?? [];

  it('disables Cancel and the submit button while a submit runs', () => {
    const [cancel, submit] = buttons(form(true));
    expect(cancel).toContain('disabled=""');
    expect(submit).toContain('disabled=""');
  });

  it('enables both when no submit runs', () => {
    for (const button of buttons(form(false))) expect(button).not.toContain('disabled=""');
  });

  it('has the live region always mounted, and shows the late-answer notice only while pending and slow', () => {
    expect(form(false)).toContain('aria-live="polite"');
    expect(form(true)).not.toContain('replay-slow"');
    expect(form(false, true)).not.toContain('replay-slow"');
    const html = form(true, true);
    expect(html).toContain('data-testid="replay-slow"');
    expect(html).toContain('<a href="/x">Open the event</a>');
  });

  it('keeps the notice link enabled while Cancel and submit are disabled', () => {
    const html = form(true, true);
    expect(buttons(html).every((button) => button.includes('disabled=""'))).toBe(true);
    expect(html).not.toMatch(/<a [^>]*disabled/);
  });
});
