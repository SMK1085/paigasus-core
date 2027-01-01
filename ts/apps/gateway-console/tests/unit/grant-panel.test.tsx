// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The "Grants" panel of a model (SMA-1019 spec § 5.3): real forms and real transitions, with
// scripted actions.
import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { StrictMode, type ReactNode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { ToastProvider } from '@paigasus/ui';
import { ErrorReason, type PaigasusError, type Presentation } from '@paigasus/sdk/errors/types';
import { FORM_REASON_COPY } from '../../app/_components/error-copy';
import type { GrantActions } from '../../app/_components/grant-panel';
import { ModelPanel, type ModelActions } from '../../app/_components/model-panel';
import { modelsBlock } from '../../app/(console)/models/block';
import type { GrantChangeState, GrantPanelData, GranteeChoice, ModelRowView, ModelsView } from '../../app/(console)/models/view';

vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs/o/models' }));

afterEach(() => {
  cleanup();
});

const ORG_ID = '0190a100-0000-7000-8000-00000000000a';
const SCOPE = `prn:pgs:iam:::organization/${ORG_ID}`;
const UNKNOWN = 'No answer came back. The change can be saved or not. Reload the page and check the result.';
const INCOMPLETE = 'The list is not complete. You can enter a PRN.';
const TEAM_NOTE = 'A grant to a team does not include the projects of that team.';
const NO_GRANTS = 'No team or project has a grant of this model.';

const TEAM: GranteeChoice = { prn: `prn:pgs:iam::${ORG_ID}:team/0190a1b2-0000-7000-8000-0000000000a1`, kind: 'team', label: 'Search' };
const PROJECT: GranteeChoice = { prn: `prn:pgs:iam::${ORG_ID}:project/0190a1c3-0000-7000-8000-0000000000a1`, kind: 'project', label: 'Atlas (team Search)' };
const NAMELESS: GranteeChoice = {
  prn: `prn:pgs:iam::${ORG_ID}:project/0190a1c3-0000-7000-8000-0000000000a2`,
  kind: 'project',
  label: `prn:pgs:iam::${ORG_ID}:project/0190a1c3-0000-7000-8000-0000000000a2`,
};

const ROW: ModelRowView = {
  id: 'm1',
  name: 'claude-main',
  provider: 'anthropic',
  vendorModel: 'vendor-a',
  keyId: 'key-1',
  keyName: 'main',
  active: true,
  notUsable: null,
  maxOutputTokens: 64000,
  contextWindowTokens: 200000,
  prices: { input: null, output: null, cacheRead: null, cacheWrite: null },
  grantCount: 1,
  apiSupport: null,
  askStreamUsage: false,
};

function errorWith(presentation: Presentation, reason: ErrorReason | null = null): PaigasusError {
  return {
    presentation,
    domain: null,
    reason,
    rawReason: null,
    rawDomain: null,
    message: 'IAM text that must never show',
    correlationId: 'corr-grant',
    requestId: null,
    retryable: false,
    metadata: {},
    transport: { kind: 'grpc', code: 3, codeName: 'InvalidArgument' },
  };
}

const data = (over: { granted?: readonly GranteeChoice[]; choices?: readonly GranteeChoice[]; complete?: boolean } = {}): GrantPanelData => ({
  ok: true,
  granted: [],
  choices: [TEAM, PROJECT],
  complete: true,
  ...over,
});

const done = (): Promise<GrantChangeState> => Promise.resolve({ ok: true });

function grantActions(over: Partial<GrantActions> = {}): GrantActions {
  return { load: () => Promise.resolve(data()), put: done, remove: done, ...over };
}

const MODEL_ACTIONS: ModelActions = {
  add: () => Promise.resolve(null),
  edit: () => Promise.resolve(null),
  setState: () => Promise.resolve(null),
  remove: () => Promise.resolve(null),
};

/** A button of the open confirm dialog. */
const inDialog = (name: string): HTMLElement => within(screen.getByRole('alertdialog')).getByRole('button', { name });
const toasts = (): HTMLElement => screen.getByTestId('toast-region');

const zoned = (node: ReactNode) => (
  <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
    <ToastProvider>{node}</ToastProvider>
  </ZoneProvider>
);

const tree = (grants: GrantActions, row: ModelRowView = ROW) => zoned(<ModelPanel scopePrn={SCOPE} rows={[row]} keys={[]} canHaveGrants actions={MODEL_ACTIONS} grants={grants} />);

type User = ReturnType<typeof userEvent.setup>;

async function open(user: User, over: Partial<GrantActions> = {}): Promise<HTMLElement> {
  render(tree(grantActions(over)));
  await user.click(screen.getByRole('button', { name: 'Grants (1) claude-main' }));
  return screen.findByRole('region', { name: 'Grants of "claude-main"' });
}

const options = (): (string | null)[] => [...screen.getByLabelText<HTMLSelectElement>('Team or project').options].map((option) => option.textContent);
const grant = (user: User) => user.click(screen.getByRole('button', { name: 'Grant' }));

/** The list can change before the work ends, and "Grant" is disabled until then. */
const workEnds = () =>
  waitFor(() => {
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Grant' }).disabled).toBe(false);
  });

describe('the panel', () => {
  it('loads nothing before it opens, and loads the grants of the model when it opens', async () => {
    const user = userEvent.setup();
    const load = vi.fn(() => Promise.resolve(data()));
    render(tree(grantActions({ load })));
    expect(load).not.toHaveBeenCalled();
    await user.click(screen.getByRole('button', { name: 'Grants (1) claude-main' }));
    await screen.findByText(NO_GRANTS);
    expect(load.mock.calls).toEqual([[{ scopePrn: SCOPE, modelId: 'm1' }]]);
    expect(screen.getByText(TEAM_NOTE)).toBeTruthy();
    await user.click(screen.getByRole('button', { name: 'Close' }));
    expect(screen.queryByRole('region', { name: 'Grants of "claude-main"' })).toBeNull();
  });

  it('has a button with no count when the count is not known', () => {
    render(tree(grantActions(), { ...ROW, grantCount: null }));
    expect(screen.getByRole('button', { name: 'Grants claude-main' })).toBeTruthy();
  });

  it('does not offer a granted node, and has no PRN field for a complete list', async () => {
    const user = userEvent.setup();
    const panel = await open(user, { load: () => Promise.resolve(data({ granted: [TEAM] })) });
    await within(panel).findByText('Search');
    expect(options()).toEqual(['Select a team or a project', 'Atlas (team Search)']);
    expect(screen.queryByLabelText('PRN')).toBeNull();
    expect(screen.queryByText(INCOMPLETE)).toBeNull();
    expect(screen.queryByText(NO_GRANTS)).toBeNull();
  });

  it('says that no node is left', async () => {
    const user = userEvent.setup();
    await open(user, { load: () => Promise.resolve(data({ granted: [TEAM], choices: [TEAM] })) });
    await screen.findByText('There is no other team or project to grant this model to.');
    expect(screen.queryByRole('button', { name: 'Grant' })).toBeNull();
  });

  it('shows the PRN of a grantee with no name, with "Revoke"', async () => {
    const user = userEvent.setup();
    const panel = await open(user, { load: () => Promise.resolve(data({ granted: [NAMELESS] })) });
    expect(await within(panel).findByText(NAMELESS.prn)).toBeTruthy();
    expect(within(panel).getByRole('button', { name: /^Revoke / })).toBeTruthy();
  });

  it('says that the list is not complete, and takes a PRN', async () => {
    const user = userEvent.setup();
    const put = vi.fn((_previous: unknown, form: FormData) => Promise.resolve<GrantChangeState>(form.get('granteePrn') === NAMELESS.prn ? { ok: true } : null));
    await open(user, { load: () => Promise.resolve(data({ choices: [], complete: false })), put });
    await screen.findByText(INCOMPLETE);
    await user.type(screen.getByLabelText('PRN'), `  ${NAMELESS.prn}  `);
    await grant(user);
    await screen.findByText('Grant added.');
    expect(Object.fromEntries(put.mock.calls[0]![1])).toEqual({ modelId: 'm1', granteePrn: NAMELESS.prn });
  });

  it.each([['my team'], ['prn:pgs:iam'], ['prn:pgs:iam::x:team/a b']])('refuses the PRN "%s" by its shape, with no call', async (value) => {
    const user = userEvent.setup();
    const put = vi.fn(done);
    await open(user, { load: () => Promise.resolve(data({ complete: false })), put });
    await screen.findByText(INCOMPLETE);
    await user.type(screen.getByLabelText('PRN'), value);
    await grant(user);
    expect(screen.getByLabelText('PRN').getAttribute('aria-invalid')).toBe('true');
    expect(screen.getByText('Enter a PRN. It starts with "prn:".')).toBeTruthy();
    expect(put).not.toHaveBeenCalled();
  });

  it('asks for a team or a project, with no call', async () => {
    const user = userEvent.setup();
    const put = vi.fn(done);
    await open(user, { put });
    await screen.findByLabelText('Team or project');
    await grant(user);
    expect(screen.getByText('Select a team or a project.')).toBeTruthy();
    expect(put).not.toHaveBeenCalled();
  });

  it('uses the last of the list and the PRN field', async () => {
    const user = userEvent.setup();
    const sent: unknown[] = [];
    const put = (_previous: unknown, form: FormData) => {
      sent.push(form.get('granteePrn'));
      return done();
    };
    await open(user, { load: () => Promise.resolve(data({ complete: false })), put });
    await screen.findByText(INCOMPLETE);
    await user.selectOptions(screen.getByLabelText('Team or project'), TEAM.prn);
    await user.type(screen.getByLabelText('PRN'), NAMELESS.prn);
    expect(screen.getByLabelText<HTMLSelectElement>('Team or project').value).toBe('');
    await user.selectOptions(screen.getByLabelText('Team or project'), PROJECT.prn);
    expect(screen.getByLabelText<HTMLInputElement>('PRN').value).toBe('');
    await grant(user);
    await screen.findByText('Grant added.');
    expect(sent).toEqual([PROJECT.prn]);
  });

  it.each([ErrorReason.MODEL_GRANT_INVALID, ErrorReason.MODEL_GRANT_LIMIT_EXCEEDED])('shows the error %s of IAM at the field that was used', async (reason) => {
    const user = userEvent.setup();
    await open(user, { load: () => Promise.resolve(data({ complete: false })), put: () => Promise.resolve({ ok: false, error: errorWith('invalid-input', reason) }) });
    await screen.findByText(INCOMPLETE);
    await user.type(screen.getByLabelText('PRN'), NAMELESS.prn);
    await grant(user);
    const message = await screen.findByText(FORM_REASON_COPY[reason]!);
    const field = screen.getByLabelText('PRN');
    expect(field.getAttribute('aria-invalid')).toBe('true');
    expect(document.getElementById(field.getAttribute('aria-describedby')!)!.contains(message)).toBe(true);
    expect(screen.getByLabelText('Team or project').getAttribute('aria-invalid')).toBeNull();
    expect((field as HTMLInputElement).value).toBe(NAMELESS.prn);
    expect(document.body.textContent).not.toContain('IAM text');
  });

  describe('a reload that hides the PRN field', () => {
    const REFUSED = FORM_REASON_COPY[ErrorReason.MODEL_GRANT_INVALID]!;
    const refuse = (): Promise<GrantChangeState> => Promise.resolve({ ok: false, error: errorWith('invalid-input', ErrorReason.MODEL_GRANT_INVALID) });
    // The refusal shows one commit after the answer of the reload: the reload is an urgent update, and the
    // refusal is a transition. So each test waits for the refusal, and does not read it at once.
    const sendPrn = async (user: User): Promise<void> => {
      await screen.findByText(INCOMPLETE);
      await user.type(screen.getByLabelText('PRN'), NAMELESS.prn);
      await grant(user);
    };

    it('keeps the error of the refusal, and does not send the hidden PRN', async () => {
      const user = userEvent.setup();
      const load = vi
        .fn<GrantActions['load']>()
        .mockResolvedValueOnce(data({ complete: false }))
        .mockResolvedValue(data());
      const put = vi.fn(refuse);
      await open(user, { load, put });
      await sendPrn(user);
      await waitFor(() => {
        expect(screen.queryByLabelText('PRN')).toBeNull();
      });
      expect(await within(screen.getByTestId('grant-result')).findByText(REFUSED)).toBeTruthy();
      await workEnds();
      await grant(user);
      expect(screen.getByText('Select a team or a project.')).toBeTruthy();
      expect(put).toHaveBeenCalledTimes(1);
    });

    it('keeps the error when the reload fails', async () => {
      const user = userEvent.setup();
      const load = vi
        .fn<GrantActions['load']>()
        .mockResolvedValueOnce(data({ complete: false }))
        .mockRejectedValue(new Error('network'));
      await open(user, { load, put: refuse });
      await sendPrn(user);
      await screen.findByText('The grants did not load.');
      expect(await within(screen.getByTestId('grant-result')).findByText(REFUSED)).toBeTruthy();
    });

    it('keeps the error of the list when the reload is complete and has no choice left', async () => {
      const user = userEvent.setup();
      const load = vi
        .fn<GrantActions['load']>()
        .mockResolvedValueOnce(data())
        .mockResolvedValue(data({ choices: [] }));
      await open(user, { load, put: refuse });
      await user.selectOptions(await screen.findByLabelText('Team or project'), TEAM.prn);
      await grant(user);
      await screen.findByText('There is no other team or project to grant this model to.');
      expect(await within(screen.getByTestId('grant-result')).findByText(REFUSED)).toBeTruthy();
    });
  });

  it('revokes when the list of choices did not load', async () => {
    const user = userEvent.setup();
    let granted: GranteeChoice[] = [NAMELESS];
    const remove = vi.fn<GrantActions['remove']>(() => {
      granted = [];
      return done();
    });
    await open(user, { load: () => Promise.resolve(data({ granted, choices: [], complete: false })), remove });
    await user.click(await screen.findByRole('button', { name: /^Revoke / }));
    await user.click(inDialog('Revoke'));
    await screen.findByText('Grant removed.');
    await screen.findByText(NO_GRANTS);
    expect(Object.fromEntries(remove.mock.calls[0]![1])).toEqual({ modelId: 'm1', granteePrn: NAMELESS.prn });
  });

  it('loads again after it adds a grant', async () => {
    const user = userEvent.setup();
    let granted: GranteeChoice[] = [];
    const load = vi.fn(() => Promise.resolve(data({ granted })));
    const panel = await open(user, {
      load,
      put: () => {
        granted = [PROJECT];
        return done();
      },
    });
    await user.selectOptions(await screen.findByLabelText('Team or project'), PROJECT.prn);
    await grant(user);
    await screen.findByText('Grant added.');
    expect(await within(panel).findByRole('button', { name: /^Revoke / })).toBeTruthy();
    expect(load).toHaveBeenCalledTimes(2);
    expect(options()).toEqual(['Select a team or a project', 'Search']);
  });

  it('revokes only after a second step that names the grantee, and loads again', async () => {
    const user = userEvent.setup();
    let granted: GranteeChoice[] = [PROJECT];
    const load = vi.fn(() => Promise.resolve(data({ granted })));
    const remove = vi.fn<GrantActions['remove']>(() => {
      granted = [];
      return done();
    });
    await open(user, { load, remove });
    await user.click(await screen.findByRole('button', { name: /^Revoke / }));
    expect(screen.getByRole('alertdialog').textContent).toContain('Remove the grant to "Atlas (team Search)"?');
    expect(remove).not.toHaveBeenCalled();
    await user.click(inDialog('Revoke'));
    await screen.findByText(NO_GRANTS);
    await waitFor(() => {
      expect(screen.queryByRole('alertdialog')).toBeNull();
    });
    expect(toasts().textContent).toContain('Grant removed.');
    expect(Object.fromEntries(remove.mock.calls[0]![1])).toEqual({ modelId: 'm1', granteePrn: PROJECT.prn });
    expect(load).toHaveBeenCalledTimes(2);
  });

  it.each([
    ['an unknown result', () => Promise.resolve<GrantChangeState>({ ok: false, error: errorWith('degraded'), unknownResult: true })],
    ['a rejected action', () => Promise.reject(new Error('network'))],
  ])('does not say that nothing was saved after %s, and loads again', async (_label, put) => {
    const user = userEvent.setup();
    const load = vi.fn(() => Promise.resolve(data()));
    await open(user, { load, put });
    await user.selectOptions(await screen.findByLabelText('Team or project'), TEAM.prn);
    await grant(user);
    await screen.findByText(UNKNOWN);
    expect(load).toHaveBeenCalledTimes(2);
  });

  it('keeps no hidden selection when the reload shows that the node has the grant', async () => {
    const user = userEvent.setup();
    let granted: GranteeChoice[] = [];
    const put = vi.fn<GrantActions['put']>(() => {
      granted = [TEAM];
      return Promise.reject(new Error('network'));
    });
    await open(user, { load: () => Promise.resolve(data({ granted })), put });
    await user.selectOptions(await screen.findByLabelText('Team or project'), TEAM.prn);
    await grant(user);
    await screen.findByRole('button', { name: /^Revoke / });
    await workEnds();
    await grant(user);
    expect(screen.getByText('Select a team or a project.')).toBeTruthy();
    expect(put).toHaveBeenCalledTimes(1);
  });

  it('keeps the message of an unknown result when the reload leaves no choice', async () => {
    const user = userEvent.setup();
    let granted: GranteeChoice[] = [];
    const put: GrantActions['put'] = () => {
      granted = [TEAM];
      return Promise.reject(new Error('network'));
    };
    await open(user, { load: () => Promise.resolve(data({ granted, choices: [TEAM] })), put });
    await user.selectOptions(await screen.findByLabelText('Team or project'), TEAM.prn);
    await grant(user);
    await screen.findByText('There is no other team or project to grant this model to.');
    expect(screen.getByText(UNKNOWN)).toBeTruthy();
  });

  it.each([
    ['an error', () => Promise.resolve<GrantPanelData>({ ok: false, error: errorWith('degraded') })],
    ['a rejected load', () => Promise.reject(new Error('network'))],
  ])('does not show "no grants" after %s, and can try again', async (_label, first) => {
    const user = userEvent.setup();
    const load = vi.fn<GrantActions['load']>().mockImplementationOnce(first).mockResolvedValue(data());
    const panel = await open(user, { load });
    expect(await within(panel).findByRole('alert')).toBeTruthy();
    expect(screen.queryByText(NO_GRANTS)).toBeNull();
    expect(screen.queryByRole('button', { name: 'Grant' })).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Try again' }));
    await screen.findByText(NO_GRANTS);
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('does not let the answer of an old load replace a newer one', async () => {
    const user = userEvent.setup();
    const releases: ((answer: GrantPanelData) => void)[] = [];
    const load = () =>
      new Promise<GrantPanelData>((resolve) => {
        releases.push(resolve);
      });
    // StrictMode runs the effect two times, so two loads are in flight.
    render(<StrictMode>{tree(grantActions({ load }))}</StrictMode>);
    await user.click(screen.getByRole('button', { name: 'Grants (1) claude-main' }));
    expect(releases).toHaveLength(2);
    await act(async () => {
      releases[1]!(data({ granted: [PROJECT] }));
      await Promise.resolve();
      releases[0]!(data());
    });
    expect(screen.getByRole('button', { name: /^Revoke / })).toBeTruthy();
    expect(screen.queryByText(NO_GRANTS)).toBeNull();
  });

  it('can close during a load, and the next open shows only its own answer', async () => {
    const user = userEvent.setup();
    const releases: ((answer: GrantPanelData) => void)[] = [];
    const load = () =>
      new Promise<GrantPanelData>((resolve) => {
        releases.push(resolve);
      });
    render(tree(grantActions({ load })));
    await user.click(screen.getByRole('button', { name: 'Grants (1) claude-main' }));
    expect(screen.getByRole('status').textContent).toBe('Loading the grants.');
    await user.click(screen.getByRole('button', { name: 'Close' }));
    await user.click(screen.getByRole('button', { name: 'Grants (1) claude-main' }));
    await act(async () => {
      releases[1]!(data({ granted: [PROJECT] }));
      await Promise.resolve();
      releases[0]!(data());
    });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /^Revoke / })).toBeTruthy();
    });
    expect(screen.queryByText(NO_GRANTS)).toBeNull();
  });
});

