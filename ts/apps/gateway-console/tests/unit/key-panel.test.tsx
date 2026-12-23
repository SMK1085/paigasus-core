// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The vendor key controls of the Models tab (SMA-1019 spec § 5.3): real forms and real transitions,
// with scripted actions.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { StrictMode, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { ErrorReason, type PaigasusError, type Presentation } from '@paigasus/sdk/errors/types';
import { FORM_REASON_COPY } from '../../app/_components/error-copy';
import { KeyForm } from '../../app/_components/key-form';
import { KeyPanel, type KeyActions } from '../../app/_components/key-panel';
import { modelsBlock } from '../../app/(console)/models/block';
import { KEY_TEST_COPY, type KeyTestOutcome, type KeyTestState } from '../../app/(console)/models/key-test';
import type { KeyRow, KeySaveState, ModelsView } from '../../app/(console)/models/view';

vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs/o/models' }));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const SCOPE = 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000000a';
const SECRET = 'sk-LEAKMARK-123456';

const ROW: KeyRow = {
  id: '0190a1f0-0000-7000-8000-000000000001',
  name: 'local',
  provider: 'openai-compatible',
  baseUrl: 'https://llm.example.test/',
  hint: 'x4Qz',
  active: true,
  generation: '1',
  usedBy: [],
};

function errorWith(presentation: Presentation, reason: ErrorReason | null = null, metadata: Record<string, string> = {}): PaigasusError {
  return {
    presentation,
    domain: null,
    reason,
    rawReason: null,
    rawDomain: null,
    message: 'IAM text that must never show',
    correlationId: 'corr-key',
    requestId: null,
    retryable: false,
    metadata,
    transport: { kind: 'grpc', code: 3, codeName: 'InvalidArgument' },
  };
}

const saved = (): Promise<KeySaveState> => Promise.resolve({ ok: true, keyId: ROW.id, active: true });

function actions(over: Partial<KeyActions> = {}): KeyActions {
  return { add: saved, replace: saved, setState: () => Promise.resolve({ ok: true }), remove: () => Promise.resolve({ ok: true }), ...over };
}

const zoned = (node: ReactNode) => (
  <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
    {node}
  </ZoneProvider>
);

const panelNode = (over: Partial<KeyActions>, rows: readonly KeyRow[], testable: boolean) => zoned(<KeyPanel scopePrn={SCOPE} rows={rows} showUsedBy testable={testable} actions={actions(over)} />);

const panel = (over: Partial<KeyActions> = {}, rows: readonly KeyRow[] = [ROW], testable = false) => render(panelNode(over, rows, testable));

const secretField = (): HTMLInputElement => screen.getByLabelText<HTMLInputElement>('Key');
const field = (label: string): HTMLInputElement => screen.getByLabelText<HTMLInputElement>(label);

async function openAdd(user: ReturnType<typeof userEvent.setup>): Promise<HTMLElement> {
  await user.click(screen.getByRole('button', { name: 'Add a key' }));
  return screen.getByRole('form', { name: 'Add a key' });
}

async function fillAdd(user: ReturnType<typeof userEvent.setup>): Promise<HTMLElement> {
  const form = await openAdd(user);
  await user.type(field('Name'), 'openai-main');
  await user.selectOptions(screen.getByLabelText('Provider'), 'openai');
  await user.type(field('Base URL'), 'https://llm.example.test');
  await user.type(secretField(), SECRET);
  return form;
}

describe('the server render', () => {
  it('has no key field and no submit control', () => {
    const html = renderToStaticMarkup(<KeyForm scopePrn={SCOPE} target={null} busy={false} failure={null} onSubmit={() => undefined} onCancel={() => undefined} />);
    expect(html).toContain('<form');
    expect(html).not.toContain('type="password"');
    expect(html).not.toContain('name="secret"');
    expect(html).not.toContain('type="submit"');
  });

  it('has no control in the panel', () => {
    const html = renderToStaticMarkup(<KeyPanel scopePrn={SCOPE} rows={[ROW]} showUsedBy testable actions={actions()} />);
    expect(html).toContain('local');
    expect(html).not.toContain('<button');
    expect(html).not.toContain('name="secret"');
  });
});

