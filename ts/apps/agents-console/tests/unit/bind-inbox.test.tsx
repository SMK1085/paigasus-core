// SPDX-License-Identifier: Apache-2.0
//
// The Bind inbox dialog (SMA-1001). This app has no jsdom, so the steps render as static markup, and
// the rules of the clicks run with plain stubs (bind-inbox-submit.ts). The real clicks and the focus
// have browser tests.
import type { ReactElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { Dialog } from '@paigasus/ui';
import { inboxPath } from '../../lib/nav';
import type { BindInboxResult, ServiceAccountChoices } from '../../app/(console)/orgs/[org]/agents/setup-state';
import { BindChooseStep, BindConfirmStep, BoundMessage, type BindChooseStepProps, type BindConfirmStepProps } from '../../app/_components/bind-inbox-view';
import { closeFocus, continueBind, loadChoices, principalLabel, submitBind, targetOf, type BindChoice, type BindDeps } from '../../app/_components/bind-inbox-submit';

const ORG = '0190a100-0000-7000-8000-000000000001';
const INBOX = '0190a1e0-0000-7000-8000-000000000001';
const ACCOUNT_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000c1';
const OK: ServiceAccountChoices = { kind: 'ok', accounts: [{ prn: ACCOUNT_PRN, name: 'build-bot' }], truncated: false };
const CHOICE: BindChoice = { kind: 'me', listed: '', other: '' };
const INPUT = { agentPrn: `prn:pgs:agents::${ORG}:agent/0190a100-0000-7000-8000-0000000000a1`, target: { kind: 'me' } } as const;

const inDialog = (element: ReactElement): string =>
  renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      <Dialog open>{element}</Dialog>
    </ZoneProvider>,
  );

const choose = (over: Partial<BindChooseStepProps> = {}): string =>
  inDialog(
    <BindChooseStep
      agentName="Triage agent"
      callerName="Ada Example"
      choices={OK}
      choice={CHOICE}
      missing={false}
      invalid={false}
      checking={false}
      returnTo="/agents/orgs/x"
      onChange={() => undefined}
      onContinue={() => undefined}
      onCancel={() => undefined}
      {...over}
    />,
  );

const confirm = (over: Partial<BindConfirmStepProps> = {}): string =>
  inDialog(<BindConfirmStep name="build-bot" target="service-account" outcome={null} busy={false} returnTo="/agents/orgs/x" onBack={() => undefined} onConfirm={() => undefined} {...over} />);

describe('BindChooseStep', () => {
  it('offers the three choices', () => {
    const html = choose();
    expect(html).toContain('Bind an inbox to Triage agent');
    expect(html).toContain('Me (Ada Example)');
    expect(html).toContain('A service account of this organization');
    expect(html).toContain('>build-bot</option>');
    expect(html).toContain('Another service account (PRN)');
    expect(html).toContain('Continue');
    expect(html).not.toContain('Bind inbox');
  });

  it('says "Me" for a caller with no name', () => {
    expect(choose({ callerName: null })).not.toContain('Me (');
  });

  it('shows only "Me" and the reason for a forbidden list', () => {
    const html = choose({ choices: { kind: 'forbidden' } });
    expect(html).toContain('Me (Ada Example)');
    expect(html).toContain('To bind a service account, you also need the role Org admin.');
    expect(html).not.toContain('service account of this organization');
    expect(html).not.toContain('Another service account');
  });

  it('keeps "Me" and the PRN field for an unavailable list', () => {
    const html = choose({ choices: { kind: 'unavailable' } });
    expect(html).toContain('Me (Ada Example)');
    expect(html).toContain('Another service account (PRN)');
    expect(html).not.toContain('<select');
  });

  it('shows only "Me" while the list loads', () => {
    const html = choose({ choices: null });
    expect(html).not.toContain('Another service account');
  });

  it('gives a sign-in link for an ended session', () => {
    expect(choose({ choices: { kind: 'relogin' } })).toContain('Sign in again');
  });

  it('says when the list is cut', () => {
    expect(choose({ choices: { ...OK, truncated: true } })).toContain('The list does not show all service accounts.');
    expect(choose()).not.toContain('does not show all');
  });

  it('says that it found no account, and shows no list, for a cut list with no active account', () => {
    const html = choose({ choices: { kind: 'ok', accounts: [], truncated: true } });
    expect(html).toContain('The console did not read all service accounts, and it found no active one. Enter the PRN of the account.');
    expect(html).not.toContain('The list does not show all');
    expect(html).not.toContain('<select');
    expect(html).toContain('Another service account (PRN)');
  });

  it('keeps the choice and the typed PRN', () => {
    const html = choose({ choice: { kind: 'other', listed: '', other: 'typed-prn' } });
    expect(html).toContain('value="typed-prn"');
    expect(html.match(/checked=""/g)).toHaveLength(1);
  });
});