describe('the block', () => {
  const view = (canManage: boolean, canGrant: boolean): ModelsView => ({
    kind: 'ok',
    canManage,
    canGrant,
    testable: false,
    keys: null,
    models: { kind: 'ok', rows: [ROW] },
    granted: null,
    available: { kind: 'ok', rows: [] },
  });

  it.each([
    [true, false, ['Disable', 'Delete']],
    [false, true, ['Grants (1)']],
    [true, true, ['Grants (1)', 'Disable', 'Delete']],
    [false, false, []],
  ])('gives the controls of canManage %s and canGrant %s', async (canManage, canGrant, names) => {
    render(zoned(await modelsBlock({ view: view(canManage, canGrant), kind: 'organization', scopePrn: SCOPE, archived: false })));
    const section = screen.getByTestId('models');
    expect(
      within(section)
        .queryAllByRole('button')
        // The sort headers of the table are not controls.
        .filter((button) => button.closest('th') === null)
        .map((button) => button.textContent),
    ).toEqual(names);
    if (!canManage) expect(section.textContent).not.toContain('keys did not load');
  });
});

const focusedElement = (): Element | null => document.activeElement;
const button = (name: string): HTMLButtonElement => screen.getByRole<HTMLButtonElement>('button', { name });
/** A browser takes the focus from a button that gets `disabled`. jsdom does not, so the test does it. */
const loseFocus = (): void => {
  (document.activeElement as HTMLElement).blur();
};
const GRANTS = 'Grants (1) claude-main';
const heading = (): HTMLElement => screen.getByRole('heading', { name: 'Grants of "claude-main"' });
const tick = () =>
  act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });

describe('the focus of the panel', () => {
  it('goes to the list after the load, and back to "Grants" on "Close"', async () => {
    const user = userEvent.setup();
    await open(user);
    const list = await screen.findByLabelText('Team or project');
    await waitFor(() => {
      expect(focusedElement()).toBe(list);
    });
    await user.click(button('Close'));
    expect(focusedElement()).toBe(button(GRANTS));
  });

  it('goes to the heading when there is no field', async () => {
    const user = userEvent.setup();
    await open(user, { load: () => Promise.resolve(data({ granted: [TEAM], choices: [TEAM] })) });
    await screen.findByText('There is no other team or project to grant this model to.');
    await waitFor(() => {
      expect(focusedElement()).toBe(heading());
    });
  });

  it('goes to the message when the load fails, and to the list after "Try again"', async () => {
    const user = userEvent.setup();
    const load = vi
      .fn<GrantActions['load']>()
      .mockResolvedValueOnce({ ok: false, error: errorWith('degraded') })
      .mockResolvedValue(data());
    const panel = await open(user, { load });
    const alert = await within(panel).findByRole('alert');
    await waitFor(() => {
      expect(focusedElement()).toBe(alert.parentElement);
    });
    await user.click(button('Try again'));
    const list = await screen.findByLabelText('Team or project');
    await waitFor(() => {
      expect(focusedElement()).toBe(list);
    });
  });

  it('comes back to "Grant" after its work', async () => {
    const user = userEvent.setup();
    let release: () => void = () => undefined;
    const put = () =>
      new Promise<GrantChangeState>((resolve) => {
        release = () => resolve({ ok: true });
      });
    await open(user, { put });
    await user.selectOptions(await screen.findByLabelText('Team or project'), TEAM.prn);
    await user.click(button('Grant'));
    loseFocus();
    release();
    await tick();
    expect(focusedElement()).toBe(button('Grant'));
  });

  it('goes to the field with an error of the server', async () => {
    const user = userEvent.setup();
    await open(user, { put: () => Promise.resolve({ ok: false, error: errorWith('invalid-input', ErrorReason.MODEL_GRANT_INVALID) }) });
    await user.selectOptions(await screen.findByLabelText('Team or project'), TEAM.prn);
    await user.click(button('Grant'));
    await waitFor(() => {
      expect(focusedElement()).toBe(screen.getByLabelText('Team or project'));
    });
  });

  it('goes to the result message after a revoke', async () => {
    const user = userEvent.setup();
    let granted: GranteeChoice[] = [PROJECT];
    await open(user, {
      load: () => Promise.resolve(data({ granted })),
      remove: () => {
        granted = [];
        return done();
      },
    });
    await user.click(await screen.findByRole('button', { name: `Revoke ${PROJECT.label}` }));
    await user.click(inDialog('Revoke'));
    await screen.findByText('Grant removed.');
    await waitFor(() => {
      expect(focusedElement()).toBe(screen.getByTestId('grant-result'));
    });
  });

  it('stays where the person put it while the panel loaded', async () => {
    const user = userEvent.setup();
    let release: () => void = () => undefined;
    await open(user, {
      load: () =>
        new Promise<GrantPanelData>((resolve) => {
          release = () => resolve(data());
        }),
    });
    act(() => {
      button('Close').focus();
    });
    release();
    await tick();
    expect(focusedElement()).toBe(button('Close'));
  });
});