describe('the key field', () => {
  it('is a password field that the browser does not fill', async () => {
    const user = userEvent.setup();
    panel();
    await openAdd(user);
    expect(secretField().type).toBe('password');
    expect(secretField().getAttribute('autocomplete')).toBe('off');
    expect(secretField().required).toBe(true);
    expect(secretField().value).toBe('');
  });

  it('sends the fields, and closes the form after a save', async () => {
    const user = userEvent.setup();
    const sent: Record<string, FormDataEntryValue>[] = [];
    panel({
      add: (_previous, form) => {
        sent.push(Object.fromEntries(form));
        return saved();
      },
    });
    await fillAdd(user);
    await user.click(screen.getByRole('button', { name: 'Save' }));
    await screen.findByText('Key saved.');
    expect(sent).toEqual([{ scopePrn: SCOPE, name: 'openai-main', provider: 'openai', baseUrl: 'https://llm.example.test', secret: SECRET }]);
    expect(screen.queryByRole('form', { name: 'Add a key' })).toBeNull();
    expect(document.body.innerHTML).not.toContain('LEAKMARK');
  });

  it('is empty after an error, and the other fields keep their values', async () => {
    const user = userEvent.setup();
    panel({ add: () => Promise.resolve({ ok: false, error: errorWith('invalid-input', ErrorReason.MODEL_BASE_URL_INVALID, { field: 'base_url' }) }) });
    await fillAdd(user);
    await user.click(screen.getByRole('button', { name: 'Save' }));
    await screen.findByText(FORM_REASON_COPY[ErrorReason.MODEL_BASE_URL_INVALID]!);
    expect(secretField().value).toBe('');
    expect(field('Name').value).toBe('openai-main');
    expect(field('Base URL').value).toBe('https://llm.example.test');
    expect(screen.getByLabelText<HTMLSelectElement>('Provider').value).toBe('openai');
    // The text is at its field.
    expect(field('Base URL').getAttribute('aria-invalid')).toBe('true');
    expect(field('Name').getAttribute('aria-invalid')).toBeNull();
    expect(document.body.textContent).not.toContain('IAM text');
  });

  it('is empty after a rejected action, and the page does not say that nothing was saved', async () => {
    const user = userEvent.setup();
    panel({ add: () => Promise.reject(new Error('network')) });
    await fillAdd(user);
    await user.click(screen.getByRole('button', { name: 'Save' }));
    await screen.findByText('No answer came back. The change can be saved or not. Reload the page and check the result.');
    expect(secretField().value).toBe('');
    expect(field('Name').value).toBe('openai-main');
  });

  it('shows the same text for an unknown result of the write', async () => {
    const user = userEvent.setup();
    panel({ add: () => Promise.resolve({ ok: false, error: errorWith('degraded'), unknownResult: true }) });
    await fillAdd(user);
    await user.click(screen.getByRole('button', { name: 'Save' }));
    await screen.findByText('No answer came back. The change can be saved or not. Reload the page and check the result.');
  });
});

describe('the base URL', () => {
  it('is required for an OpenAI-compatible key only', async () => {
    const user = userEvent.setup();
    panel();
    await openAdd(user);
    for (const [value, required] of [
      ['anthropic', false],
      ['openai', false],
      ['openai-compatible', true],
    ] as const) {
      await user.selectOptions(screen.getByLabelText('Provider'), value);
      expect(field('Base URL').required).toBe(required);
    }
    expect(screen.getByRole('form', { name: 'Add a key' }).textContent).toContain('only https and public addresses');
  });
});

