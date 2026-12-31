// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// Each form and row control of this console that shows a refusal outside a dialog (SMA-1113). The check
// reads the control at the FIRST moment that the refusal shows: at that moment it must take a press.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { ToastProvider } from '@paigasus/ui';
import type { PaigasusError } from '@paigasus/sdk/errors/types';
import { GrantPanel } from '../../app/_components/grant-panel';
import { KeyPanel } from '../../app/_components/key-panel';
import { ModelPanel } from '../../app/_components/model-panel';
import { ServiceAccountFrame } from '../../app/_components/service-account-frame';
import { ServiceAccountSection } from '../../app/_components/service-account-section';
import type { KeyRow, ModelRowView } from '../../app/(console)/models/view';
import type { SectionOk } from '../../app/(console)/service-accounts/view';
import { readAtFirstShow } from '../support/first-show';

vi.mock('next/link', () => ({
  default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a>,
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs/o' }));

/** Ends the held calls. An action that never ends keeps each later transition of the file pending. */
let release: () => void = () => undefined;

const endHeldCalls = () =>
  act(async () => {
    release();
    await Promise.resolve();
  });

afterEach(async () => {
  await endHeldCalls();
  cleanup();
});

const ERROR: PaigasusError = {
  presentation: 'degraded',
  domain: null,
  reason: null,
  rawReason: null,
  rawDomain: null,
  message: 'IAM text that must never show',
  correlationId: 'corr-form',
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

const none = () => Promise.resolve(null);

const takesNoPress = (element: HTMLElement): boolean => (element as HTMLButtonElement).disabled || element.getAttribute('aria-disabled') === 'true';

/** Runs `press`, and checks the button `name` at the first moment of the refusal. */
async function checkRefusal(name: string, press: () => Promise<void> | void): Promise<void> {
  const atFirstShow = readAtFirstShow('form-error', () => takesNoPress(screen.getByRole('button', { name, hidden: true })));
  await press();
  await waitFor(() => {
    expect(atFirstShow()).toBeDefined();
  });
  expect(atFirstShow()).toBe(false);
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

const ACCOUNT = { prn: 'prn:pgs:iam:::principal/sa', id: 'sa', name: 'ci-bot', created: 0, active: true };

const VIEW: SectionOk = {
  kind: 'ok',
  ownerPrn: ORG,
  readOnly: null,
  rows: [ACCOUNT],
  page: { offset: 0, nextOffset: null },
  canCreate: true,
  selected: {
    kind: 'ok',
    account: ACCOUNT,
    modelCalls: 'no',
    keys: { kind: 'ok', rows: [], page: { offset: 0, nextOffset: null } },
    controls: { allow: true, issue: true, revoke: true, archive: true },
    tools: { kind: 'none' },
  },
  sa: 'sa',
  saOffset: 0,
  keyOffset: 0,
};

function section(fails: Fails) {
  const actions = { create: fails as never, allow: fails, issue: fails as never, revoke: none, archive: none, tools: { save: none, inherit: none } };
  if (fails === REFUSED[0][1]) actions.create = (() => Promise.resolve({ kind: 'failed', error: ERROR })) as never;
  return zoned(
    <ServiceAccountFrame path="/gateway/orgs/o" saOffset={0}>
      <ServiceAccountSection ownerKind="organization" path="/gateway/orgs/o" view={VIEW} actions={actions} />
    </ServiceAccountFrame>,
  );
}

/** An action that refuses one time. The second call waits until `release`. */
function refusesThenWaits(): Fails {
  let calls = 0;
  const refusal = { ok: false as const, error: ERROR };
  return () => {
    calls += 1;
    if (calls === 1) return Promise.resolve(refusal);
    return new Promise((resolve) => {
      release = () => resolve(refusal);
    });
  };
}

/**
 * Runs the action two times. The old refusal must go when the second try starts. Else the same answer
 * changes nothing on the screen, and a screen reader says nothing.
 */
async function checkSecondTry(press: () => Promise<void>): Promise<void> {
  await press();
  await screen.findByTestId('form-error');
  await press();
  expect(screen.queryByTestId('form-error')).toBeNull();
  await endHeldCalls();
  await screen.findByTestId('form-error');
}

describe('a second try of a form or a row control', () => {
  it.each(['Disable local', 'Disable claude-main'])('of "%s" clears the old refusal at once', async (name) => {
    const user = userEvent.setup();
    const fails = refusesThenWaits();
    render(
      zoned(
        name === 'Disable local' ? (
          <KeyPanel scopePrn={ORG} rows={[KEY]} showUsedBy testable={false} actions={{ add: none, replace: none, setState: fails, remove: none }} />
        ) : (
          <ModelPanel scopePrn={ORG} rows={[MODEL]} keys={[]} canHaveGrants actions={{ add: none, edit: none, setState: fails, remove: none }} />
        ),
      ),
    );
    await checkSecondTry(() => user.click(screen.getByRole('button', { name })));
  });

  it('of "Grant" on a model clears the old refusal at once', async () => {
    const user = userEvent.setup();
    const load = () => Promise.resolve({ ok: true as const, granted: [], choices: [{ prn: 'prn:team', label: 'Search', kind: 'team' as const }], complete: true });
    render(zoned(<GrantPanel scopePrn={ORG} modelId="m1" modelName="claude-main" actions={{ load, put: refusesThenWaits(), remove: none }} onClose={() => undefined} takeFocus={() => true} />));
    await user.selectOptions(await screen.findByLabelText('Team or project'), 'prn:team');
    await checkSecondTry(() => user.click(screen.getByRole('button', { name: 'Grant' })));
  });

  it.each(['Allow model calls', 'Issue key'])('of "%s" clears the old refusal at once', async (name) => {
    const user = userEvent.setup();
    render(section(refusesThenWaits()));
    await checkSecondTry(() => user.click(screen.getByRole('button', { name })));
  });
});

describe.each(REFUSED)('a form or a row control after %s', (_label, fails) => {
  it('of "Disable" on a vendor key takes a press when the refusal shows', async () => {
    const user = userEvent.setup();
    render(zoned(<KeyPanel scopePrn={ORG} rows={[KEY]} showUsedBy testable={false} actions={{ add: none, replace: none, setState: fails, remove: none }} />));
    await checkRefusal('Disable local', () => user.click(screen.getByRole('button', { name: 'Disable local' })));
  });

  it('of "Disable" on a model takes a press when the refusal shows', async () => {
    const user = userEvent.setup();
    render(zoned(<ModelPanel scopePrn={ORG} rows={[MODEL]} keys={[]} canHaveGrants actions={{ add: none, edit: none, setState: fails, remove: none }} />));
    await checkRefusal('Disable claude-main', () => user.click(screen.getByRole('button', { name: 'Disable claude-main' })));
  });

  it('of "Grant" on a model takes a press when the refusal shows', async () => {
    const user = userEvent.setup();
    const load = () => Promise.resolve({ ok: true as const, granted: [], choices: [{ prn: 'prn:team', label: 'Search', kind: 'team' as const }], complete: true });
    render(zoned(<GrantPanel scopePrn={ORG} modelId="m1" modelName="claude-main" actions={{ load, put: fails, remove: none }} onClose={() => undefined} takeFocus={() => true} />));
    await user.selectOptions(await screen.findByLabelText('Team or project'), 'prn:team');
    await checkRefusal('Grant', () => user.click(screen.getByRole('button', { name: 'Grant' })));
  });

  it('of "Allow model calls" takes a press when the refusal shows', async () => {
    const user = userEvent.setup();
    render(section(fails));
    await checkRefusal('Allow model calls', () => user.click(screen.getByRole('button', { name: 'Allow model calls' })));
  });

  it('of "Create service account" takes a press when the refusal shows', async () => {
    const user = userEvent.setup();
    render(section(fails));
    await user.click(screen.getByRole('button', { name: 'Create service account' }));
    await user.type(within(screen.getByRole('dialog')).getByLabelText('Name'), 'ci-bot');
    await checkRefusal('Create service account', () => {
      fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Create' }));
    });
  });

  it('of "Issue key" takes a press when the refusal shows', async () => {
    const user = userEvent.setup();
    render(section(fails));
    await checkRefusal('Issue key', () => user.click(screen.getByRole('button', { name: 'Issue key' })));
  });
});
