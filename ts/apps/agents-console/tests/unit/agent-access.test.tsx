// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The access card of an external agent (SMA-1073) in the browser: the choice of a principal, the texts of
// each result, and the search for a person.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import type { ReactElement, ReactNode } from 'react';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ToastProvider } from '@paigasus/ui';
import type { AccessFailure, AccessOk, AccessResult, AccessRow, PeopleAnswer } from '../../app/(console)/orgs/[org]/agents/external/access/access-state';
import type { ServiceAccountChoices } from '../../app/(console)/orgs/[org]/agents/setup-state';
import { AgentAccess } from '../../app/_components/agent-access';
import { ACCESS_COPY, ACCESS_FORM_COPY, accessRefusalText, accessStaleText, REVOKE_WARNING } from '../../app/_components/agent-access-copy';
import { chosenPrincipal, NO_ACCESS_CHOICE } from '../../app/_components/agent-access-form';
import { personLabel } from '../../app/_components/person-picker';

const refresh = vi.hoisted(() => vi.fn());
vi.mock('next/navigation', () => ({ useRouter: () => ({ refresh, push: vi.fn() }), usePathname: () => '/agents' }));
vi.mock('@paigasus/app-shell', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@paigasus/app-shell')>()),
  SignInAgain: (): ReactNode => <a href="/sign-in">Sign in again</a>,
}));

const ann = { prn: 'prn:ann', name: 'Ann Lee', email: 'ann@example.test' };
const bot = { prn: 'prn:bot', name: 'build-bot' };
const row = (over: Partial<AccessRow> = {}): AccessRow => ({ principalPrn: ann.prn, name: ann.email, principal: 'person', atAgent: true, grantId: 'g1', atOrganization: false, ...over });
const VIEW: AccessOk = { kind: 'ok', rows: [], canGrant: true, canRevoke: true, readOnly: false, truncated: false, organizationKnown: true };

const grant = vi.fn<(input: unknown) => Promise<AccessResult>>();
const revoke = vi.fn<(input: unknown) => Promise<AccessResult>>();
const searchPeople = vi.fn<(input: unknown) => Promise<PeopleAnswer>>();
const listServiceAccounts = vi.fn<(orgId: string) => Promise<ServiceAccountChoices>>();

function ui(view: Partial<AccessOk>): ReactElement {
  return (
    <ToastProvider>
      <AgentAccess
        view={{ ...VIEW, ...view }}
        actions={{ grant, revoke, searchPeople, listServiceAccounts }}
        orgId="o"
        agentPrn="prn:agent"
        label="planner"
        enabled
        archived={false}
        membersHref="/iam/orgs/o/members"
        returnTo="/agents"
      />
    </ToastProvider>
  );
}
function mount(view: Partial<AccessOk> = {}): void {
  render(ui(view));
}

beforeAll(() => {
  // cmdk uses these two, and jsdom has neither.
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    },
  );
  Element.prototype.scrollIntoView = () => undefined;
});
beforeEach(() => {
  vi.clearAllMocks();
  grant.mockResolvedValue({ kind: 'done', effect: 'granted' });
  revoke.mockResolvedValue({ kind: 'done', effect: 'removed', atOrganization: false });
  searchPeople.mockResolvedValue({ kind: 'ok', people: [ann] });
  listServiceAccounts.mockResolvedValue({ kind: 'ok', accounts: [bot], truncated: false });
});
afterEach(cleanup);

const dialog = () => within(screen.getByRole('alertdialog'));
const alertText = (): string => dialog().getByRole('alert').textContent;
async function openGrant(): Promise<void> {
  fireEvent.click(screen.getByTestId('access-give'));
  await dialog().findByRole('radio', { name: ACCESS_FORM_COPY.listed });
}
const press = (name: string): void => {
  fireEvent.click(dialog().getByRole('button', { name }));
};
const radio = (name: string): void => {
  fireEvent.click(dialog().getByRole('radio', { name }));
};
const type = (text: string): void => {
  fireEvent.change(dialog().getByRole('combobox'), { target: { value: text } });
};