describe('a second submit during a save', () => {
  it('does nothing', async () => {
    const user = userEvent.setup();
    let release: (state: KeySaveState) => void = () => undefined;
    const add = vi.fn(
      () =>
        new Promise<KeySaveState>((resolve) => {
          release = resolve;
        }),
    );
    panel({ add });
    const form = await fillAdd(user);
    // Two submits before React renders again, then one after it. fireEvent skips the field checks.
    act(() => {
      fireEvent.submit(form);
      fireEvent.submit(form);
    });
    fireEvent.submit(form);
    expect(add).toHaveBeenCalledTimes(1);
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Save' }).disabled).toBe(true);
    await act(() => {
      release({ ok: true, keyId: ROW.id, active: true });
      return Promise.resolve();
    });
    await screen.findByText('Key saved.');
    expect(add).toHaveBeenCalledTimes(1);
  });
});

describe('replace', () => {
  it('has the stored name, provider and base URL, and an empty key', async () => {
    const user = userEvent.setup();
    const sent: Record<string, FormDataEntryValue>[] = [];
    panel({
      replace: (_previous, form) => {
        sent.push(Object.fromEntries(form));
        return saved();
      },
    });
    await user.click(screen.getByRole('button', { name: 'Replace key' }));
    expect(secretField().value).toBe('');
    expect(screen.getByLabelText<HTMLSelectElement>('Provider').value).toBe('openai-compatible');
    expect(field('Base URL').value).toBe('https://llm.example.test/');
    expect(screen.queryByLabelText('Name')).toBeNull();
    await user.type(secretField(), SECRET);
    await user.click(screen.getByRole('button', { name: 'Save' }));
    await screen.findByText('Key saved.');
    expect(sent).toEqual([{ scopePrn: SCOPE, keyId: ROW.id, name: 'local', provider: 'openai-compatible', baseUrl: 'https://llm.example.test/', secret: SECRET }]);
  });
});

describe('the row controls', () => {
  it.each([
    [true, 'Disable', 'disabled', 'Key disabled.'],
    [false, 'Enable', 'active', 'Key enabled.'],
  ])('change the state (active %s)', async (active, label, state, message) => {
    const user = userEvent.setup();
    const sent: Record<string, FormDataEntryValue>[] = [];
    panel(
      {
        setState: (_previous, form) => {
          sent.push(Object.fromEntries(form));
          return Promise.resolve({ ok: true });
        },
      },
      [{ ...ROW, active }],
    );
    await user.click(screen.getByRole('button', { name: label }));
    await screen.findByText(message);
    expect(sent).toEqual([{ scopePrn: SCOPE, keyId: ROW.id, state }]);
  });

  it('say that someone changed the key when IAM refused the state change twice', async () => {
    const user = userEvent.setup();
    panel({ setState: () => Promise.resolve({ ok: false, error: errorWith('invalid-input', ErrorReason.MODEL_BASE_URL_INVALID, { field: 'base_url' }), changedElsewhere: true }) });
    await user.click(screen.getByRole('button', { name: 'Disable' }));
    await screen.findByText('Someone changed this key at the same time. Try again.');
    expect(document.body.textContent).not.toContain('This address is not valid');
  });

  it('delete only after a second step, and show the models that use the key', async () => {
    const user = userEvent.setup();
    const remove = vi.fn((_previous: unknown, form: FormData) => {
      expect(Object.fromEntries(form)).toEqual({ scopePrn: SCOPE, keyId: ROW.id, name: 'local' });
      return Promise.resolve({ ok: false as const, error: errorWith('conflict', ErrorReason.MODEL_CREDENTIAL_IN_USE, { models: 'claude-main,gpt-main' }) });
    });
    panel({ remove });
    await user.click(screen.getByRole('button', { name: 'Delete' }));
    expect(remove).not.toHaveBeenCalled();
    await user.click(screen.getByRole('button', { name: 'Confirm delete' }));
    const result = screen.getByTestId('key-result');
    await waitFor(() => {
      expect(within(result).getByText(FORM_REASON_COPY[ErrorReason.MODEL_CREDENTIAL_IN_USE]!)).toBeTruthy();
    });
    expect(result.textContent).toContain('Models: claude-main, gpt-main');
  });
});

type TestCall = { readonly input: unknown; readonly signal: AbortSignal };

