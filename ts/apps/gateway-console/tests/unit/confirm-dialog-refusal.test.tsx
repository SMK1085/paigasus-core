// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// Each confirm dialog of this console shows a refusal in the commit that ends the pending state
// (SMA-1113). The check reads the dialog at the FIRST moment that the refusal shows: at that moment
// "Cancel" must be enabled, so the dialog takes Escape.
import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { ToastProvider } from '@paigasus/ui';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { GrantPanel } from '../../app/_components/grant-panel';
import { KeyPanel } from '../../app/_components/key-panel';
import { ModelPanel } from '../../app/_components/model-panel';
import { PeopleModelAccessSection } from '../../app/_components/people-model-access-section';
import { ServiceAccountFrame } from '../../app/_components/service-account-frame';
import { ServiceAccountSection } from '../../app/_components/service-account-section';
import type { KeyRow, ModelRowView } from '../../app/(console)/models/view';
import type { SectionOk } from '../../app/(console)/service-accounts/view';
import { readAtFirstShow } from '../support/first-show';

vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a>,
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs/o' }));
vi.mock('../../app/(console)/people-model-access/actions', () => ({ grantModelAccessAction: vi.fn(), revokeModelAccessAction: vi.fn() }));

afterEach(async () => {
  // Also after a failed case, so the next case starts with no pending transition.
  await act(async () => {
    release();
    await Promise.resolve();
  });
  cleanup();
});

const ERROR: PaigasusError = {
  presentation: 'degraded',
  domain: null,
  reason: null,
  rawReason: null,
  rawDomain: null,
  message: 'IAM text that must never show',
  correlationId: 'corr-dialog',
  requestId: null,
  retryable: false,
  metadata: {},
  transport: { kind: 'grpc', code: 13, codeName: 'Internal' },
};

const ORG = 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000000a';

/** The two ways an action can fail. */
const REFUSED = [
  ['a refusal', () => Promise.resolve({ ok: false as const, error: ERROR })],
  ['a rejected action', () => Promise.reject(new Error('network'))],
] as const;

type Fails = (typeof REFUSED)[number][1];

const zoned = (node: ReactNode) => (
  <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
    <ToastProvider>{node}</ToastProvider>
  </ZoneProvider>
);

const dialog = (): HTMLElement => screen.getByRole('alertdialog');

/** Presses `confirm` in the open dialog and checks the dialog at the first moment of the refusal. */
async function checkRefusal(user: ReturnType<typeof userEvent.setup>, confirm: string): Promise<void> {
  const atFirstShow = readAtFirstShow(
    'form-error',
    () => within(dialog()).getByRole<HTMLButtonElement>('button', { name: 'Cancel' }).disabled,
    () => screen.queryByRole('alertdialog'),
  );
  await user.click(within(dialog()).getByRole('button', { name: confirm }));
  await waitFor(() => {
    expect(atFirstShow()).toBeDefined();
  });
  expect(atFirstShow()).toBe(false);
}

const REFUSAL = { ok: false as const, error: ERROR };

/** Ends the held calls. An action that never ends keeps each later transition of the file pending. */
let release: () => void = () => undefined;

/** An action that refuses one time. The second call waits until `release`. */
function refusesThenWaits() {
  let calls = 0;
  return (): Promise<typeof REFUSAL> => {
    calls += 1;
    if (calls === 1) return Promise.resolve(REFUSAL);
    return new Promise((resolve) => {
      release = () => resolve(REFUSAL);
    });
  };
}

/**
 * Presses `confirm` two times. The old refusal must go when the second try starts. Else the same answer
 * changes nothing on the screen, and a screen reader says nothing.
 */
async function checkSecondTry(user: ReturnType<typeof userEvent.setup>, confirm: string): Promise<void> {
  await user.click(within(dialog()).getByRole('button', { name: confirm }));
  await within(dialog()).findByTestId('form-error');
  await user.click(within(dialog()).getByRole('button', { name: confirm }));
  expect(within(dialog()).queryByTestId('form-error')).toBeNull();
  await act(async () => {
    release();
    await Promise.resolve();
  });
  await within(dialog()).findByTestId('form-error');
}

const KEY: KeyRow = { id: 'key-1', name: 'local', provider: 'openai-compatible', baseUrl: null, hint: 'x4Qz', active: true, generation: '1', usedBy: [] };