describe('the second step', () => {
  it('names the principal and gives the warning', () => {
    const html = confirm();
    expect(html).toContain('Bind an inbox for build-bot?');
    expect(html).toContain('You cannot remove or move this inbox later. Only archiving the agent stops it.');
    expect(html).toContain('Back');
    expect(html).toContain('Bind inbox');
  });

  it.each([
    ['inbox-exists', 'me', 'This principal already has an inbox at this agent.'],
    ['agent-archived', 'me', 'This agent is archived.'],
    ['forbidden', 'me', 'You must be an active member of this organization and hold the role Agent admin.'],
    ['forbidden', 'service-account', 'The account is not in this organization, or you do not have enough rights to use it.'],
    ['unknown', 'me', 'The inbox may exist. You can try again. The host makes no second inbox.'],
  ] as const)('shows the text of %s for %s, and keeps the principal', (failure, target, text) => {
    const html = confirm({ target, outcome: { kind: 'failure', failure, presentation: 'generic', correlationId: null } });
    expect(html).toContain(text);
    expect(html).toContain('build-bot');
  });

  it('shows the text for an invalid PRN and for another failure', () => {
    expect(confirm({ outcome: { kind: 'invalid' } })).toContain('This is not the PRN of a service account.');
    expect(confirm({ outcome: { kind: 'failure', failure: 'other', presentation: 'degraded', correlationId: 'ref-1' } })).toContain('The service is not available');
    expect(confirm({ outcome: { kind: 'relogin' } })).toContain('Sign in again');
  });

  it('disables the buttons while the bind runs', () => {
    expect(confirm({ busy: true }).match(/disabled=""/g)).toHaveLength(2);
  });
});

describe('BoundMessage', () => {
  it('links to the new inbox', () => {
    const html = inDialog(<BoundMessage orgHref={`/agents/orgs/${ORG}`} inboxId={INBOX} />);
    expect(html).toContain('The inbox is bound.');
    expect(html).toContain(`href="${inboxPath(ORG, INBOX)}"`);
  });

  it('is empty before a bind', () => {
    expect(inDialog(<BoundMessage orgHref={`/agents/orgs/${ORG}`} inboxId={null} />)).not.toContain('The inbox is bound.');
  });
});

describe('targetOf and principalLabel', () => {
  it('sends no PRN for `me`', () => {
    expect(targetOf({ kind: 'me', listed: ACCOUNT_PRN, other: 'x' })).toEqual({ kind: 'me' });
  });

  it('sends the selected or the typed PRN, and nothing for an empty one', () => {
    expect(targetOf({ kind: 'listed', listed: ACCOUNT_PRN, other: '' })).toEqual({ kind: 'service-account', prn: ACCOUNT_PRN });
    expect(targetOf({ kind: 'other', listed: ACCOUNT_PRN, other: ' p ' })).toEqual({ kind: 'service-account', prn: 'p' });
    expect(targetOf({ kind: 'other', listed: '', other: '  ' })).toBeNull();
  });

  it('names the principal', () => {
    expect(principalLabel({ kind: 'me', listed: '', other: '' }, 'Ada', OK)).toBe('Ada');
    expect(principalLabel({ kind: 'me', listed: '', other: '' }, null, OK)).toBe('yourself');
    expect(principalLabel({ kind: 'listed', listed: ACCOUNT_PRN, other: '' }, 'Ada', OK)).toBe('build-bot');
    expect(principalLabel({ kind: 'other', listed: '', other: ' p ' }, 'Ada', OK)).toBe('p');
  });
});

describe('the typed PRN on step 1', () => {
  it('shows the error at the PRN field', () => {
    const html = choose({ choice: { kind: 'other', listed: '', other: 'build-bot' }, invalid: true });
    expect(html).toContain('This is not the PRN of a service account.');
    expect(html).toMatch(/<input[^>]*aria-label="PRN of the service account"[^>]*aria-invalid="true"/);
  });

  it('disables Continue while the check runs', () => {
    const button = /<button[^>]*type="submit"[^>]*>/;
    expect(choose({ checking: true }).match(button)?.[0]).toContain('disabled=""');
    expect(choose().match(button)?.[0]).not.toContain('disabled=""');
  });
});