/** Stubs the fetch of the browser. `answer` gives the response to each call of the route. */
function route(answer: (call: number) => Response | Promise<Response>) {
  const calls: TestCall[] = [];
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string, init: RequestInit) => {
      expect(url).toBe('/gateway/api/model-credential-test');
      calls.push({ input: JSON.parse(init.body as string), signal: init.signal as AbortSignal });
      return Promise.resolve(answer(calls.length - 1));
    }),
  );
  return calls;
}

const state = (value: KeyTestState): Response => Response.json(value);
const ran = (outcome: KeyTestOutcome, generation: string | null = '1'): Response => state({ ok: true, outcome, generation });

/** A route that the case answers when it wants. */
function held() {
  const releases: ((response: Response) => void)[] = [];
  const calls = route(
    () =>
      new Promise<Response>((resolve) => {
        releases.push(resolve);
      }),
  );
  const release = (index: number, response: Response) =>
    act(async () => {
      releases[index]?.(response);
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  return { calls, release };
}

const SECOND: KeyRow = { ...ROW, id: '0190a1f0-0000-7000-8000-000000000002', name: 'other' };
const RUNNING = 'Test: The test runs now.';
const rowOf = (index: number): HTMLElement => screen.getAllByTestId('model-key-row')[index]!;
const testButton = (index: number): HTMLButtonElement => within(rowOf(index)).getByRole<HTMLButtonElement>('button', { name: 'Test' });

async function replaceFirst(user: ReturnType<typeof userEvent.setup>): Promise<void> {
  await user.click(within(rowOf(0)).getByRole('button', { name: 'Replace key' }));
  await user.type(secretField(), SECRET);
  await user.click(screen.getByRole('button', { name: 'Save' }));
  await screen.findByText('Key saved.');
}

describe('the key test', () => {
  it.each([
    ['add', 'the returned id'],
    ['replace', 'the returned id'],
  ])('starts one time after a successful %s, with %s', async (kind) => {
    const user = userEvent.setup();
    const { calls, release } = held();
    const answer = (): Promise<KeySaveState> => Promise.resolve({ ok: true, keyId: SECOND.id, active: true });
    panel({ add: answer, replace: answer }, [ROW, SECOND], true);
    if (kind === 'add') {
      await fillAdd(user);
      await user.click(screen.getByRole('button', { name: 'Save' }));
      await screen.findByText('Key saved.');
    } else await replaceFirst(user);
    await within(rowOf(1)).findByText(RUNNING);
    expect(calls.map((call) => call.input)).toEqual([{ scopePrn: SCOPE, keyId: SECOND.id }]);
    // The save is complete while the test runs.
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Add a key' }).disabled).toBe(false);
    await release(0, ran('accepted'));
    expect(within(rowOf(1)).getByRole('status').textContent).toBe('Test: The vendor accepted the key.');
    expect(screen.getByText('Key saved.')).toBeTruthy();
    expect(calls).toHaveLength(1);
  });

  it.each([
    ['a disabled key', false, true],
    ['testable is false', true, false],
  ])('does not start for %s', async (_label, active, testable) => {
    const user = userEvent.setup();
    const calls = route(() => ran('accepted'));
    panel({ replace: () => Promise.resolve({ ok: true, keyId: ROW.id, active }) }, [{ ...ROW, active }], testable);
    await replaceFirst(user);
    await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
    expect(calls).toEqual([]);
  });

  it('has no "Test" for a disabled key, and says why', () => {
    panel({}, [{ ...ROW, active: false }], true);
    expect(screen.queryByRole('button', { name: 'Test' })).toBeNull();
    expect(rowOf(0).textContent).toContain('A disabled key cannot be tested.');
  });

  it('has no "Test" and no text about it when testable is false', () => {
    panel({}, [ROW, { ...SECOND, active: false }], false);
    expect(screen.queryByRole('button', { name: 'Test' })).toBeNull();
    expect(document.body.textContent).not.toContain('cannot be tested');
  });

  it('keeps "Saved." when the test fails, and keeps "Test" available', async () => {
    const user = userEvent.setup();
    route(() => state({ ok: false, error: errorWith('rate-limited', ErrorReason.RATE_LIMITED) }));
    panel({}, [ROW], true);
    await replaceFirst(user);
    const alert = await within(rowOf(0)).findByRole('alert');
    expect(alert.textContent).toContain('The test did not run. The gateway runs too many key tests now.');
    expect(alert.textContent).toContain('corr-key');
    expect(screen.getByText('Key saved.')).toBeTruthy();
    expect(testButton(0).disabled).toBe(false);
    expect(document.body.textContent).not.toContain('IAM text');
  });

  it('says that the test did not run after a lost connection', async () => {
    const user = userEvent.setup();
    vi.stubGlobal('fetch', () => Promise.reject(new TypeError('network')));
    panel({}, [ROW], true);
    await user.click(testButton(0));
    expect((await within(rowOf(0)).findByRole('alert')).textContent).toContain('The test did not run. Try again.');
  });

  it.each(Object.entries(KEY_TEST_COPY))('shows the text of %s', async (outcome, text) => {
    const user = userEvent.setup();
    route(() => ran(outcome as KeyTestOutcome));
    panel({}, [ROW], true);
    await user.click(testButton(0));
    await within(rowOf(0)).findByText(`Test: ${text}`);
  });

  it('runs for each key by itself', async () => {
    const user = userEvent.setup();
    const { release } = held();
    panel({}, [ROW, SECOND], true);
    await user.click(testButton(0));
    expect(testButton(0).disabled).toBe(true);
    expect(testButton(1).disabled).toBe(false);
    await user.click(testButton(1));
    await release(1, ran('rejected'));
    expect(within(rowOf(0)).getByText(RUNNING)).toBeTruthy();
    expect(rowOf(1).textContent).toContain(KEY_TEST_COPY.rejected);
    await release(0, ran('accepted'));
    expect(rowOf(0).textContent).toContain(KEY_TEST_COPY.accepted);
    expect(rowOf(1).textContent).toContain(KEY_TEST_COPY.rejected);
  });

  it('does not let a late answer of an old test replace a newer one', async () => {
    const user = userEvent.setup();
    const { calls, release } = held();
    panel({}, [ROW], true);
    await user.click(testButton(0));
    await replaceFirst(user);
    await waitFor(() => {
      expect(calls).toHaveLength(2);
    });
    await release(1, ran('accepted'));
    await release(0, ran('rejected'));
    expect(rowOf(0).textContent).toContain(KEY_TEST_COPY.accepted);
    expect(rowOf(0).textContent).not.toContain(KEY_TEST_COPY.rejected);
  });

  it('forgets the result of a key that changed', async () => {
    const user = userEvent.setup();
    const { release } = held();
    panel({}, [ROW], true);
    await user.click(testButton(0));
    await release(0, ran('accepted'));
    await user.click(testButton(0));
    await user.click(screen.getByRole('button', { name: 'Disable' }));
    await screen.findByText('Key disabled.');
    await release(1, ran('rejected'));
    expect(rowOf(0).textContent).not.toContain('Test:');
  });

  it('forgets the result after a replace with an unknown result', async () => {
    const user = userEvent.setup();
    const calls = route(() => ran('accepted'));
    panel({ replace: () => Promise.resolve({ ok: false, error: errorWith('degraded'), unknownResult: true }) }, [ROW], true);
    await user.click(testButton(0));
    await within(rowOf(0)).findByText(`Test: ${KEY_TEST_COPY.accepted}`);
    await user.click(screen.getByRole('button', { name: 'Replace key' }));
    await user.type(secretField(), SECRET);
    await user.click(screen.getByRole('button', { name: 'Save' }));
    await screen.findByText('No answer came back. The change can be saved or not. Reload the page and check the result.');
    expect(rowOf(0).textContent).not.toContain('Test:');
    expect(calls).toHaveLength(1);
  });

  it.each([
    ['an unknown result', { unknownResult: true }],
    ['a change by another person', { changedElsewhere: true }],
  ])('forgets the result after a state change with %s', async (_label, flags) => {
    const user = userEvent.setup();
    route(() => ran('accepted'));
    panel({ setState: () => Promise.resolve({ ok: false, error: errorWith('degraded'), ...flags }) }, [ROW], true);
    await user.click(testButton(0));
    await within(rowOf(0)).findByText(`Test: ${KEY_TEST_COPY.accepted}`);
    await user.click(screen.getByRole('button', { name: 'Disable' }));
    await waitFor(() => {
      expect(rowOf(0).textContent).not.toContain('Test:');
    });
  });

  it.each([
    ['a newer key', '3', '2', true, false],
    ['the same key', '2', '2', true, true],
    ['an old page', '1', '2', true, true],
    ['large numbers', '9007199254740993', '9007199254740992', true, false],
    ['a disabled row', '2', '2', false, false],
    ['no generation', '2', null, true, true],
  ])('binds the result to the generation: %s', async (_label, rowGeneration, tested, active, shown) => {
    const user = userEvent.setup();
    route(() => ran('accepted', tested));
    const view = panel({}, [ROW], true);
    await user.click(testButton(0));
    await within(rowOf(0)).findByText(`Test: ${KEY_TEST_COPY.accepted}`);
    view.rerender(panelNode({}, [{ ...ROW, generation: rowGeneration, active }], true));
    expect(rowOf(0).textContent?.includes('Test:')).toBe(shown);
  });

  it('starts no test when a save ends after the person left the page', async () => {
    const user = userEvent.setup();
    const calls = route(() => ran('accepted'));
    let release: (state: KeySaveState) => void = () => undefined;
    const view = panel(
      {
        add: () =>
          new Promise<KeySaveState>((resolve) => {
            release = resolve;
          }),
      },
      [ROW],
      true,
    );
    await fillAdd(user);
    await user.click(screen.getByRole('button', { name: 'Save' }));
    view.unmount();
    await act(async () => {
      release({ ok: true, keyId: ROW.id, active: true });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(calls).toEqual([]);
  });

  it('still tests after the two effect runs of StrictMode', async () => {
    const user = userEvent.setup();
    const calls = route(() => ran('accepted'));
    render(<StrictMode>{panelNode({}, [ROW], true)}</StrictMode>);
    await user.click(testButton(0));
    await within(rowOf(0)).findByText(`Test: ${KEY_TEST_COPY.accepted}`);
    expect(calls).toHaveLength(1);
  });

  it('aborts the call when the person leaves the page', async () => {
    const user = userEvent.setup();
    const { calls } = held();
    const view = panel({}, [ROW], true);
    await user.click(testButton(0));
    expect(calls[0]?.signal.aborted).toBe(false);
    view.unmount();
    expect(calls[0]?.signal.aborted).toBe(true);
  });
});

describe('the block', () => {
  const view = (canManage: boolean, testable = false): ModelsView => ({
    kind: 'ok',
    canManage,
    canGrant: false,
    testable,
    keys: { kind: 'ok', rows: [ROW] },
    models: { kind: 'ok', rows: [] },
    granted: null,
    available: { kind: 'ok', rows: [] },
  });

  it.each([
    [true, 4],
    // An archived level shows its keys to an administrator, with no control.
    [false, 0],
  ])('gives key controls only with canManage (%s)', async (canManage, buttons) => {
    render(zoned(await modelsBlock({ view: view(canManage), kind: 'organization', scopePrn: SCOPE, archived: !canManage })));
    const section = screen.getByTestId('model-keys');
    expect(section.textContent).toContain('local');
    expect(within(section).queryAllByRole('button')).toHaveLength(buttons);
  });

  it('gives "Test" only when the view is testable', async () => {
    render(zoned(await modelsBlock({ view: view(true, true), kind: 'organization', scopePrn: SCOPE, archived: false })));
    expect(within(screen.getByTestId('model-keys')).getByRole('button', { name: 'Test' })).toBeTruthy();
  });
});