describe('a refused revoke', () => {
  it('stays in the dialog, and shows no toast', async () => {
    const user = userEvent.setup();
    await open(user, { load: () => Promise.resolve(data({ granted: [PROJECT] })), remove: () => Promise.resolve({ ok: false, error: errorWith('degraded') }) });
    await user.click(await screen.findByRole('button', { name: `Revoke ${PROJECT.label}` }));
    await user.click(inDialog('Revoke'));
    expect(await within(screen.getByRole('alertdialog')).findByRole('alert')).toBeTruthy();
    expect(toasts().textContent).toBe('');
  });
});

describe('the name of "Revoke"', () => {
  it('starts with the visible text and ends with the grantee', async () => {
    const user = userEvent.setup();
    await open(user, { load: () => Promise.resolve(data({ granted: [TEAM, PROJECT] })) });
    expect((await screen.findByRole('button', { name: `Revoke ${TEAM.label}` })).textContent).toBe('Revoke');
    expect(button(`Revoke ${PROJECT.label}`).textContent).toBe('Revoke');
  });
});

describe('"Close" during a write of a model', () => {
  it('puts the focus on "Grants" at once', async () => {
    const user = userEvent.setup();
    // The write ends at the end of the test: React holds back each later transition until then.
    let end: () => void = () => undefined;
    const setState = () => new Promise<null>((resolve) => (end = () => resolve(null)));
    render(zoned(<ModelPanel scopePrn={SCOPE} rows={[ROW]} keys={[]} canHaveGrants actions={{ ...MODEL_ACTIONS, setState }} grants={grantActions()} />));
    await user.click(button(GRANTS));
    await screen.findByLabelText('Team or project');
    await user.click(button('Disable claude-main'));
    loseFocus();

    await user.click(button('Close'));

    const focused = focusedElement();
    await act(async () => {
      end();
      await Promise.resolve();
    });
    expect(focused).toBe(button(GRANTS));
    expect(focusedElement()).toBe(button(GRANTS));
  });
});

