// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The service-accounts section (SMA-636 spec § 4.6, § 5.4, § 7.1). Each case renders the real
// frame and section with real transitions and real form submissions, then renders it AGAIN with the props
// that the revalidated page sends — the technique of iam-console's manage-controls.test.tsx.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { startTransition, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { ToastProvider } from '@paigasus/ui';
import type { FormAction } from '@paigasus/console-core';
import { ErrorReason, type PaigasusError, type Presentation } from '@paigasus/sdk/errors/types';
import { FORM_REASON_COPY } from '../../app/_components/error-copy';
import { ServiceAccountFrame, type SectionRunner } from '../../app/_components/service-account-frame';
import { ServiceAccountSection } from '../../app/_components/service-account-section';
import type { ApiKeyRowView, IssueKeyState, SectionOk, SelectedView, ServiceAccountActions, ServiceAccountRowView } from '../../app/(console)/service-accounts/view';

vi.mock('next/link', () => ({
  default: ({ href, children, 'aria-label': label }: { href: string; children?: ReactNode; 'aria-label'?: string }) => (
    <a href={href} aria-label={label}>
      {children}
    </a>
  ),
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs/0190a100-0000-7000-8000-00000000000a' }));

// Null keeps the real runner of the frame. One case sets a double, to hold the callback of a create.
const runnerDouble = vi.hoisted((): { current: unknown } => ({ current: null }));
vi.mock('../../app/_components/service-account-frame', async (importOriginal) => {
  const real = await importOriginal<typeof import('../../app/_components/service-account-frame')>();
  return { ...real, useSectionRunner: () => (runnerDouble.current as SectionRunner | null) ?? real.useSectionRunner() };
});

afterEach(() => {
  cleanup();
  runnerDouble.current = null;
});

const ORG_ID = '0190a100-0000-7000-8000-00000000000a';
const OWNER = `prn:pgs:iam:::organization/${ORG_ID}`;
const PATH = `/gateway/orgs/${ORG_ID}`;
const SA_ID = '0190a1e5-0000-7000-8000-0000000000a1';
const SA_PRN = `prn:pgs:iam:::principal/${SA_ID}`;
const TOKEN = 'pgs_unit_0123456789abcdef0123456789abcdef';

const ACCOUNT: ServiceAccountRowView = { prn: SA_PRN, id: SA_ID, name: 'ci-bot', created: Date.parse('2026-09-18T10:00:00Z'), active: true };
const ARCHIVED_ACCOUNT: ServiceAccountRowView = { ...ACCOUNT, active: false };
const KEY: ApiKeyRowView = {
  id: 'key-1',
  prefix: 'pgs_unit_old',
  status: 'active',
  created: Date.parse('2026-09-18T10:00:00Z'),
  expires: null,
  lastUsed: null,
  otherScope: null,
  scopePrn: OWNER,
  tools: false,
};
const ALL_CONTROLS = { allow: true, issue: true, revoke: true, archive: true };
const NO_CONTROLS = { allow: false, issue: false, revoke: false, archive: false };

function errorWith(presentation: Presentation, reason: ErrorReason | null = null): PaigasusError {
  return {
    presentation,
    domain: null,
    reason,
    rawReason: null,
    rawDomain: null,
    message: 'IAM text that must never show',
    correlationId: 'corr-unit-sa',
    requestId: null,
    retryable: false,
    metadata: {},
    transport: { kind: 'grpc', code: 13, codeName: 'Internal' },
  };
}

function selected(overrides: Partial<Extract<SelectedView, { kind: 'ok' }>> = {}): SelectedView {
  return { kind: 'ok', account: ACCOUNT, modelCalls: 'no', keys: { kind: 'ok', rows: [KEY], page: { offset: 0, nextOffset: null } }, controls: ALL_CONTROLS, tools: { kind: 'none' }, ...overrides };
}

function view(overrides: Partial<SectionOk> = {}): SectionOk {
  return {
    kind: 'ok',
    ownerPrn: OWNER,
    readOnly: null,
    rows: [ACCOUNT],
    page: { offset: 0, nextOffset: null },
    canCreate: true,
    selected: selected(),
    sa: SA_ID,
    saOffset: 0,
    keyOffset: 0,
    ...overrides,
  };
}

const ok: FormAction = () => Promise.resolve({ ok: true });

function actions(overrides: Partial<ServiceAccountActions> = {}): ServiceAccountActions {
  return {
    create: () => Promise.resolve({ kind: 'created', saPrn: SA_PRN, granted: true }),
    allow: ok,
    issue: () => Promise.resolve({ ok: true, token: TOKEN, prefix: 'pgs_unit_new' }),
    revoke: ok,
    archive: ok,
    tools: { save: ok, inherit: ok },
    ...overrides,
  };
}

function section(v: SectionOk, a: ServiceAccountActions): ReactNode {
  return (
    <ToastProvider>
      <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
        <ServiceAccountFrame key={v.ownerPrn} path={PATH} saOffset={v.saOffset}>
          <ServiceAccountSection ownerKind="organization" path={PATH} view={v} actions={a} />
        </ServiceAccountFrame>
      </ZoneProvider>
    </ToastProvider>
  );
}

/** Renders the props of the revalidated page, with an awaited act() (see manage-controls.test.tsx). */
async function refresh(rerender: (ui: ReactNode) => void, ui: ReactNode): Promise<void> {
  await act(() => {
    rerender(ui);
    return Promise.resolve();
  });
}

const region = (): HTMLElement => screen.getByTestId('sa-result');
const panel = (): HTMLElement => screen.getByTestId('sa-panel');

const trigger = (): HTMLButtonElement => screen.getByRole<HTMLButtonElement>('button', { name: 'Create service account' });

/** Opens the create dialog from its trigger, after the section is idle. */
async function openCreate(user: ReturnType<typeof userEvent.setup>): Promise<HTMLElement> {
  await waitFor(() => {
    expect(trigger().getAttribute('aria-disabled')).toBeNull();
  });
  await user.click(trigger());
  return screen.getByRole('dialog');
}

/** Opens the dialog, types the name and submits. */
async function createAccount(user: ReturnType<typeof userEvent.setup>, name = 'ci-bot'): Promise<void> {
  const dialog = await openCreate(user);
  await user.type(within(dialog).getByLabelText('Name'), name);
  await user.click(within(dialog).getByRole('button', { name: 'Create' }));
}

/**
 * The "Revoke" button of the first key, when it takes a click. The token of an issue shows one commit or
 * more BEFORE the issue action ends, and the button is disabled until then. A click on it does nothing.
 */
async function readyRevoke(): Promise<HTMLButtonElement> {
  const button = (): HTMLButtonElement => within(within(panel()).getByTestId('api-key-row')).getByRole<HTMLButtonElement>('button', { name: 'Revoke' });
  await waitFor(() => {
    expect(button().disabled).toBe(false);
  });
  return button();
}

async function revokeFirstKey(user: ReturnType<typeof userEvent.setup>): Promise<void> {
  await user.click(await readyRevoke());
  await confirmIn(user, 'Revoke');
}

const question = (): HTMLElement => screen.getByRole('alertdialog');
const toasts = (): HTMLElement => screen.getByTestId('toast-region');

/** Presses the confirm button of the open question. */
async function confirmIn(user: ReturnType<typeof userEvent.setup>, label: 'Archive' | 'Revoke'): Promise<void> {
  await user.click(within(question()).getByRole('button', { name: label }));
}

/** Starts "Allow model calls" also while the section disables its button. */
function submitAllow(): void {
  const form = within(panel()).getByText('Allow model calls').closest('form');
  if (form === null) throw new Error('no allow form');
  fireEvent.submit(form);
}

describe('the empty states are one level below the card title', () => {
  it('for a list with no service account', () => {
    render(section(view({ rows: [], selected: { kind: 'none' } }), actions()));
    expect(screen.getByRole('heading', { level: 3, name: 'No service accounts yet' })).toBeDefined();
  });

  it('for an account with no API key', () => {
    render(section(view({ selected: selected({ keys: { kind: 'ok', rows: [], page: { offset: 0, nextOffset: null } } }) }), actions()));
    expect(screen.getByRole('heading', { level: 3, name: 'No API keys yet' })).toBeDefined();
  });
});

describe('a result survives the refresh that unmounts its control (§ 4.6)', () => {
  it('keeps "Service account archived." after the archived account loses every control', async () => {
    const user = userEvent.setup();
    const a = actions();
    const { rerender } = render(section(view(), a));

    await user.click(within(panel()).getByRole('button', { name: 'Archive' }));
    await confirmIn(user, 'Archive');
    await within(toasts()).findByText('Service account archived.');
    await refresh(rerender, section(view({ rows: [ARCHIVED_ACCOUNT], selected: selected({ account: ARCHIVED_ACCOUNT, modelCalls: 'archived', controls: NO_CONTROLS }) }), a));

    expect(within(panel()).queryByRole('button', { name: 'Archive' })).toBeNull();
    expect(within(toasts()).getByText('Service account archived.')).toBeDefined();
  });

  it('keeps "Key revoked." after the revoked key loses its Revoke button', async () => {
    const user = userEvent.setup();
    const a = actions();
    const { rerender } = render(section(view(), a));

    await revokeFirstKey(user);
    await within(toasts()).findByText('Key revoked.');
    await refresh(rerender, section(view({ selected: selected({ keys: { kind: 'ok', rows: [{ ...KEY, status: 'revoked' }], page: { offset: 0, nextOffset: null } } }) }), a));

    expect(within(panel()).queryByRole('button', { name: 'Revoke' })).toBeNull();
    expect(within(toasts()).getByText('Key revoked.')).toBeDefined();
  });

  it('keeps "Model calls allowed." after the Allow control goes away', async () => {
    const user = userEvent.setup();
    const a = actions();
    const { rerender } = render(section(view(), a));

    await user.click(within(panel()).getByRole('button', { name: 'Allow model calls' }));
    await within(toasts()).findByText('Model calls allowed.');
    await refresh(rerender, section(view({ selected: selected({ modelCalls: 'yes', controls: { ...ALL_CONTROLS, allow: false } }) }), a));

    expect(within(panel()).queryByRole('button', { name: 'Allow model calls' })).toBeNull();
    expect(within(toasts()).getByText('Model calls allowed.')).toBeDefined();
  });

  it('says "may already be allowed" for a generic answer to Allow (§ 5.3)', async () => {
    const user = userEvent.setup();
    render(section(view(), actions({ allow: () => Promise.resolve({ ok: false, error: errorWith('generic') }) })));

    await user.click(within(panel()).getByRole('button', { name: 'Allow model calls' }));

    expect(await within(region()).findByText('Model calls may already be allowed. The page was reloaded.')).toBeDefined();
    expect(within(region()).getByTestId('correlation-id').textContent).toBe('corr-unit-sa');
  });
});

describe('the create result (§ 5.2)', () => {
  it('says the account can call models, and links to select it', async () => {
    const user = userEvent.setup();
    render(section(view({ selected: { kind: 'none' }, sa: null }), actions()));

    await createAccount(user);

    expect(await within(region()).findByText('Service account created. It can call models.')).toBeDefined();
    expect(within(region()).getByRole('link', { name: 'Select it' }).getAttribute('href')).toBe(`/orgs/${ORG_ID}?sa=${SA_ID}`);
  });

  it('says a partial create cannot call models yet, with the grant error and the select link', async () => {
    const user = userEvent.setup();
    render(section(view({ selected: { kind: 'none' }, sa: null }), actions({ create: () => Promise.resolve({ kind: 'partial', saPrn: SA_PRN, error: errorWith('generic') }) })));

    await createAccount(user);

    expect(await within(region()).findByText('Service account created, but it cannot call models yet.')).toBeDefined();
    expect(within(region()).getByTestId('form-error')).toBeDefined();
    expect(within(region()).getByRole('link', { name: 'Select it' })).toBeDefined();
  });

  it('says a name conflict in its own words', async () => {
    const user = userEvent.setup();
    render(section(view(), actions({ create: () => Promise.resolve({ kind: 'failed', error: errorWith('conflict', ErrorReason.SERVICE_ACCOUNT_NAME_CONFLICT) }) })));

    await createAccount(user);

    expect(await within(region()).findByText(FORM_REASON_COPY[ErrorReason.SERVICE_ACCOUNT_NAME_CONFLICT] ?? '')).toBeDefined();
  });
});

describe('the create dialog (SMA-1095)', () => {
  const NOT_SELECTED = view({ selected: { kind: 'none' }, sa: null });
  const nameField = (dialog: HTMLElement): string => within(dialog).getByLabelText<HTMLInputElement>('Name').value;

  it('closes on submit, and the one result region shows the created account', async () => {
    const user = userEvent.setup();
    render(section(NOT_SELECTED, actions()));

    await createAccount(user);

    expect(screen.queryByRole('dialog')).toBeNull();
    expect(await within(region()).findByText('Service account created. It can call models.')).toBeDefined();
  });

  it('sends the owner and the name', async () => {
    const user = userEvent.setup();
    const create = vi.fn<ServiceAccountActions['create']>(() => Promise.resolve({ kind: 'created', saPrn: SA_PRN, granted: true }));
    render(section(NOT_SELECTED, actions({ create })));

    await createAccount(user);

    expect(Object.fromEntries(create.mock.calls[0]?.[1] ?? new FormData())).toEqual({ ownerPrn: OWNER, name: 'ci-bot' });
  });

  it('keeps the typed name after a failed create', async () => {
    const user = userEvent.setup();
    render(section(NOT_SELECTED, actions({ create: () => Promise.resolve({ kind: 'failed', error: errorWith('conflict', ErrorReason.SERVICE_ACCOUNT_NAME_CONFLICT) }) })));

    await createAccount(user);

    expect(screen.queryByRole('dialog')).toBeNull();
    expect(await within(region()).findByText(FORM_REASON_COPY[ErrorReason.SERVICE_ACCOUNT_NAME_CONFLICT] ?? '')).toBeDefined();
    expect(nameField(await openCreate(user))).toBe('ci-bot');
  });

  it('keeps the typed name after a rejected create', async () => {
    const user = userEvent.setup();
    render(section(NOT_SELECTED, actions({ create: () => Promise.reject(new TypeError('Failed to fetch')) })));

    await createAccount(user);

    await within(region()).findByTestId('form-error');
    expect(nameField(await openCreate(user))).toBe('ci-bot');
  });

  it.each<[string, Awaited<ReturnType<ServiceAccountActions['create']>>]>([
    ['created', { kind: 'created', saPrn: SA_PRN, granted: true }],
    ['partial', { kind: 'partial', saPrn: SA_PRN, error: errorWith('generic') }],
  ])('opens with an empty name after a %s result', async (_kind, state) => {
    const user = userEvent.setup();
    render(section(NOT_SELECTED, actions({ create: () => Promise.resolve(state) })));

    await createAccount(user);
    await within(region()).findByRole('link', { name: 'Select it' });

    expect(nameField(await openCreate(user))).toBe('');
  });

  it('clears the name also when a newer action replaced the result', async () => {
    const user = userEvent.setup();
    let finish: () => void = () => undefined;
    const create: ServiceAccountActions['create'] = () =>
      new Promise((resolve) => {
        finish = () => {
          resolve({ kind: 'created', saPrn: SA_PRN, granted: true });
        };
      });
    render(section(view(), actions({ create })));
    await createAccount(user);
    // Rule 5 disables the submit, so the later action is started past it, as a stale page could.
    submitAllow();
    await act(async () => {
      finish();
      await Promise.resolve();
    });

    await within(toasts()).findByText('Model calls allowed.');
    expect(within(region()).queryByRole('link', { name: 'Select it' })).toBeNull();
    expect(nameField(await openCreate(user))).toBe('');
  });

  it('does not clear a name that changed after the submit', async () => {
    const user = userEvent.setup();
    let created: () => void = () => undefined;
    // The double is never busy: with the real runner nobody can type while a create runs.
    runnerDouble.current = {
      busy: false,
      running: null,
      tokenVisible: false,
      confirm: () => undefined,
      run: () => undefined,
      runIssue: () => undefined,
      runCreate: (_action, _form, onCreated) => {
        created = () => onCreated?.();
      },
    } satisfies SectionRunner;
    render(section(NOT_SELECTED, actions()));

    await createAccount(user);
    const dialog = await openCreate(user);
    await user.clear(within(dialog).getByLabelText('Name'));
    await user.type(within(dialog).getByLabelText('Name'), 'deploy-bot');
    act(() => {
      created();
    });

    expect(nameField(dialog)).toBe('deploy-bot');
  });

  it('returns the focus to the trigger when it closes', async () => {
    const user = userEvent.setup();
    render(section(NOT_SELECTED, actions()));

    await openCreate(user);
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(document.activeElement).toBe(trigger());
    });

    await createAccount(user);
    await waitFor(() => {
      expect(document.activeElement).toBe(trigger());
    });
  });

  it('has the title, and one form with no heading of its own', async () => {
    const user = userEvent.setup();
    render(section(NOT_SELECTED, actions()));

    const dialog = await openCreate(user);

    expect(screen.getByRole('dialog', { name: 'Create service account' })).toBe(dialog);
    const form = within(dialog).getByRole('form', { name: 'Create service account' });
    expect(form.getAttribute('data-testid')).toBe('sa-create-form');
    expect(within(form).queryByRole('heading')).toBeNull();
  });

  it('has the trigger in the header of the card "Service accounts", before the list', () => {
    render(section(view(), actions()));
    const card = screen.getByRole('region', { name: 'Service accounts' });
    expect(trigger().closest('[data-slot="section-card-actions"]')).not.toBeNull();
    expect(card.contains(trigger())).toBe(true);
    expect(trigger().compareDocumentPosition(within(card).getByRole('table')) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
  });

  it('puts the selected account in a second card, with "Archived" below its title', () => {
    render(section(view({ selected: selected({ account: ARCHIVED_ACCOUNT, controls: NO_CONTROLS }) }), actions()));
    const card = screen.getByRole('region', { name: 'Service account ci-bot' });
    expect(card).toBe(panel());
    expect(screen.getByRole('region', { name: 'Service accounts' }).contains(card)).toBe(false);
    expect(within(card).getByTestId('sa-panel-archived').closest('[data-slot="card-description"]')).not.toBeNull();
    expect(within(card).getByRole('heading', { level: 3, name: 'API keys' })).toBeDefined();
  });

  it('has no trigger for an owner that is archived', () => {
    render(section(view({ readOnly: 'archived', canCreate: false }), actions()));
    expect(screen.queryByRole('button', { name: 'Create service account' })).toBeNull();
  });
});

describe('the token (§ 5.4)', () => {
  it('calls the issue action directly with null, and keeps the token through the refresh (rules 2, 3)', async () => {
    const user = userEvent.setup();
    const issue = vi.fn<ServiceAccountActions['issue']>(() => Promise.resolve({ ok: true, token: TOKEN, prefix: 'pgs_unit_new' }));
    const a = actions({ issue });
    const { rerender } = render(section(view(), a));

    await user.click(within(panel()).getByRole('button', { name: 'Issue key' }));
    await waitFor(() => {
      expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
    });
    expect(issue).toHaveBeenCalledTimes(1);
    expect(issue.mock.calls[0]?.[0]).toBeNull();
    expect(issue.mock.calls[0]?.[1].get('expiry')).toBe('90');
    expect(issue.mock.calls[0]?.[1].get('saPrn')).toBe(SA_PRN);

    // Issue a SECOND key. A useActionState(actions.issue, null) implementation — the exact
    // shape rule 2 forbids — would also send null on the FIRST call, so that assertion alone
    // cannot tell the direct-call path from the forbidden one. It sends the PREVIOUS result
    // (the first token) as this call's first argument instead of null, which only a second
    // call can expose.
    // Finding B: the issue submit stays disabled while the first token is visible, so close the
    // panel first (rule 6 still allows rotation once the user acted on the token).
    await user.click(screen.getByRole('button', { name: 'Done' }));
    await waitFor(() => {
      expect(within(panel()).getByRole<HTMLButtonElement>('button', { name: 'Issue key' }).disabled).toBe(false);
    });
    await user.click(within(panel()).getByRole('button', { name: 'Issue key' }));
    await waitFor(() => {
      expect(issue).toHaveBeenCalledTimes(2);
    });
    expect(issue.mock.calls[1]?.[0]).toBeNull();
    await waitFor(() => {
      expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
    });

    const NEW_KEY: ApiKeyRowView = { ...KEY, id: 'key-2', prefix: 'pgs_unit_new' };
    await refresh(rerender, section(view({ selected: selected({ keys: { kind: 'ok', rows: [KEY, NEW_KEY], page: { offset: 0, nextOffset: null } } }) }), a));

    expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
  });

  it('disables only the Issue key submit while a token is visible, with a hint; Revoke and Archive stay enabled (Finding B)', async () => {
    const user = userEvent.setup();
    render(section(view(), actions()));

    await user.click(within(panel()).getByRole('button', { name: 'Issue key' }));
    await waitFor(() => {
      expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
    });
    // The token panel commits at ordinary priority, but the section's own `busy` flag (rule 5)
    // settles one or more ticks later, through the issue transition's own pending state (it
    // resolves through a chained thenable that a React scheduler callback applies, not through
    // the same render as the token). Wait for `busy` to settle too — observable here as Revoke
    // going enabled, since Revoke reads only `busy`, never `tokenVisible` — before asserting on
    // it, or a slow commit still reads as busy (SMA-636 fix round 3).
    await waitFor(() => {
      expect(within(panel()).getByRole<HTMLButtonElement>('button', { name: 'Revoke' }).disabled).toBe(false);
    });

    expect(within(panel()).getByRole<HTMLButtonElement>('button', { name: 'Issue key' }).disabled).toBe(true);
    expect(within(panel()).getByText('Close the token panel before you issue another key.')).toBeDefined();
    expect(within(panel()).getByRole<HTMLButtonElement>('button', { name: 'Archive' }).disabled).toBe(false);
  });

  it('enables the Issue key submit again after "Done" (Finding B)', async () => {
    const user = userEvent.setup();
    render(section(view(), actions()));

    await user.click(within(panel()).getByRole('button', { name: 'Issue key' }));
    await waitFor(() => {
      expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
    });
    await user.click(screen.getByRole('button', { name: 'Done' }));

    await waitFor(() => {
      expect(within(panel()).getByRole<HTMLButtonElement>('button', { name: 'Issue key' }).disabled).toBe(false);
    });
    expect(within(panel()).queryByText('Close the token panel before you issue another key.')).toBeNull();
  });

  it('enables the Issue key submit again after a pagehide (Finding B)', async () => {
    const user = userEvent.setup();
    render(section(view(), actions()));

    await user.click(within(panel()).getByRole('button', { name: 'Issue key' }));
    await waitFor(() => {
      expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
    });
    act(() => {
      window.dispatchEvent(new Event('pagehide'));
    });

    await waitFor(() => {
      expect(within(panel()).getByRole<HTMLButtonElement>('button', { name: 'Issue key' }).disabled).toBe(false);
    });
  });

  it('keeps the Issue key submit enabled SYNCHRONOUSLY after a pagehide, before the back/forward cache can freeze the page (SMA-636 fix round 2)', async () => {
    // Dispatched OUTSIDE act() on purpose, the same way token-panel.test.tsx's bfcache test does:
    // a real `pagehide` listener fires outside React's own event handling, so this is the only way
    // to reproduce the race. No act(), no await, no waitFor on the assertion below: if the page
    // enters the back/forward cache right after the dispatch, the task queue freezes there, so the
    // flag that re-enables "Issue key" must already have committed by then.
    const user = userEvent.setup();
    render(section(view(), actions()));

    await user.click(within(panel()).getByRole('button', { name: 'Issue key' }));
    await waitFor(() => {
      expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
    });
    // Wait for the section to go idle BEFORE dispatching pagehide. `busy` (rule 5) settles a tick
    // or more after the token panel does (see the test above), through the issue transition's own
    // pending state, not through this test's assertion. If `busy` is still true when pagehide
    // fires, the synchronous check below reads a leftover unrelated `true` that has nothing to do
    // with the flushSync fix under test (SMA-636 fix round 3).
    await waitFor(() => {
      expect(within(panel()).getByRole<HTMLButtonElement>('button', { name: 'Revoke' }).disabled).toBe(false);
    });
    window.dispatchEvent(new PageTransitionEvent('pagehide'));
    expect(within(panel()).getByRole<HTMLButtonElement>('button', { name: 'Issue key' }).disabled).toBe(false);
  });

  it('takes a "Revoke" after the issue action ends, also when the person starts at the first moment the token shows', async () => {
    const user = userEvent.setup();
    render(section(view(), actions()));
    // A held transition of the test keeps each transition pending, so the state "the token is on the screen
    // and the issue action still runs" stays until `release`. It does not depend on the React scheduler.
    let release: () => void = () => undefined;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    act(() => {
      startTransition(async () => {
        await held;
      });
    });

    await user.click(within(panel()).getByRole('button', { name: 'Issue key' }));
    await waitFor(() => {
      expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
    });
    expect(within(panel()).getByRole<HTMLButtonElement>('button', { name: 'Revoke' }).disabled).toBe(true);

    const pressed = readyRevoke().then((button) => fireEvent.click(button));
    await act(async () => {
      release();
      await held;
    });
    await pressed;

    expect(question()).toBeDefined();
  });

  it('keeps the token panel open after a revoke, so key rotation works (rule 6)', async () => {
    const user = userEvent.setup();
    render(section(view(), actions()));

    await user.click(within(panel()).getByRole('button', { name: 'Issue key' }));
    await waitFor(() => {
      expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
    });
    await revokeFirstKey(user);
    await within(toasts()).findByText('Key revoked.');

    expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
  });

  it('shows an issue result although a later action started and finished first (rule 4)', async () => {
    const user = userEvent.setup();
    let finishIssue: (state: IssueKeyState) => void = () => undefined;
    const issue = (): Promise<IssueKeyState> =>
      new Promise((resolve) => {
        finishIssue = resolve;
      });
    render(section(view(), actions({ issue })));
    await user.click(within(panel()).getByRole('button', { name: 'Issue key' }));

    // Rule 5 disables the submit, so the later action is started past it, as a stale page could.
    submitAllow();
    await within(toasts()).findByText('Model calls allowed.');
    await act(async () => {
      finishIssue({ ok: true, token: TOKEN, prefix: 'pgs_unit_new' });
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
    });
  });

  it('disables every other submit in the section while an issue is pending (rule 5), and the dialog trigger does not open', async () => {
    const user = userEvent.setup();
    let finishIssue: (state: IssueKeyState) => void = () => undefined;
    const issue = (): Promise<IssueKeyState> =>
      new Promise((resolve) => {
        finishIssue = resolve;
      });
    render(section(view(), actions({ issue })));

    await user.click(within(panel()).getByRole('button', { name: 'Issue key' }));

    await waitFor(() => {
      const enabled = screen.getAllByRole('button').filter((button) => !(button as HTMLButtonElement).disabled);
      // The trigger is no submit: the focus returns to it, so it never gets `disabled` (SMA-1095).
      expect(enabled.map((button) => button.textContent)).toEqual(['Create service account']);
    });
    // A token can appear now, and an open modal dialog would hide it from a screen reader.
    expect(trigger().getAttribute('aria-disabled')).toBe('true');
    await user.click(trigger());
    expect(screen.queryByRole('dialog')).toBeNull();
    // Settle the issue. React 19 entangles pending async transitions, so an issue left pending
    // forever keeps `isPending` true in every LATER test of this file too.
    await act(async () => {
      finishIssue(null);
      await Promise.resolve();
    });
    expect(await openCreate(user)).toBeDefined();
  });

  it('says what a forbidden issue needs (§ 5.4)', async () => {
    const user = userEvent.setup();
    render(section(view(), actions({ issue: () => Promise.resolve<IssueKeyState>({ ok: false, error: errorWith('forbidden') }) })));

    await user.click(within(panel()).getByRole('button', { name: 'Issue key' }));

    expect(await within(region()).findByText('You need permission to issue keys here and to grant every role this account holds.')).toBeDefined();
    expect(screen.queryByTestId('token-panel')).toBeNull();
  });

  it('renders no issue form and no create form in the server HTML (rule 7)', () => {
    const html = renderToStaticMarkup(section(view(), actions()));
    expect(html).toContain('data-testid="sa-panel"');
    expect(html).not.toContain('data-testid="issue-key-form"');
    expect(html).not.toContain('data-testid="sa-create-form"');
    expect(html).not.toContain('Create service account');
    expect(html).not.toContain('Allow model calls');
  });
});

describe('a rejected action (§ 5.4 rule 6)', () => {
  const UNREACHED = 'No answer came back from the server. Reload the page and check the result.';

  it('keeps the token open and shows the error in the result region when a later action rejects', async () => {
    const user = userEvent.setup();
    render(section(view(), actions({ revoke: () => Promise.reject(new Error('the network dropped')) })));

    await user.click(within(panel()).getByRole('button', { name: 'Issue key' }));
    await waitFor(() => {
      expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
    });
    // Rule 5 keeps every submit disabled until the issue transition ends.
    await waitFor(() => {
      expect(within(panel()).getByRole<HTMLButtonElement>('button', { name: 'Revoke' }).disabled).toBe(false);
    });
    await revokeFirstKey(user);

    expect(await within(question()).findByText(UNREACHED)).toBeDefined();
    expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
  });

  it.each(['create', 'issue', 'allow', 'archive'] as const)('shows the error when %s rejects', async (control) => {
    const user = userEvent.setup();
    const reject = (): Promise<never> => Promise.reject(new TypeError('Failed to fetch'));
    render(section(view(), actions({ [control]: reject })));

    if (control === 'create') {
      await createAccount(user);
    } else if (control === 'issue') {
      await user.click(within(panel()).getByRole('button', { name: 'Issue key' }));
    } else if (control === 'allow') {
      await user.click(within(panel()).getByRole('button', { name: 'Allow model calls' }));
    } else {
      await user.click(within(panel()).getByRole('button', { name: 'Archive' }));
      await confirmIn(user, 'Archive');
    }

    // "Archive" shows it in its dialog. The other actions show it in the result region.
    const place = control === 'archive' ? question : region;
    expect(await within(place()).findByText(UNREACHED)).toBeDefined();
    expect(within(place()).getByTestId('form-error').getAttribute('data-presentation')).toBe('generic');
  });
});

describe('the question before "Archive" and "Revoke" (SMA-1107 spec § 5)', () => {
  it('asks in one dialog, and Cancel runs nothing and returns the focus', async () => {
    const user = userEvent.setup();
    const revoke = vi.fn<FormAction>(() => Promise.resolve({ ok: true }));
    render(section(view(), actions({ revoke })));
    const opener = within(panel()).getByRole('button', { name: 'Revoke' });

    await user.click(opener);
    expect(within(question()).getByText('Revoke the key pgs_unit_old? A client that sends it can no longer call models.')).toBeDefined();
    await user.click(within(question()).getByRole('button', { name: 'Cancel' }));

    expect(revoke).not.toHaveBeenCalled();
    await waitFor(() => {
      expect(screen.queryByRole('alertdialog')).toBeNull();
    });
    expect(document.activeElement).toBe(opener);
  });

  it('sends the account and the key, shows a toast and moves the focus to the result region', async () => {
    const user = userEvent.setup();
    const revoke = vi.fn<FormAction>(() => Promise.resolve({ ok: true }));
    render(section(view(), actions({ revoke })));

    await revokeFirstKey(user);

    expect(await within(toasts()).findByText('Key revoked.')).toBeDefined();
    expect(revoke.mock.calls[0]?.[1].get('saPrn')).toBe(SA_PRN);
    expect(revoke.mock.calls[0]?.[1].get('keyId')).toBe('key-1');
    await waitFor(() => {
      expect(document.activeElement).toBe(region());
    });
  });

  it('stays in the dialog after a refused archive', async () => {
    const user = userEvent.setup();
    render(section(view(), actions({ archive: () => Promise.resolve({ ok: false, error: errorWith('generic') }) })));

    await user.click(within(panel()).getByRole('button', { name: 'Archive' }));
    await confirmIn(user, 'Archive');

    expect(await within(question()).findByTestId('form-error')).toBeDefined();
    expect(screen.queryByText('Service account archived.')).toBeNull();
  });

  it('shows the dates of a key, and a toast never holds a token', async () => {
    const user = userEvent.setup();
    render(section(view(), actions()));

    expect(within(within(panel()).getByTestId('api-key-row')).getByText('18 Sep 2026')).toBeDefined();
    await user.click(within(panel()).getByRole('button', { name: 'Issue key' }));
    await waitFor(() => {
      expect(screen.getByTestId('token-value').textContent).toBe(TOKEN);
    });
    expect(toasts().textContent).toBe('');
  });
});

describe('what the section shows', () => {
  it('says why an archived owner is read-only (§ 5.8)', () => {
    render(section(view({ readOnly: 'archived', canCreate: false, selected: selected({ controls: NO_CONTROLS }) }), actions()));
    expect(screen.getByTestId('sa-read-only').textContent).toBe('This organization is archived. IAM refuses changes to its service accounts and keys.');
    expect(screen.queryByRole('button', { name: 'Create service account' })).toBeNull();
    expect(screen.queryByRole('form', { name: 'Create service account' })).toBeNull();
  });

  it('says that an account of another scope is not shown (§ 4.2)', () => {
    render(section(view({ selected: { kind: 'other-scope' } }), actions()));
    expect(screen.getByTestId('sa-panel-other').textContent).toBe('This service account belongs to another scope.');
  });

  it('shows the key status labels and the note for a key of another scope (§ 5.7)', () => {
    const PROJECT = `prn:pgs:iam::${ORG_ID}:project/0190a1c3-0000-7000-8000-0000000000a1`;
    render(section(view({ selected: selected({ keys: { kind: 'ok', rows: [{ ...KEY, status: 'expired', otherScope: PROJECT }], page: { offset: 0, nextOffset: null } } }) }), actions()));
    const row = within(panel()).getByTestId('api-key-row');
    expect(row.getAttribute('data-status')).toBe('expired');
    expect(row.textContent).toContain('Expired');
    expect(within(row).getByTestId('api-key-scope').textContent).toBe(`Scope: ${PROJECT}. The gateway checks model calls against this scope.`);
    expect(within(row).queryByRole('button', { name: 'Revoke' })).toBeNull();
  });
});

describe('the two tables (SMA-1138)', () => {
  const NONE: Partial<SectionOk> = { selected: { kind: 'none' }, sa: null };
  const keysAt = (rows: readonly ApiKeyRowView[], offset: number): SelectedView => selected({ keys: { kind: 'ok', rows, page: { offset, nextOffset: null } } });

  it('shows the pager below the table, and not in the footer of the card', () => {
    const { rerender } = render(section(view({ page: { offset: 0, nextOffset: 50 } }), actions()));

    const nav = screen.getByRole('navigation', { name: 'Service account pages' });
    expect(within(nav).getByRole('link', { name: 'Next' }).getAttribute('href')).toContain('saOffset=50');
    // In the footer of the card, this element is the card, which contains the heading.
    const box = nav.parentElement?.parentElement;
    if (box === null || box === undefined) throw new Error('no element around the pager');
    expect(within(box).getByRole('table', { name: 'Service accounts' })).toBeDefined();
    expect(within(box).queryByRole('heading', { name: 'Service accounts' })).toBeNull();

    rerender(section(view(), actions()));
    expect(screen.queryByRole('navigation', { name: 'Service account pages' })).toBeNull();
  });

  it('says "No more rows." after the end of the service accounts', () => {
    render(section(view({ ...NONE, rows: [], saOffset: 50, page: { offset: 50, nextOffset: null } }), actions()));

    expect(screen.getByText('No more rows.')).toBeDefined();
    expect(within(screen.getByRole('navigation', { name: 'Service account pages' })).getByRole('link', { name: 'Previous' })).toBeDefined();
    expect(screen.queryByText('No service accounts yet')).toBeNull();
  });

  it('says "No more rows." after the end of the API keys', () => {
    render(section(view({ selected: keysAt([], 50), keyOffset: 50 }), actions()));

    expect(within(panel()).getByText('No more rows.')).toBeDefined();
    expect(within(screen.getByRole('navigation', { name: 'API key pages' })).getByRole('link', { name: 'Previous' })).toBeDefined();
    expect(screen.queryByText('No API keys yet')).toBeNull();
  });

  it('marks the row of the selected service account', () => {
    render(section(view(), actions()));

    expect(screen.getByTestId('sa-row').getAttribute('data-selected')).toBe('true');
  });

  it('keeps the page of the service accounts, and drops the key page and the tools panel, in the row link', () => {
    render(section(view({ page: { offset: 50, nextOffset: null }, saOffset: 50, keyOffset: 50 }), actions()));

    const href = within(screen.getByTestId('sa-row')).getByRole('link', { name: 'Select ci-bot' }).getAttribute('href');
    const query = new URL(href ?? '', 'http://unit.test').searchParams;
    expect(query.get('saOffset')).toBe('50');
    expect(query.get('sa')).toBe(SA_ID);
    expect(query.has('keyOffset')).toBe(false);
    expect(query.has('tools')).toBe(false);
  });

  it('does not select an account that has no id', () => {
    render(section(view({ ...NONE, rows: [{ ...ACCOUNT, id: null }] }), actions()));

    const row = screen.getByTestId('sa-row');
    expect(row.getAttribute('data-selected')).toBe('false');
    expect(within(row).queryByRole('link')).toBeNull();
  });

  it('has the name and the prefix as row headers', () => {
    render(section(view(), actions()));

    expect(within(screen.getByRole('table', { name: 'Service accounts' })).getByRole('rowheader').textContent).toContain('ci-bot');
    expect(within(screen.getByRole('table', { name: 'API keys' })).getByRole('rowheader').textContent).toContain('pgs_unit_old');
  });

  it.each([
    ['no Revoke column to a viewer', false, 0],
    ['the Revoke column to a person who can revoke', true, 1],
  ])('gives %s of the API keys', (_name, revoke, count) => {
    render(section(view({ selected: selected({ controls: { ...ALL_CONTROLS, revoke } }) }), actions()));

    const table = within(panel()).getByRole('table', { name: 'API keys' });
    expect(within(table).queryAllByRole('columnheader', { name: 'Revoke' })).toHaveLength(count);
  });

  it('gives no Revoke to a viewer, and none to a key that is not active', () => {
    const { rerender } = render(section(view({ selected: selected({ controls: { ...ALL_CONTROLS, revoke: false } }) }), actions()));
    expect(within(panel()).getByTestId('api-key-row')).toBeDefined();
    expect(screen.queryByRole('button', { name: 'Revoke' })).toBeNull();

    rerender(section(view({ selected: keysAt([{ ...KEY, status: 'revoked' }], 0) }), actions()));
    expect(within(panel()).getByTestId('api-key-row')).toBeDefined();
    expect(screen.queryByRole('button', { name: 'Revoke' })).toBeNull();
  });
});