describe('the dialog that gives access', () => {
  it('makes no call without a principal, and says what is missing', async () => {
    mount();
    await openGrant();
    press('Give access');
    expect(alertText()).toBe(ACCESS_FORM_COPY.personMissing);
    radio(ACCESS_FORM_COPY.other);
    expect(alertText()).toBe('');
    press('Give access');
    expect(alertText()).toBe(ACCESS_FORM_COPY.otherMissing);
    expect(grant).not.toHaveBeenCalled();
  });

  it('gives access to a person of the search', async () => {
    mount();
    await openGrant();
    type('ann');
    fireEvent.click(await screen.findByRole('option', { name: 'Ann Lee <ann@example.test>' }));
    press('Give access');
    await waitFor(() => {
      expect(screen.queryByRole('alertdialog')).toBeNull();
    });
    expect(searchPeople).toHaveBeenCalledWith({ orgId: 'o', text: 'ann' });
    expect(grant.mock.calls).toEqual([[{ agentPrn: 'prn:agent', principalPrn: ann.prn }]]);
    expect(refresh).toHaveBeenCalledTimes(1);
  });

  it('drops the person when the text changes after the choice', async () => {
    mount();
    await openGrant();
    type('ann');
    fireEvent.click(await screen.findByRole('option', { name: /Ann Lee/ }));
    type('ann l');
    press('Give access');
    expect(alertText()).toBe(ACCESS_FORM_COPY.personMissing);
    expect(grant).not.toHaveBeenCalled();
  });

  it('gives access to a listed service account, and to one by its PRN', async () => {
    mount();
    await openGrant();
    radio(ACCESS_FORM_COPY.listed);
    press('Give access');
    await waitFor(() => {
      expect(grant).toHaveBeenLastCalledWith({ agentPrn: 'prn:agent', principalPrn: bot.prn });
      expect(screen.queryByRole('alertdialog')).toBeNull();
    });
    await openGrant();
    radio(ACCESS_FORM_COPY.other);
    expect(dialog().getByText(ACCESS_FORM_COPY.otherHint)).toBeTruthy();
    fireEvent.change(dialog().getByLabelText(ACCESS_FORM_COPY.otherField), { target: { value: ' prn:other ' } });
    press('Give access');
    await waitFor(() => {
      expect(grant).toHaveBeenLastCalledWith({ agentPrn: 'prn:agent', principalPrn: 'prn:other' });
      expect(refresh).toHaveBeenCalledTimes(2);
    });
  });

  it('keeps the dialog open for a refusal, and shows no success', async () => {
    grant.mockResolvedValue({ kind: 'failure', failure: 'grants-disabled', presentation: 'conflict', correlationId: 'corr-1' });
    mount();
    await openGrant();
    radio(ACCESS_FORM_COPY.listed);
    press('Give access');
    await waitFor(() => {
      expect(alertText()).toContain('authz.agent_grants_enabled');
    });
    expect(alertText()).toContain('corr-1');
    expect(screen.getByTestId('toast-region').textContent).toBe('');
    // The text is about the last choice, so it goes away with a new one.
    radio(ACCESS_FORM_COPY.person);
    expect(alertText()).toBe('');
    press('Cancel');
    expect(refresh).not.toHaveBeenCalled();
  });

  it('refreshes the page after a lost answer', async () => {
    grant.mockRejectedValue(new Error('network'));
    mount();
    await openGrant();
    radio(ACCESS_FORM_COPY.listed);
    press('Give access');
    await waitFor(() => {
      expect(alertText()).toContain('The change may be complete.');
    });
    press('Cancel');
    await waitFor(() => {
      expect(refresh).toHaveBeenCalledTimes(1);
    });
  });

  it.each<[ServiceAccountChoices, string]>([
    [{ kind: 'forbidden' }, ACCESS_FORM_COPY.accountsForbidden],
    [{ kind: 'unavailable' }, ACCESS_FORM_COPY.accountsUnavailable],
    [{ kind: 'ok', accounts: [], truncated: true }, ACCESS_FORM_COPY.accountsCut],
  ])('still takes a PRN when the list of service accounts is %j', async (choices, text) => {
    listServiceAccounts.mockResolvedValue(choices);
    mount();
    fireEvent.click(screen.getByTestId('access-give'));
    await dialog().findByText(text);
    expect(dialog().queryByRole('radio', { name: ACCESS_FORM_COPY.listed })).toBeNull();
    expect(dialog().getByRole('radio', { name: ACCESS_FORM_COPY.other })).toBeTruthy();
  });
});

describe('the search for a person', () => {
  it('drops the answer to an older text', async () => {
    const answers: ((answer: PeopleAnswer) => void)[] = [];
    searchPeople.mockImplementation(() => new Promise((resolve) => answers.push(resolve)));
    mount();
    await openGrant();
    type('ann');
    await waitFor(() => {
      expect(answers).toHaveLength(1);
    });
    type('bob');
    await waitFor(() => {
      expect(answers).toHaveLength(2);
    });
    await act(async () => {
      answers[1]?.({ kind: 'ok', people: [{ prn: 'prn:bob', name: 'Bob', email: 'bob@example.test' }] });
      answers[0]?.({ kind: 'ok', people: [ann] });
      await Promise.resolve();
    });
    expect(screen.getAllByRole('option').map((option) => option.textContent)).toEqual(['Bob <bob@example.test>']);
  });

  it('makes no call for one character', async () => {
    mount();
    await openGrant();
    type('a');
    await new Promise((resolve) => setTimeout(resolve, 300));
    expect(searchPeople).not.toHaveBeenCalled();
  });

  it.each<[string, () => Promise<PeopleAnswer>, string]>([
    ['a refusal', () => Promise.resolve({ kind: 'forbidden' }), ACCESS_FORM_COPY.searchForbidden],
    ['a failure', () => Promise.resolve({ kind: 'unavailable' }), ACCESS_FORM_COPY.searchFailed],
    ['a lost answer', () => Promise.reject(new Error('network')), ACCESS_FORM_COPY.searchFailed],
  ])('does not say "no person" after %s', async (_name, answer, text) => {
    searchPeople.mockImplementation(answer);
    mount();
    await openGrant();
    type('ann');
    expect((await dialog().findAllByText(text)).length).toBeGreaterThan(0);
    expect(screen.queryByText(ACCESS_FORM_COPY.searchEmpty)).toBeNull();
  });
});