describe('an old server error of the grant form', () => {
  it.each([
    ['a refusal at a field', { ok: false, error: errorWith('invalid-input', ErrorReason.MODEL_GRANT_INVALID) } as const, FORM_REASON_COPY[ErrorReason.MODEL_GRANT_INVALID]!],
    ['an unknown result', { ok: false, error: errorWith('generic'), unknownResult: true } as const, 'No answer came back. The change can be saved or not. Reload the page and check the result.'],
  ])('goes away when a local check stops the next "Grant": %s', async (_label, answer, text) => {
    const user = userEvent.setup();
    const put = vi.fn(() => Promise.resolve<GrantChangeState>(answer));
    await open(user, { load: () => Promise.resolve(data({ complete: false })), put });
    await screen.findByText(INCOMPLETE);
    await user.type(screen.getByLabelText('PRN'), NAMELESS.prn);
    await grant(user);
    await screen.findByText(text);
    await waitFor(() => {
      expect(screen.getByLabelText<HTMLInputElement>('PRN').disabled).toBe(false);
    });

    await user.clear(screen.getByLabelText('PRN'));
    await grant(user);

    expect(screen.queryByText(text)).toBeNull();
    expect(screen.getByText('Select a team or a project, or enter a PRN.')).toBeTruthy();
    expect(put).toHaveBeenCalledTimes(1);
  });
});