describe('continueBind', () => {
  const typed: BindChoice = { kind: 'other', listed: '', other: ' p ' };

  function run(choice: BindChoice, check: (prn: string) => Promise<boolean>, current = true) {
    const events: string[] = [];
    const work: Promise<void>[] = [];
    const spy = vi.fn(check);
    continueBind(choice, {
      check: spy,
      run: (task) => void work.push(task()),
      current: () => current,
      missing: () => events.push('missing'),
      invalid: () => events.push('invalid'),
      proceed: () => events.push('proceed'),
    });
    return { events, spy, done: () => Promise.all(work) };
  }

  it('checks only a typed PRN', () => {
    for (const choice of [CHOICE, { kind: 'listed', listed: ACCOUNT_PRN, other: '' } as const]) {
      const h = run(choice, () => Promise.resolve(false));
      expect(h.events).toEqual(['proceed']);
      expect(h.spy).not.toHaveBeenCalled();
    }
    expect(run({ kind: 'other', listed: '', other: ' ' }, () => Promise.resolve(true)).events).toEqual(['missing']);
  });

  it.each([
    [true, 'proceed'],
    [false, 'invalid'],
  ])('goes on by the answer %s', async (answer, event) => {
    const h = run(typed, () => Promise.resolve(answer));
    await h.done();
    expect(h.spy).toHaveBeenCalledWith('p');
    expect(h.events).toEqual([event]);
  });

  it('goes on when the answer is lost, because the bind checks again', async () => {
    const h = run(typed, () => Promise.reject(new Error('network')));
    await h.done();
    expect(h.events).toEqual(['proceed']);
  });

  it('drops a late answer for an old text', async () => {
    const h = run(typed, () => Promise.resolve(true), false);
    await h.done();
    expect(h.events).toEqual([]);
  });
});

function deps(action: BindDeps['action']): { deps: BindDeps; events: string[]; work: Promise<void>[] } {
  const events: string[] = [];
  const work: Promise<void>[] = [];
  return {
    events,
    work,
    deps: {
      action,
      run: (task) => {
        work.push(task());
      },
      show: (result) => {
        events.push(`show:${result === null ? 'none' : result.kind}`);
      },
      succeed: (inboxId) => {
        events.push(`succeed:${inboxId}`);
      },
    },
  };
}

describe('submitBind', () => {
  it('calls the action one time for two fast clicks', async () => {
    const action = vi.fn((): Promise<BindInboxResult> => Promise.resolve({ kind: 'bound', inboxId: INBOX }));
    const d = deps(action);
    const lock = { current: false };
    submitBind(lock, INPUT, d.deps);
    submitBind(lock, INPUT, d.deps);
    await Promise.all(d.work);
    expect(action).toHaveBeenCalledTimes(1);
    expect(action).toHaveBeenCalledWith(INPUT);
    expect(d.events).toEqual(['show:none', `succeed:${INBOX}`]);
    // The dialog closes after a success, so the lock stays until it opens again.
    expect(lock.current).toBe(true);
  });

  it('shows an error, and permits a second try', async () => {
    const d = deps(() => Promise.resolve({ kind: 'invalid' }));
    const lock = { current: false };
    submitBind(lock, INPUT, d.deps);
    await Promise.all(d.work);
    expect(d.events).toEqual(['show:none', 'show:invalid']);
    expect(lock.current).toBe(false);
  });

  it('gives `unknown` when the call throws', async () => {
    const shown: (BindInboxResult | null)[] = [];
    const d = deps(() => Promise.reject(new Error('lost')));
    submitBind({ current: false }, INPUT, { ...d.deps, show: (r) => shown.push(r) });
    await Promise.all(d.work);
    expect(shown.at(-1)).toMatchObject({ kind: 'failure', failure: 'unknown' });
  });
});

describe('closeFocus', () => {
  const run = (bound: boolean): { events: string[]; ref: { current: boolean }; close: () => void } => {
    const events: string[] = [];
    const ref = { current: bound };
    const close = (): void => {
      closeFocus(ref, {
        focusMessage: () => events.push('message'),
        focusTrigger: () => events.push('trigger'),
        refresh: () => events.push('refresh'),
      });
    };
    return { events, ref, close };
  };

  it('focuses the message, then refreshes one time, after a success', () => {
    const { events, close } = run(true);
    close();
    expect(events).toEqual(['message', 'refresh']);
    close();
    expect(events).toEqual(['message', 'refresh', 'trigger']);
  });

  it('gives the focus back to the button otherwise, with no refresh', () => {
    const { events, close } = run(false);
    close();
    expect(events).toEqual(['trigger']);
  });
});

describe('loadChoices', () => {
  it('shows the answer of the action', async () => {
    const show = vi.fn();
    await loadChoices(() => Promise.resolve(OK), ORG, show);
    expect(show.mock.calls).toEqual([[OK]]);
  });

  it('gives `unavailable` when the call throws', async () => {
    const show = vi.fn();
    await loadChoices(() => Promise.reject(new Error('lost')), ORG, show);
    expect(show.mock.calls).toEqual([[{ kind: 'unavailable' }]]);
  });
});