describe('the dialog that removes access', () => {
  const open = (): void => {
    fireEvent.click(screen.getByTestId('access-remove'));
  };

  it('sends the ids of the row, and shows no message when the access ends', async () => {
    mount({ rows: [row()] });
    open();
    expect(dialog().queryByTestId('access-revoke-warning')).toBeNull();
    press('Remove access');
    await waitFor(() => {
      expect(screen.getByTestId('toast-region').textContent).toContain('at this agent is removed.');
    });
    expect(revoke.mock.calls).toEqual([[{ agentPrn: 'prn:agent', principalPrn: ann.prn, grantId: 'g1' }]]);
    expect(screen.getByTestId('access-message').textContent).toBe('');
  });

  it.each([
    [true, REVOKE_WARNING.has, 'can still call this agent'],
    [null, REVOKE_WARNING.unknown, 'could not check the role at the organization'],
  ])('warns before and after the removal when the role at the organization is %j', async (atOrganization, before, after) => {
    revoke.mockResolvedValue({ kind: 'done', effect: 'removed', atOrganization });
    mount({ rows: [row({ atOrganization })], organizationKnown: atOrganization !== null });
    open();
    expect(dialog().getByTestId('access-revoke-warning').textContent).toBe(before);
    press('Remove access');
    await waitFor(() => {
      expect(screen.getByTestId('access-message').textContent).toContain(after);
    });
  });

  it('removes the grant that the user saw when the dialog opened', async () => {
    const { rerender } = render(ui({ rows: [row()] }));
    open();
    // A refresh arrives while the dialog is open: another admin removed the grant and made a new one.
    rerender(ui({ rows: [row({ grantId: 'g2', name: 'new@example.test' })] }));
    expect(screen.getByRole('alertdialog').textContent).toContain(ann.email);
    press('Remove access');
    await waitFor(() => {
      expect(revoke.mock.calls).toEqual([[{ agentPrn: 'prn:agent', principalPrn: ann.prn, grantId: 'g1' }]]);
    });
  });

  it('has no button for a role at the organization', () => {
    mount({ rows: [row({ atAgent: false, grantId: null, atOrganization: true })] });
    expect(screen.queryByTestId('access-remove')).toBeNull();
    expect(screen.getByRole('link', { name: ACCESS_COPY.members }).getAttribute('href')).toBe('/iam/orgs/o/members');
  });
});

describe('a dialog whose button went away', () => {
  it.each(['access-give', 'access-remove'])('gives the focus to the heading of the card after Cancel: %s', async (button) => {
    const { rerender } = render(ui({ rows: [row()] }));
    fireEvent.click(screen.getByTestId(button));
    // A refresh arrives while the dialog is open, and the caller has lost the right.
    rerender(ui({ canGrant: false, canRevoke: false }));
    press('Cancel');
    await waitFor(() => {
      expect(document.activeElement).toBe(screen.getByRole('heading', { name: ACCESS_COPY.title }));
    });
  });
});

describe('the texts', () => {
  const failure = (name: AccessFailure['failure']): AccessFailure => ({ kind: 'failure', failure: name, presentation: 'generic', correlationId: null });

  it('say for each refusal before the write that nothing is changed, and never for a lost answer', () => {
    for (const name of ['grants-disabled', 'archived', 'forbidden', 'principal-not-found', 'not-checked', 'changed'] as const)
      expect(accessRefusalText(failure(name))).toMatch(/^Nothing is changed\. /);
    expect(accessRefusalText(failure('unknown'))).not.toContain('Nothing is changed');
    expect(accessRefusalText({ kind: 'done', effect: 'granted' })).toBeNull();
  });

  it('say that the page is old only for an archived agent and for a changed grant', () => {
    expect((['archived', 'changed'] as const).map((name) => accessStaleText(failure(name)) === null)).toEqual([false, false]);
    for (const other of [failure('unknown'), failure('forbidden'), { kind: 'relogin' }] as const) expect(accessStaleText(other)).toBeNull();
  });

  it('name a person with the text that IAM has, and with no bidi control', () => {
    expect(personLabel(ann)).toBe('Ann Lee <ann@example.test>');
    expect(personLabel({ ...ann, name: ' ' })).toBe('ann@example.test');
    expect(personLabel({ prn: 'prn:x', name: '', email: '' })).toBe('prn:x');
    expect(personLabel({ ...ann, name: 'Ann\u202E' })).toBe('Ann <ann@example.test>');
  });

  it('name no principal for an account that is not in the list', () => {
    expect(chosenPrincipal({ ...NO_ACCESS_CHOICE, kind: 'listed', listed: 'prn:gone' }, [bot])).toBeNull();
  });
});