const MODEL: ModelRowView = {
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

const none = () => Promise.resolve(null);

const PEOPLE_VIEW = {
  kind: 'ok' as const,
  orgPrn: ORG,
  readOnly: false,
  holders: [{ grantId: 'grant-1', principalPrn: 'prn:person', member: true }],
  candidates: [],
  flags: { canGrant: true, canRevoke: true, grantsTruncated: false, membersTruncated: false },
};

/** The section of one service account with one key. `action` is its "Revoke" and its "Archive". */
function renderAccount(action: () => Promise<typeof REFUSAL>): void {
  const account = { prn: 'prn:pgs:iam:::principal/sa', id: 'sa', name: 'ci-bot', created: 0, active: true };
  const view: SectionOk = {
    kind: 'ok',
    ownerPrn: ORG,
    readOnly: null,
    rows: [account],
    page: { offset: 0, nextOffset: null },
    canCreate: true,
    selected: {
      kind: 'ok',
      account,
      modelCalls: 'no',
      keys: {
        kind: 'ok',
        rows: [{ id: 'key-1', prefix: 'pgs_unit_old', status: 'active', created: 0, expires: null, lastUsed: null, otherScope: null, scopePrn: ORG, tools: false }],
        page: { offset: 0, nextOffset: null },
      },
      controls: { allow: true, issue: true, revoke: true, archive: true },
      tools: { kind: 'none' },
    },
    sa: 'sa',
    saOffset: 0,
    keyOffset: 0,
  };
  const actions = { create: none, allow: none, issue: none, revoke: action, archive: action, tools: { save: none, inherit: none } };
  render(
    zoned(
      <ServiceAccountFrame path="/gateway/orgs/o" saOffset={0}>
        <ServiceAccountSection ownerKind="organization" path="/gateway/orgs/o" view={view} actions={actions} />
      </ServiceAccountFrame>,
    ),
  );
}

describe.each(REFUSED)('a confirm dialog after %s', (_label, fail: Fails) => {
  it('of "Delete" on a vendor key is enabled when the refusal shows', async () => {
    const user = userEvent.setup();
    render(zoned(<KeyPanel scopePrn={ORG} rows={[KEY]} showUsedBy testable={false} actions={{ add: none, replace: none, setState: none, remove: fail }} />));
    await user.click(screen.getByRole('button', { name: 'Delete local' }));
    await checkRefusal(user, 'Delete');
  });

  it('of "Delete" on a model is enabled when the refusal shows', async () => {
    const user = userEvent.setup();
    render(zoned(<ModelPanel scopePrn={ORG} rows={[MODEL]} keys={[]} canHaveGrants actions={{ add: none, edit: none, setState: none, remove: fail }} />));
    await user.click(screen.getByRole('button', { name: 'Delete claude-main' }));
    await checkRefusal(user, 'Delete');
  });

  it('of "Revoke" on a model grant is enabled when the refusal shows', async () => {
    const user = userEvent.setup();
    const load = () => Promise.resolve({ ok: true as const, granted: [{ prn: 'prn:team', label: 'Search', kind: 'team' as const }], choices: [], complete: true });
    render(zoned(<GrantPanel scopePrn={ORG} modelId="m1" modelName="claude-main" actions={{ load, put: none, remove: fail }} onClose={() => undefined} takeFocus={() => true} />));
    await user.click(await screen.findByRole('button', { name: 'Revoke Search' }));
    await checkRefusal(user, 'Revoke');
  });

  it('of "Revoke" on the model access of a person is enabled when the refusal shows', async () => {
    const user = userEvent.setup();
    render(zoned(<PeopleModelAccessSection view={PEOPLE_VIEW} actions={{ grant: none, revoke: fail }} />));
    await user.click(screen.getByRole('button', { name: 'Revoke prn:person' }));
    await checkRefusal(user, 'Revoke');
  });

  it.each(['Revoke', 'Archive'])('of "%s" for a service account is enabled when the refusal shows', async (control) => {
    const user = userEvent.setup();
    renderAccount(fail);
    await user.click(within(screen.getByTestId('sa-panel')).getByRole('button', { name: control }));
    await checkRefusal(user, control);
  });
});

describe('a second try in a confirm dialog', () => {
  it('of "Delete" on a vendor key clears the old refusal at once', async () => {
    const user = userEvent.setup();
    render(zoned(<KeyPanel scopePrn={ORG} rows={[KEY]} showUsedBy testable={false} actions={{ add: none, replace: none, setState: none, remove: refusesThenWaits() }} />));
    await user.click(screen.getByRole('button', { name: 'Delete local' }));
    await checkSecondTry(user, 'Delete');
  });

  it('of "Delete" on a model clears the old refusal at once', async () => {
    const user = userEvent.setup();
    render(zoned(<ModelPanel scopePrn={ORG} rows={[MODEL]} keys={[]} canHaveGrants actions={{ add: none, edit: none, setState: none, remove: refusesThenWaits() }} />));
    await user.click(screen.getByRole('button', { name: 'Delete claude-main' }));
    await checkSecondTry(user, 'Delete');
  });

  it('of "Revoke" on a model grant clears the old refusal at once', async () => {
    const user = userEvent.setup();
    const load = () => Promise.resolve({ ok: true as const, granted: [{ prn: 'prn:team', label: 'Search', kind: 'team' as const }], choices: [], complete: true });
    render(zoned(<GrantPanel scopePrn={ORG} modelId="m1" modelName="claude-main" actions={{ load, put: none, remove: refusesThenWaits() }} onClose={() => undefined} takeFocus={() => true} />));
    await user.click(await screen.findByRole('button', { name: 'Revoke Search' }));
    await checkSecondTry(user, 'Revoke');
  });
});

describe('a second try in the other confirm dialogs', () => {
  it.each(['Revoke', 'Archive'])('of "%s" for a service account clears the old refusal at once', async (control) => {
    const user = userEvent.setup();
    renderAccount(refusesThenWaits());
    await user.click(within(screen.getByTestId('sa-panel')).getByRole('button', { name: control }));
    await checkSecondTry(user, control);
  });

  it('of "Revoke" on the model access of a person clears the old refusal at once', async () => {
    const user = userEvent.setup();
    render(zoned(<PeopleModelAccessSection view={PEOPLE_VIEW} actions={{ grant: none, revoke: refusesThenWaits() }} />));
    await user.click(screen.getByRole('button', { name: 'Revoke prn:person' }));
    await checkSecondTry(user, 'Revoke');
  });
});