describe('the place of the grants panel', () => {
  it('is after the buttons of its row in the DOM', async () => {
    const user = userEvent.setup();
    const panel = await open(user);
    for (const name of [GRANTS, 'Disable claude-main', 'Delete claude-main']) {
      expect(button(name).compareDocumentPosition(panel) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    }
  });
});

describe('the fields of the grant form during a save', () => {
  it('are locked, and keep their values after a refusal', async () => {
    const user = userEvent.setup();
    let release: (state: GrantChangeState) => void = () => undefined;
    const put = () =>
      new Promise<GrantChangeState>((resolve) => {
        release = resolve;
      });
    await open(user, { load: () => Promise.resolve(data({ complete: false })), put });
    await screen.findByText(INCOMPLETE);
    await user.type(screen.getByLabelText('PRN'), NAMELESS.prn);
    await grant(user);
    const prn = screen.getByLabelText<HTMLInputElement>('PRN');
    const list = screen.getByLabelText<HTMLSelectElement>('Team or project');
    expect(prn.disabled).toBe(true);
    expect(list.disabled).toBe(true);
    await act(async () => {
      release({ ok: false, error: errorWith('invalid-input', ErrorReason.MODEL_GRANT_INVALID) });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    await waitFor(() => {
      expect(prn.disabled).toBe(false);
    });
    expect(list.disabled).toBe(false);
    expect(prn.value).toBe(NAMELESS.prn);
  });
});

describe('the open panel in a table that changes', () => {
  const OTHER: ModelRowView = { ...ROW, id: 'm2', name: 'gpt-main', provider: 'openai' };
  const ANTHROPIC_GROUP = 'Provider: Anthropic (1)';

  /** Opens the panel of `claude-main` and waits until it has the focus. */
  async function openInTable(user: User, wrap: (node: ReactNode) => ReactNode = (node) => node) {
    const load = vi.fn<GrantActions['load']>(() => Promise.resolve(data()));
    // `claude-main` is second, so a sort by name moves its record.
    render(wrap(zoned(<ModelPanel scopePrn={SCOPE} rows={[OTHER, ROW]} keys={[]} canHaveGrants actions={MODEL_ACTIONS} grants={grantActions({ load })} />)));
    await user.click(button(GRANTS));
    await focusOnList();
    return load;
  }

  const list = (): HTMLSelectElement => screen.getByLabelText<HTMLSelectElement>('Team or project');
  const focusOnList = () =>
    waitFor(() => {
      expect(focusedElement()).toBe(list());
    });

  it('stays mounted after a sort', async () => {
    const user = userEvent.setup();
    const load = await openInTable(user);
    await user.selectOptions(list(), TEAM.prn);
    const before = list();

    await user.click(button('Name'));

    expect(screen.getAllByRole('rowheader').map((cell) => cell.textContent)).toEqual(['claude-main', 'gpt-main']);
    expect(list()).toBe(before);
    expect(list().value).toBe(TEAM.prn);
    expect(load).toHaveBeenCalledTimes(1);
  });

  it('leaves the focus on the group control, and "Close" goes to the "Grants" button in the document', async () => {
    const user = userEvent.setup();
    const load = await openInTable(user);
    const group = screen.getByLabelText('Group models by');

    await user.selectOptions(group, 'Provider');
    await waitFor(() => {
      expect(load).toHaveBeenCalledTimes(2);
    });
    await screen.findByLabelText('Team or project');
    await tick();
    expect(focusedElement()).toBe(group);

    await user.click(button('Close'));
    expect(focusedElement()).toBe(button(GRANTS));
    expect(button(GRANTS).isConnected).toBe(true);
  });

  it('comes back after its group closes and opens', async () => {
    const user = userEvent.setup();
    const load = await openInTable(user);
    await user.selectOptions(screen.getByLabelText('Group models by'), 'Provider');
    await screen.findByLabelText('Team or project');

    await user.click(button(ANTHROPIC_GROUP));
    expect(screen.queryByRole('region', { name: 'Grants of "claude-main"' })).toBeNull();
    await user.click(button(ANTHROPIC_GROUP));
    await screen.findByLabelText('Team or project');
    await tick();

    expect(load).toHaveBeenCalledTimes(3);
    expect(focusedElement()).toBe(button(ANTHROPIC_GROUP));
    await user.click(button('Close'));
    expect(focusedElement()).toBe(button(GRANTS));
    expect(button(GRANTS).isConnected).toBe(true);
  });

  it('gives the focus to the "Grants" button of the model whose panel is open after a change of model', async () => {
    const user = userEvent.setup();
    await openInTable(user);
    const otherButton = 'Grants (1) gpt-main';

    await user.click(button(otherButton));

    expect(screen.queryByRole('region', { name: 'Grants of "claude-main"' })).toBeNull();
    expect(screen.getByRole('region', { name: 'Grants of "gpt-main"' })).toBeDefined();
    await focusOnList();
    await user.click(button('Close'));
    expect(focusedElement()).toBe(button(otherButton));
    expect(button(otherButton).isConnected).toBe(true);
  });

  it('takes the focus in StrictMode after the click', async () => {
    const user = userEvent.setup();
    const load = await openInTable(user, (node) => <StrictMode>{node}</StrictMode>);
    expect(load).toHaveBeenCalledTimes(2);
    expect(focusedElement()).toBe(list());
  });
});
