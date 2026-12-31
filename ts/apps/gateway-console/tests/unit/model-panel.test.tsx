// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The model controls of the Models tab (SMA-1019 spec § 5.3): real forms and real transitions, with
// scripted actions.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { ToastProvider } from '@paigasus/ui';
import { ErrorReason, type PaigasusError, type Presentation } from '@paigasus/sdk/errors/types';
import { FORM_REASON_COPY } from '../../app/_components/error-copy';
import { MODELS_COPY } from '../../app/(console)/models/copy';
import { ModelPanel, type ModelActions } from '../../app/_components/model-panel';
import { modelsBlock } from '../../app/(console)/models/block';
import type { KeyRow, ModelRowView, ModelSaveState, ModelsView } from '../../app/(console)/models/view';
import { readAtFirstShow } from '../support/first-show';

vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/orgs/o/models' }));

afterEach(() => {
  cleanup();
});

const SCOPE = 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000000a';
const UNKNOWN = 'No answer came back. The change can be saved or not. Reload the page and check the result.';

const KEY: KeyRow = { id: 'key-1', name: 'main', provider: 'anthropic', baseUrl: null, hint: 'x4Qz', active: true, generation: '1', usedBy: [] };
const OFF_KEY: KeyRow = { ...KEY, id: 'key-2', name: 'old', provider: 'openai', active: false };

const ROW: ModelRowView = {
  id: 'm1',
  name: 'org/model:v1@beta',
  provider: 'anthropic',
  vendorModel: 'vendor-a',
  keyId: 'key-1',
  keyName: 'main',
  active: true,
  notUsable: null,
  maxOutputTokens: 64000,
  contextWindowTokens: 200000,
  prices: { input: '3.5', output: null, cacheRead: '0', cacheWrite: null },
  grantCount: 2,
  apiSupport: null,
  askStreamUsage: false,
};

function errorWith(presentation: Presentation, reason: ErrorReason | null = null, metadata: Record<string, string> = {}): PaigasusError {
  return {
    presentation,
    domain: null,
    reason,
    rawReason: null,
    rawDomain: null,
    message: 'IAM text that must never show',
    correlationId: 'corr-model',
    requestId: null,
    retryable: false,
    metadata,
    transport: { kind: 'grpc', code: 3, codeName: 'InvalidArgument' },
  };
}

const saved = (): Promise<ModelSaveState> => Promise.resolve({ ok: true, replacedExisting: false });

function actions(over: Partial<ModelActions> = {}): ModelActions {
  return { add: saved, edit: saved, setState: () => Promise.resolve({ ok: true }), remove: () => Promise.resolve({ ok: true }), ...over };
}

/** A button of the open confirm dialog. */
const inDialog = (name: string): HTMLElement => within(screen.getByRole('alertdialog')).getByRole('button', { name });
const toasts = (): HTMLElement => screen.getByTestId('toast-region');

const zoned = (node: ReactNode) => (
  <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
    <ToastProvider>{node}</ToastProvider>
  </ZoneProvider>
);

const panel = (over: Partial<ModelActions> = {}, rows: readonly ModelRowView[] = [ROW], keys: readonly KeyRow[] | null = [KEY, OFF_KEY], canHaveGrants = true) =>
  render(zoned(<ModelPanel scopePrn={SCOPE} rows={rows} keys={keys} canHaveGrants={canHaveGrants} actions={actions(over)} />));

const field = (label: string): HTMLInputElement => screen.getByLabelText<HTMLInputElement>(label);
type User = ReturnType<typeof userEvent.setup>;

async function fillAdd(user: User, over: Record<string, string> = {}): Promise<HTMLElement> {
  await user.click(screen.getByRole('button', { name: 'Add a model' }));
  await user.type(field('Name'), 'new-model');
  await user.selectOptions(screen.getByLabelText('Vendor key'), 'key-1');
  await user.type(field('Vendor model'), 'vendor-c');
  const values = { 'Max output tokens': '64000', 'Context window tokens': '200000', ...over };
  for (const [label, value] of Object.entries(values)) await user.type(field(label), value);
  return screen.getByRole('form', { name: 'Add a model' });
}

const save = (user: User) => user.click(screen.getByRole('button', { name: 'Save' }));

/** The text of an error can show before the save ends, and the fields are read only until then. */
const saveEnds = () =>
  waitFor(() => {
    expect(field('Name').readOnly).toBe(false);
  });

function recorder(answer: ModelSaveState = { ok: true, replacedExisting: false }) {
  const sent: Record<string, FormDataEntryValue>[] = [];
  const action = vi.fn((_previous: unknown, form: FormData) => {
    sent.push(Object.fromEntries(form));
    return Promise.resolve(answer);
  });
  return { sent, action };
}

const NO_PRICES = { priceInput: '', priceOutput: '', priceCacheRead: '', priceCacheWrite: '' };

describe('the server render', () => {
  it('has no control', () => {
    const html = renderToStaticMarkup(
      <ToastProvider>
        <ModelPanel scopePrn={SCOPE} rows={[ROW]} keys={[KEY]} canHaveGrants actions={actions()} />
      </ToastProvider>,
    );
    expect(html).toContain(ROW.name);
    // The only buttons are the sort headers of the table.
    expect(html.replace(/<th[\s\S]*?<\/th>/g, '')).not.toContain('<button');
  });
});

describe('the card', () => {
  it('has "Add a model" in its header, before the list', () => {
    panel();
    const region = screen.getByRole('region', { name: 'Models' });
    expect(region.getAttribute('data-testid')).toBe('models');
    const add = within(region).getByRole('button', { name: 'Add a model' });
    expect(add.closest('[data-slot="section-card-actions"]')).not.toBeNull();
    expect(add.compareDocumentPosition(within(region).getByText(ROW.name)) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
  });

  it('keeps the "no key yet" text in its body', () => {
    panel({}, [], []);
    const region = screen.getByRole('region', { name: 'Models' });
    expect(within(region).getByText('Add a key first.').closest('[data-slot="card-content"]')).not.toBeNull();
    expect(region.querySelector('[data-slot="section-card-actions"]')).toBeNull();
  });
});

describe('with no key', () => {
  it('says to add a key first, and has no form and no "Add a model"', () => {
    panel({}, [], []);
    expect(screen.getByText('Add a key first.')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Add a model' })).toBeNull();
    expect(screen.queryByRole('form')).toBeNull();
  });

  it('says that the keys did not load, and keeps "Disable" and "Delete"', () => {
    panel({}, [ROW], null);
    expect(screen.getByText('The keys did not load, so you cannot add or edit a model. Reload the page.')).toBeTruthy();
    expect(screen.queryByText('Add a key first.')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Add a model' })).toBeNull();
    expect(screen.queryByRole('button', { name: /^Edit/ })).toBeNull();
    expect(screen.getByRole('button', { name: `Disable ${ROW.name}` })).toBeTruthy();
    expect(screen.getByRole('button', { name: `Delete ${ROW.name}` })).toBeTruthy();
  });
});

describe('add', () => {
  it('has no default key, token limit or price', async () => {
    const user = userEvent.setup();
    panel();
    await user.click(screen.getByRole('button', { name: 'Add a model' }));
    for (const label of ['Name', 'Vendor model', 'Max output tokens', 'Context window tokens', 'Input price', 'Output price', 'Cache read price', 'Cache write price'])
      expect(field(label).value).toBe('');
    const select = screen.getByLabelText<HTMLSelectElement>('Vendor key');
    expect(select.value).toBe('');
    expect(select.required).toBe(true);
    // The keys of this level only, and a disabled key says so.
    expect([...select.options].map((option) => option.textContent)).toEqual(['Select a key', 'main (Anthropic)', 'old (OpenAI, disabled)']);
  });

  it('sends the fields with the prices as text, and closes the form', async () => {
    const user = userEvent.setup();
    const { sent, action } = recorder();
    panel({ add: action });
    await fillAdd(user, { 'Input price': '3.50', 'Output price': '0' });
    await save(user);
    await screen.findByText('Model saved.');
    expect(sent).toEqual([
      {
        scopePrn: SCOPE,
        name: 'new-model',
        credentialId: 'key-1',
        vendorModel: 'vendor-c',
        maxOutputTokens: '64000',
        contextWindowTokens: '200000',
        ...NO_PRICES,
        priceInput: '3.50',
        priceOutput: '0',
      },
    ]);
    expect(screen.queryByRole('form', { name: 'Add a model' })).toBeNull();
  });

  it('says that a model with the name already existed', async () => {
    const user = userEvent.setup();
    panel({ add: () => Promise.resolve({ ok: true, replacedExisting: true }) });
    await fillAdd(user);
    await save(user);
    await screen.findByText('A model with this name already existed. Your values replaced it.');
    expect(screen.queryByText('Model saved.')).toBeNull();
  });

  it.each(['Input price', 'Output price', 'Cache read price', 'Cache write price'])('asks for a point at "%s", with no action call', async (label) => {
    const user = userEvent.setup();
    const { action } = recorder();
    panel({ add: action });
    await fillAdd(user, { [label]: '3,50' });
    await save(user);
    expect(field(label).getAttribute('aria-invalid')).toBe('true');
    expect(screen.getAllByText('Use a point, for example 3.50.')).toHaveLength(1);
    expect(action).not.toHaveBeenCalled();
    // The values stay. A correct price then goes through.
    expect(field('Name').value).toBe('new-model');
    await user.clear(field(label));
    await user.type(field(label), '3.50');
    await save(user);
    await screen.findByText('Model saved.');
    expect(action).toHaveBeenCalledTimes(1);
  });

  it.each([
    ['Max output tokens', '64,000'],
    ['Max output tokens', '64.000'],
    ['Context window tokens', '200,000'],
  ])('asks for a whole number at "%s" for %s, with no action call', async (label, value) => {
    const user = userEvent.setup();
    const { action } = recorder();
    panel({ add: action });
    await fillAdd(user, { [label]: value });
    await save(user);
    expect(field(label).getAttribute('aria-invalid')).toBe('true');
    expect(screen.getByText('Enter a whole number, with no point and no comma, for example 64000.')).toBeTruthy();
    expect(action).not.toHaveBeenCalled();
  });

  it.each([
    ['Max output tokens', 'Enter a number from 1 to 128000.'],
    ['Context window tokens', 'Enter a number from max output tokens + 2 to 2000000.'],
  ])('gives the range at "%s" for a whole number of 10 digits, with no action call', async (label, text) => {
    const user = userEvent.setup();
    const { action } = recorder();
    panel({ add: action });
    await fillAdd(user, { [label]: '1000000000' });
    await save(user);
    expect(field(label).getAttribute('aria-invalid')).toBe('true');
    expect(screen.getByText(text)).toBeTruthy();
    expect(screen.queryByText(/Enter a whole number, with no point/)).toBeNull();
    expect(action).not.toHaveBeenCalled();
  });

  it.each([
    ['max_output_tokens', 'Max output tokens', 'Enter a number from 1 to 128000.'],
    ['context_window_tokens', 'Context window tokens', 'Enter a number from max output tokens + 2 to 2000000.'],
    ['prices.cache_write', 'Cache write price', 'Enter a price such as 3.50: no sign, and at most 6 decimal places.'],
    ['vendor_model', 'Vendor model', FORM_REASON_COPY[ErrorReason.MODEL_FIELD_INVALID]!],
  ])('shows the error of IAM for %s at its field', async (metadataField, label, text) => {
    const user = userEvent.setup();
    panel({ add: () => Promise.resolve({ ok: false, error: errorWith('invalid-input', ErrorReason.MODEL_FIELD_INVALID, { field: metadataField }) }) });
    await fillAdd(user);
    await save(user);
    await screen.findByText(text);
    expect(field(label).getAttribute('aria-invalid')).toBe('true');
    expect(field('Name').getAttribute('aria-invalid')).toBeNull();
    // The values stay after the error.
    expect(field('Vendor model').value).toBe('vendor-c');
    expect(document.body.textContent).not.toContain('IAM text');
  });

  it('shows the name error at the name, and an error with no field below the form', async () => {
    const user = userEvent.setup();
    let answer: ModelSaveState = { ok: false, error: errorWith('conflict', ErrorReason.MODEL_DUPLICATE_NAME, { field: 'name' }) };
    panel({ add: () => Promise.resolve(answer) });
    const form = await fillAdd(user);
    await save(user);
    await screen.findByText(FORM_REASON_COPY[ErrorReason.MODEL_DUPLICATE_NAME]!);
    expect(field('Name').getAttribute('aria-invalid')).toBe('true');
    await saveEnds();
    answer = { ok: false, error: errorWith('invalid-input', ErrorReason.MODEL_CREDENTIAL_SCOPE_MISMATCH) };
    await save(user);
    expect((await within(form).findByRole('alert')).textContent).toContain(FORM_REASON_COPY[ErrorReason.MODEL_CREDENTIAL_SCOPE_MISMATCH]!);
    expect(field('Name').getAttribute('aria-invalid')).toBeNull();
  });

  it.each([
    ['an unknown result', () => Promise.resolve<ModelSaveState>({ ok: false, error: errorWith('degraded'), unknownResult: true })],
    ['a rejected action', () => Promise.reject(new Error('network'))],
  ])('does not say that nothing was saved after %s', async (_label, add) => {
    const user = userEvent.setup();
    panel({ add });
    await fillAdd(user);
    await save(user);
    await screen.findByText(UNKNOWN);
    expect(field('Name').value).toBe('new-model');
  });

  it('ignores a second submit during a save', async () => {
    const user = userEvent.setup();
    let release: (state: ModelSaveState) => void = () => undefined;
    const add = vi.fn(
      () =>
        new Promise<ModelSaveState>((resolve) => {
          release = resolve;
        }),
    );
    panel({ add });
    const form = await fillAdd(user);
    act(() => {
      fireEvent.submit(form);
      fireEvent.submit(form);
    });
    fireEvent.submit(form);
    expect(add).toHaveBeenCalledTimes(1);
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Save' }).disabled).toBe(true);
    await act(() => {
      release({ ok: true, replacedExisting: false });
      return Promise.resolve();
    });
    await screen.findByText('Model saved.');
    expect(add).toHaveBeenCalledTimes(1);
  });
});

describe('the supported API', () => {
  const OPENAI_KEY: KeyRow = { ...KEY, id: 'key-3', name: 'oai', provider: 'openai' };
  const COMPATIBLE_KEY: KeyRow = { ...KEY, id: 'key-4', name: 'vllm', provider: 'openai-compatible' };
  const UNKNOWN_KEY: KeyRow = { ...KEY, id: 'key-5', name: 'new', provider: 'unknown' };
  const KEYS = [KEY, OPENAI_KEY, COMPATIBLE_KEY, UNKNOWN_KEY];
  const OPENAI_ROW: ModelRowView = { ...ROW, provider: 'openai', keyId: 'key-3', keyName: 'oai', apiSupport: 'responses' };
  const select = () => screen.queryByLabelText<HTMLSelectElement>('Supported API');
  const chooseKey = (user: User, id: string) => user.selectOptions(screen.getByLabelText('Vendor key'), id);

  it('shows the supported API only for an OpenAI-family key', async () => {
    const user = userEvent.setup();
    panel({}, [ROW], KEYS);
    await user.click(screen.getByRole('button', { name: 'Add a model' }));
    expect(select()).toBeNull();
    for (const id of ['key-3', 'key-4']) {
      await chooseKey(user, id);
      expect(select()?.value).toBe('both');
      expect([...select()!.options].map((option) => [option.value, option.textContent])).toEqual([
        ['chat_completions', 'Chat Completions'],
        ['responses', 'Responses'],
        ['both', 'Chat Completions and Responses'],
      ]);
    }
    for (const id of ['key-1', 'key-5']) {
      await chooseKey(user, id);
      expect(select()).toBeNull();
    }
  });

  it('shows the help text', async () => {
    const user = userEvent.setup();
    panel({}, [ROW], KEYS);
    await user.click(screen.getByRole('button', { name: 'Add a model' }));
    await chooseKey(user, 'key-3');
    expect(
      screen.getByText(
        'Select Chat Completions for a vendor that has no Responses API (for example vLLM or Ollama). Select Responses for a model that needs it for tool calls (for example GPT-6). Then agents and API clients of this model can use only the Responses route. An operator must turn this route on in the gateway.',
      ),
    ).toBeTruthy();
  });

  it('sends the supported API for an OpenAI key', async () => {
    const user = userEvent.setup();
    const { sent, action } = recorder();
    panel({ add: action }, [ROW], KEYS);
    await fillAdd(user);
    await chooseKey(user, 'key-3');
    await user.selectOptions(select()!, 'chat_completions');
    await save(user);
    await screen.findByText('Model saved.');
    expect(sent).toEqual([
      {
        scopePrn: SCOPE,
        name: 'new-model',
        credentialId: 'key-3',
        vendorModel: 'vendor-c',
        maxOutputTokens: '64000',
        contextWindowTokens: '200000',
        apiSupport: 'chat_completions',
        askStreamUsage: 'false',
        ...NO_PRICES,
      },
    ]);
  });

  it('leaves the supported API out for an Anthropic key', async () => {
    const user = userEvent.setup();
    const { sent, action } = recorder();
    panel({ add: action }, [ROW], KEYS);
    await fillAdd(user);
    await save(user);
    await screen.findByText('Model saved.');
    expect(sent).toHaveLength(1);
    expect(sent[0]).not.toHaveProperty('apiSupport');
  });

  it('drops the supported API when the key changes to Anthropic', async () => {
    const user = userEvent.setup();
    const { sent, action } = recorder();
    panel({ add: action }, [ROW], KEYS);
    await fillAdd(user);
    await chooseKey(user, 'key-3');
    await user.selectOptions(select()!, 'responses');
    await chooseKey(user, 'key-1');
    expect(select()).toBeNull();
    await save(user);
    await screen.findByText('Model saved.');
    expect(sent).toHaveLength(1);
    expect(sent[0]).toMatchObject({ credentialId: 'key-1' });
    expect(sent[0]).not.toHaveProperty('apiSupport');
  });

  it('keeps the chosen supported API when the key changes to Anthropic and back', async () => {
    const user = userEvent.setup();
    const { sent, action } = recorder();
    panel({ add: action }, [ROW], KEYS);
    await fillAdd(user);
    await chooseKey(user, 'key-3');
    await user.selectOptions(select()!, 'chat_completions');
    await chooseKey(user, 'key-1');
    await chooseKey(user, 'key-3');
    expect(select()?.value).toBe('chat_completions');
    await save(user);
    await screen.findByText('Model saved.');
    expect(sent[0]).toMatchObject({ credentialId: 'key-3', apiSupport: 'chat_completions' });
  });

  it('clears the stored value when an edit changes the key to Anthropic', async () => {
    const user = userEvent.setup();
    const { sent, action } = recorder();
    panel({ edit: action }, [OPENAI_ROW], KEYS);
    await user.click(screen.getByRole('button', { name: `Edit ${ROW.name}` }));
    await chooseKey(user, 'key-1');
    expect(select()).toBeNull();
    await save(user);
    await screen.findByText('Model saved.');
    expect(sent[0]).toMatchObject({ credentialId: 'key-1', apiSupport: 'unspecified' });
  });

  it('sends the stored value on an edit that does not touch the select', async () => {
    const user = userEvent.setup();
    const { sent, action } = recorder();
    panel({ edit: action }, [OPENAI_ROW], KEYS);
    await user.click(screen.getByRole('button', { name: `Edit ${ROW.name}` }));
    expect(select()?.value).toBe('responses');
    await save(user);
    await screen.findByText('Model saved.');
    expect(sent[0]).toMatchObject({ apiSupport: 'responses' });
  });

  // A row on an OpenAI key can have no value. The save then writes `both`.
  it('shows and sends both on an edit of an OpenAI model with no value', async () => {
    const user = userEvent.setup();
    const { sent, action } = recorder();
    panel({ edit: action }, [{ ...OPENAI_ROW, apiSupport: null }], KEYS);
    await user.click(screen.getByRole('button', { name: `Edit ${ROW.name}` }));
    expect(select()?.value).toBe('both');
    await save(user);
    await screen.findByText('Model saved.');
    expect(sent[0]).toMatchObject({ apiSupport: 'both' });
  });

  it('sends no supported API on an edit of a model with a value that this build does not know', async () => {
    const { sent, action } = recorder();
    const user = userEvent.setup();
    panel({ edit: action }, [{ ...OPENAI_ROW, apiSupport: null, apiSupportUnknown: true }], KEYS);
    await user.click(screen.getByRole('button', { name: `Edit ${ROW.name}` }));
    expect(field('Supported API').value).toBe('keep');
    await save(user);
    await screen.findByText('Model saved.');
    expect(sent[0]).not.toHaveProperty('apiSupport');
  });

  it('sends the chosen supported API when the user replaces a value that this build does not know', async () => {
    const { sent, action } = recorder();
    const user = userEvent.setup();
    panel({ edit: action }, [{ ...OPENAI_ROW, apiSupport: null, apiSupportUnknown: true }], KEYS);
    await user.click(screen.getByRole('button', { name: `Edit ${ROW.name}` }));
    await user.selectOptions(field('Supported API'), 'responses');
    await save(user);
    await screen.findByText('Model saved.');
    expect(sent[0]).toMatchObject({ apiSupport: 'responses' });
  });

  it('shows the error of IAM for api_support at the select', async () => {
    const user = userEvent.setup();
    panel({ edit: () => Promise.resolve({ ok: false, error: errorWith('invalid-input', ErrorReason.MODEL_FIELD_INVALID, { field: 'api_support' }) }) }, [OPENAI_ROW], KEYS);
    await user.click(screen.getByRole('button', { name: `Edit ${ROW.name}` }));
    await save(user);
    await screen.findByText(FORM_REASON_COPY[ErrorReason.MODEL_FIELD_INVALID]!);
    expect(select()?.getAttribute('aria-invalid')).toBe('true');
    expect(select()?.value).toBe('responses');
  });
});

describe('edit', () => {
  it('has the stored values, and a read-only name', async () => {
    const user = userEvent.setup();
    const { sent, action } = recorder();
    panel({ edit: action });
    await user.click(screen.getByRole('button', { name: `Edit ${ROW.name}` }));
    expect(screen.getByRole('form', { name: `Edit "${ROW.name}"` })).toBeTruthy();
    expect(field('Name').readOnly).toBe(true);
    expect(field('Name').value).toBe(ROW.name);
    // A price 0 is a real price, and a missing price is an empty field.
    expect(field('Cache read price').value).toBe('0');
    expect(field('Output price').value).toBe('');
    await save(user);
    await screen.findByText('Model saved.');
    expect(sent).toEqual([
      {
        scopePrn: SCOPE,
        modelId: ROW.id,
        name: ROW.name,
        credentialId: 'key-1',
        vendorModel: 'vendor-a',
        maxOutputTokens: '64000',
        contextWindowTokens: '200000',
        ...NO_PRICES,
        priceInput: '3.5',
        priceCacheRead: '0',
      },
    ]);
  });

  it('asks for a key when the key of the model is not in the list', async () => {
    const user = userEvent.setup();
    panel({}, [{ ...ROW, keyId: 'gone' }]);
    await user.click(screen.getByRole('button', { name: `Edit ${ROW.name}` }));
    expect(screen.getByLabelText<HTMLSelectElement>('Vendor key').value).toBe('');
  });
});

describe('the row controls', () => {
  it.each([
    [true, 'Disable', 'disabled', 'Model disabled.'],
    [false, 'Enable', 'active', 'Model enabled.'],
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
    await user.click(screen.getByRole('button', { name: `${label} ${ROW.name}` }));
    await screen.findByText(message);
    expect(sent).toEqual([{ scopePrn: SCOPE, modelId: ROW.id, name: ROW.name, state }]);
  });

  it.each([
    [2, 'This also removes 2 grants.'],
    [1, 'This also removes 1 grant.'],
    [0, `Delete the model "${ROW.name}"? You cannot undo this.`],
    [null, 'This also removes its grants.'],
  ])('delete only after a second step, and name the grants (%s)', async (grantCount, text) => {
    const user = userEvent.setup();
    const sent: Record<string, FormDataEntryValue>[] = [];
    const remove = vi.fn((_previous: unknown, form: FormData) => {
      sent.push(Object.fromEntries(form));
      return Promise.resolve({ ok: true as const });
    });
    panel({ remove }, [{ ...ROW, grantCount }]);
    await user.click(screen.getByRole('button', { name: `Delete ${ROW.name}` }));
    expect(screen.getByRole('alertdialog').textContent).toContain(text);
    expect(remove).not.toHaveBeenCalled();
    await user.click(inDialog('Delete'));
    await waitFor(() => {
      expect(screen.queryByRole('alertdialog')).toBeNull();
    });
    expect(toasts().textContent).toContain('Model deleted.');
    expect(sent).toEqual([{ scopePrn: SCOPE, modelId: ROW.id, name: ROW.name }]);
  });

  it('say nothing about grants where a model cannot have one', async () => {
    const user = userEvent.setup();
    panel({}, [{ ...ROW, grantCount: null }], [KEY], false);
    await user.click(screen.getByRole('button', { name: `Delete ${ROW.name}` }));
    const confirm = screen.getByRole('alertdialog');
    expect(confirm.textContent).toContain(`Delete the model "${ROW.name}"? You cannot undo this.`);
    expect(confirm.textContent).not.toContain('grant');
  });

  it('show an unknown result of a delete', async () => {
    const user = userEvent.setup();
    panel({ remove: () => Promise.reject(new Error('network')) });
    await user.click(screen.getByRole('button', { name: `Delete ${ROW.name}` }));
    await user.click(inDialog('Delete'));
    await waitFor(() => {
      expect(within(screen.getByRole('alertdialog')).getByText(UNKNOWN)).toBeTruthy();
    });
    expect(toasts().textContent).toBe('');
  });
});

describe('the block', () => {
  const view = (canManage: boolean): ModelsView => ({
    kind: 'ok',
    canManage,
    canGrant: false,
    testable: false,
    keys: { kind: 'ok', rows: [KEY] },
    models: { kind: 'ok', rows: [ROW] },
    granted: null,
    available: { kind: 'ok', rows: [] },
  });

  it.each([
    // "Add a model", "Edit", "Disable" and "Delete".
    [true, 4],
    [false, 0],
  ])('gives model controls only with canManage (%s)', async (canManage, buttons) => {
    render(zoned(await modelsBlock({ view: view(canManage), kind: 'organization', scopePrn: SCOPE, archived: !canManage })));
    const section = screen.getByTestId('models');
    expect(section.textContent).toContain(ROW.name);
    // The sort headers of the table are not controls.
    expect(
      within(section)
        .queryAllByRole('button')
        .filter((button) => button.closest('th') === null),
    ).toHaveLength(buttons);
  });

  it.each([
    ['organization', true],
    ['team', true],
    ['project', false],
  ] as const)('speaks of the grants in a delete for a %s: %s', async (kind, speaks) => {
    const user = userEvent.setup();
    const base = view(true) as Extract<ModelsView, { kind: 'ok' }>;
    const unknown: ModelsView = { ...base, models: { kind: 'ok', rows: [{ ...ROW, grantCount: null }] } };
    render(zoned(await modelsBlock({ view: unknown, kind, scopePrn: SCOPE, archived: false })));
    await user.click(within(screen.getByTestId('models')).getByRole('button', { name: `Delete ${ROW.name}` }));
    expect(screen.getByRole('alertdialog').textContent.includes('This also removes its grants.')).toBe(speaks);
  });
});

const button = (name: string): HTMLButtonElement => screen.getByRole<HTMLButtonElement>('button', { name });
const focusedElement = (): Element | null => document.activeElement;
/** A browser takes the focus from a button that gets `disabled`. jsdom does not, so the test does it. */
const loseFocus = (): void => {
  (document.activeElement as HTMLElement).blur();
};

describe('an old server error', () => {
  it('goes away at a try to save that a local check stops', async () => {
    const user = userEvent.setup();
    const add = vi.fn(() => Promise.resolve<ModelSaveState>({ ok: false, error: errorWith('conflict', ErrorReason.MODEL_DUPLICATE_NAME, { field: 'name' }) }));
    panel({ add });
    await fillAdd(user);
    await save(user);
    await screen.findByText(FORM_REASON_COPY[ErrorReason.MODEL_DUPLICATE_NAME]!);
    await saveEnds();
    await user.clear(field('Name'));
    await user.type(field('Name'), 'another');
    await user.clear(field('Max output tokens'));
    await user.type(field('Max output tokens'), 'abc');
    await save(user);
    expect(add).toHaveBeenCalledTimes(1);
    expect(screen.queryByText(FORM_REASON_COPY[ErrorReason.MODEL_DUPLICATE_NAME]!)).toBeNull();
    expect(field('Name').getAttribute('aria-invalid')).toBeNull();
    expect(field('Max output tokens').getAttribute('aria-invalid')).toBe('true');
  });

  it('goes away at a try to save that the browser stops', async () => {
    const user = userEvent.setup();
    const add = vi.fn(() => Promise.resolve<ModelSaveState>({ ok: false, error: errorWith('invalid-input', ErrorReason.MODEL_CREDENTIAL_SCOPE_MISMATCH) }));
    panel({ add });
    await fillAdd(user);
    await save(user);
    await screen.findByText(FORM_REASON_COPY[ErrorReason.MODEL_CREDENTIAL_SCOPE_MISMATCH]!);
    await saveEnds();
    await user.clear(field('Name'));
    await save(user);
    expect(add).toHaveBeenCalledTimes(1);
    expect(screen.queryByText(FORM_REASON_COPY[ErrorReason.MODEL_CREDENTIAL_SCOPE_MISMATCH]!)).toBeNull();
  });
});

describe('the focus', () => {
  it('goes to the first field of "Add a model", and back to the button on "Cancel"', async () => {
    const user = userEvent.setup();
    panel();
    await user.click(button('Add a model'));
    expect(focusedElement()).toBe(field('Name'));
    await user.click(button('Cancel'));
    expect(focusedElement()).toBe(button('Add a model'));
  });

  it('goes to the first field that "Edit" can change, and back to the row button on "Cancel"', async () => {
    const user = userEvent.setup();
    panel();
    await user.click(button(`Edit ${ROW.name}`));
    expect(focusedElement()).toBe(screen.getByLabelText('Vendor key'));
    await user.click(button('Cancel'));
    expect(focusedElement()).toBe(button(`Edit ${ROW.name}`));
  });

  it('goes back to "Add a model" after a save', async () => {
    const user = userEvent.setup();
    panel();
    await fillAdd(user);
    await save(user);
    await screen.findByText('Model saved.');
    await waitFor(() => {
      expect(focusedElement()).toBe(button('Add a model'));
    });
  });

  it('goes back to "Edit" after a save, and to the result when the row is gone', async () => {
    const user = userEvent.setup();
    const view = panel();
    await user.click(button(`Edit ${ROW.name}`));
    await save(user);
    await waitFor(() => {
      expect(focusedElement()).toBe(button(`Edit ${ROW.name}`));
    });
    await user.click(button(`Edit ${ROW.name}`));
    view.rerender(zoned(<ModelPanel scopePrn={SCOPE} rows={[]} keys={[KEY, OFF_KEY]} canHaveGrants actions={actions()} />));
    await save(user);
    await waitFor(() => {
      expect(focusedElement()).toBe(screen.getByTestId('model-result'));
    });
  });

  it('goes to the first field with an error of the server', async () => {
    const user = userEvent.setup();
    panel({ add: () => Promise.resolve({ ok: false, error: errorWith('invalid-input', ErrorReason.MODEL_FIELD_INVALID, { field: 'vendor_model' }) }) });
    await fillAdd(user);
    await save(user);
    await waitFor(() => {
      expect(focusedElement()).toBe(field('Vendor model'));
    });
  });

  it('goes to the message of an error with no field', async () => {
    const user = userEvent.setup();
    panel({ add: () => Promise.resolve({ ok: false, error: errorWith('invalid-input', ErrorReason.MODEL_CREDENTIAL_SCOPE_MISMATCH) }) });
    const form = await fillAdd(user);
    await save(user);
    const alert = await within(form).findByRole('alert');
    await waitFor(() => {
      expect(focusedElement()).toBe(alert.parentElement);
    });
  });

  it.each([
    [true, 'Disable'],
    [false, 'Enable'],
  ])('comes back to the state button after its work (active %s)', async (active, label) => {
    const user = userEvent.setup();
    let release: () => void = () => undefined;
    const setState = () =>
      new Promise<{ ok: true }>((resolve) => {
        release = () => resolve({ ok: true });
      });
    panel({ setState }, [{ ...ROW, active }]);
    await user.click(button(`${label} ${ROW.name}`));
    loseFocus();
    await act(async () => {
      release();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(focusedElement()).toBe(button(`${label} ${ROW.name}`));
  });

  it('goes to the result region when "Disable" moves the row to a different status group', async () => {
    const user = userEvent.setup();
    let release: () => void = () => undefined;
    const setState = () =>
      new Promise<{ ok: true }>((resolve) => {
        release = () => resolve({ ok: true });
      });
    const other = { ...ROW, id: 'm2', name: 'other' };
    const view = panel({ setState }, [ROW, other]);
    await user.selectOptions(screen.getByLabelText('Group models by'), MODELS_COPY.columnStatus);
    const pressed = button(`Disable ${ROW.name}`);
    await user.click(pressed);
    loseFocus();
    const rows = [{ ...ROW, active: false, notUsable: 'The model is disabled.' }, other];
    await act(async () => {
      view.rerender(zoned(<ModelPanel scopePrn={SCOPE} rows={rows} keys={[KEY, OFF_KEY]} canHaveGrants actions={actions({ setState })} />));
      release();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    // The record is in a different group and mounted again, so the pressed button is gone.
    expect(screen.getByRole('button', { name: 'Status: The model is disabled. (1)' })).toBeDefined();
    expect(pressed.isConnected).toBe(false);
    expect(focusedElement()).not.toBe(document.body);
    expect(focusedElement()?.isConnected).toBe(true);
    expect(focusedElement()).toBe(screen.getByTestId('model-result'));
  });

  it('goes to the result message after a delete', async () => {
    const user = userEvent.setup();
    panel();
    await user.click(button(`Delete ${ROW.name}`));
    await user.click(inDialog('Delete'));
    await waitFor(() => {
      expect(focusedElement()).toBe(screen.getByTestId('model-result'));
    });
  });
});

describe('the first DOM state that shows a refusal', () => {
  it('has an enabled form after a refused save', async () => {
    const user = userEvent.setup();
    panel({ add: () => Promise.resolve({ ok: false, error: errorWith('degraded'), unknownResult: true }) });
    await fillAdd(user);
    const cancelDisabled = readAtFirstShow('form-error', () => screen.getByRole<HTMLButtonElement>('button', { name: 'Cancel' }).disabled);
    await save(user);
    await screen.findByRole('alert');
    expect(cancelDisabled()).toBe(false);
  });

  it('clears the old refusal of the form at once on a second save', async () => {
    const user = userEvent.setup();
    let release: () => void = () => undefined;
    const refusal = { ok: false as const, error: errorWith('degraded'), unknownResult: true as const };
    let calls = 0;
    panel({
      add: () => {
        calls += 1;
        if (calls === 1) return Promise.resolve(refusal);
        return new Promise((resolve) => {
          release = () => resolve(refusal);
        });
      },
    });
    await fillAdd(user);
    await save(user);
    await screen.findByRole('alert');
    await save(user);
    expect(screen.queryByTestId('form-error')).toBeNull();
    await act(async () => {
      release();
      await Promise.resolve();
    });
    await screen.findByTestId('form-error');
  });
});

describe('the names of the row controls', () => {
  it('start with the visible text and end with the model', () => {
    panel();
    for (const label of ['Edit', 'Disable', 'Delete']) expect(button(`${label} ${ROW.name}`).textContent).toBe(label);
  });
});

describe('an open form when no key is left', () => {
  const tree = (keys: readonly KeyRow[] | null) => zoned(<ModelPanel scopePrn={SCOPE} rows={[ROW]} keys={keys} canHaveGrants actions={actions()} />);

  it.each([
    ['Add a model', 'Add a model', []],
    ['Add a model', 'Add a model', null],
    ['Edit org/model:v1@beta', 'Edit "org/model:v1@beta"', null],
  ] as const)('does not come back: "%s"', async (opener, formName, keys) => {
    const user = userEvent.setup();
    const view = render(tree([KEY]));
    await user.click(screen.getByRole('button', { name: opener }));
    expect(screen.getByRole('form', { name: formName })).toBeTruthy();

    view.rerender(tree(keys));
    expect(screen.queryByRole('form')).toBeNull();
    view.rerender(tree([KEY]));

    expect(screen.queryByRole('form')).toBeNull();
    expect(screen.getByRole('button', { name: 'Add a model' })).toBeTruthy();
  });

  it('keeps an "Edit" form, with its values, while a key is left', async () => {
    const user = userEvent.setup();
    const view = render(tree([KEY]));
    await user.click(screen.getByRole('button', { name: 'Edit org/model:v1@beta' }));
    await user.clear(field('Vendor model'));
    await user.type(field('Vendor model'), 'typed');

    view.rerender(tree([OFF_KEY]));

    expect(field('Vendor model').value).toBe('typed');
  });
});

describe('the fields during a save', () => {
  const PRICE_LABELS = ['Input price', 'Output price', 'Cache read price', 'Cache write price'];
  const LABELS = ['Name', 'Vendor model', 'Max output tokens', 'Context window tokens', ...PRICE_LABELS];
  const select = (): HTMLSelectElement => screen.getByLabelText<HTMLSelectElement>('Vendor key');
  const refused: ModelSaveState = { ok: false, error: errorWith('invalid-input', ErrorReason.MODEL_FIELD_INVALID, { field: 'credential_id' }) };
  const pending = () => {
    let release: (state: ModelSaveState) => void = () => undefined;
    const sent: Record<string, FormDataEntryValue>[] = [];
    const action = (_previous: unknown, form: FormData) => {
      sent.push(Object.fromEntries(form));
      return new Promise<ModelSaveState>((resolve) => {
        release = resolve;
      });
    };
    const answer = (state: ModelSaveState) =>
      act(async () => {
        release(state);
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
    return { sent, action, answer };
  };

  it('are locked in "Add a model"', async () => {
    const user = userEvent.setup();
    const { sent, action, answer } = pending();
    panel({ add: action });
    await fillAdd(user, { 'Input price': '3.50' });
    await save(user);
    for (const label of LABELS) {
      expect(field(label).readOnly, label).toBe(true);
      // Not disabled: the field keeps the focus and stays in FormData.
      expect(field(label).disabled, label).toBe(false);
    }
    expect(select().disabled).toBe(true);
    // The form data was read before the select was disabled.
    expect(sent[0]).toMatchObject({ name: 'new-model', credentialId: 'key-1', priceInput: '3.50' });
    await answer(refused);
  });

  it('can be changed again after a refusal, with the values, and the focus goes to the select with the error', async () => {
    const user = userEvent.setup();
    const { action, answer } = pending();
    panel({ add: action });
    await fillAdd(user, { 'Input price': '3.50' });
    await save(user);
    loseFocus();
    await answer(refused);
    for (const label of LABELS) expect(field(label).readOnly, label).toBe(false);
    expect(select().disabled).toBe(false);
    expect(select().value).toBe('key-1');
    expect(field('Name').value).toBe('new-model');
    expect(field('Vendor model').value).toBe('vendor-c');
    expect(field('Input price').value).toBe('3.50');
    expect(select().getAttribute('aria-invalid')).toBe('true');
    expect(focusedElement()).toBe(select());
  });

  it('are locked in "Edit", and the name stays read only after a refusal', async () => {
    const user = userEvent.setup();
    const { action, answer } = pending();
    panel({ edit: action });
    await user.click(screen.getByRole('button', { name: `Edit ${ROW.name}` }));
    await save(user);
    for (const label of LABELS) expect(field(label).readOnly, label).toBe(true);
    expect(select().disabled).toBe(true);
    await answer(refused);
    expect(field('Name').readOnly).toBe(true);
    for (const label of LABELS.slice(1)) expect(field(label).readOnly, label).toBe(false);
    expect(select().disabled).toBe(false);
  });
});

describe('ask for usage', () => {
  const OPENAI_KEY: KeyRow = { ...KEY, id: 'key-3', name: 'oai', provider: 'openai' };
  const COMPATIBLE_KEY: KeyRow = { ...KEY, id: 'key-4', name: 'vllm', provider: 'openai-compatible' };
  const UNKNOWN_KEY: KeyRow = { ...KEY, id: 'key-5', name: 'new', provider: 'unknown' };
  const KEYS = [KEY, OPENAI_KEY, COMPATIBLE_KEY, UNKNOWN_KEY];
  const OPENAI_ROW: ModelRowView = { ...ROW, provider: 'openai', keyId: 'key-3', keyName: 'oai', apiSupport: 'both' };
  const LABEL = 'Ask for usage in chat streams';
  const HELP =
    'Turn this on to get the real token numbers of the server and not an estimate. The gateway then adds stream_options.include_usage to each chat stream. Not all servers accept this option. If chat streams of this model fail, turn it off. The token budget then uses the real numbers too.';
  const box = () => screen.queryByRole<HTMLInputElement>('checkbox', { name: LABEL });
  const chooseKey = (user: User, id: string) => user.selectOptions(screen.getByLabelText('Vendor key'), id);
  const edit = (user: User) => user.click(screen.getByRole('button', { name: `Edit ${ROW.name}` }));

  it('shows the checkbox only for an OpenAI-family key, off for a new model, with the help text', async () => {
    const user = userEvent.setup();
    panel({}, [ROW], KEYS);
    await user.click(screen.getByRole('button', { name: 'Add a model' }));
    expect(box()).toBeNull();
    for (const id of ['key-3', 'key-4']) {
      await chooseKey(user, id);
      expect(box()?.checked).toBe(false);
      expect(document.getElementById(box()!.getAttribute('aria-describedby')!)?.textContent).toBe(HELP);
    }
    for (const id of ['key-1', 'key-5']) {
      await chooseKey(user, id);
      expect(box()).toBeNull();
    }
  });

  it.each([
    [false, 'false'],
    [true, 'true'],
  ])('sends a checkbox that is checked=%s as %s', async (check, value) => {
    const user = userEvent.setup();
    const { sent, action } = recorder();
    panel({ add: action }, [ROW], KEYS);
    await fillAdd(user);
    await chooseKey(user, 'key-3');
    if (check) await user.click(box()!);
    await save(user);
    await screen.findByText('Model saved.');
    expect(sent[0]).toMatchObject({ askStreamUsage: value });
  });

  it('keeps the choice when the key changes to Anthropic and back', async () => {
    const user = userEvent.setup();
    panel({}, [ROW], KEYS);
    await user.click(screen.getByRole('button', { name: 'Add a model' }));
    await chooseKey(user, 'key-3');
    await user.click(box()!);
    await chooseKey(user, 'key-1');
    await chooseKey(user, 'key-3');
    expect(box()?.checked).toBe(true);
  });

  it('starts with the stored value on an edit, and sends false after the person turns it off', async () => {
    const user = userEvent.setup();
    const { sent, action } = recorder();
    panel({ edit: action }, [{ ...OPENAI_ROW, askStreamUsage: true }], KEYS);
    await edit(user);
    expect(box()?.checked).toBe(true);
    await user.click(box()!);
    await save(user);
    await screen.findByText('Model saved.');
    expect(sent[0]).toMatchObject({ askStreamUsage: 'false' });
  });

  it('clears the setting when an edit changes the key to Anthropic', async () => {
    const user = userEvent.setup();
    const { sent, action } = recorder();
    panel({ edit: action }, [{ ...OPENAI_ROW, askStreamUsage: true }], KEYS);
    await edit(user);
    await chooseKey(user, 'key-1');
    expect(box()).toBeNull();
    await save(user);
    await screen.findByText('Model saved.');
    expect(sent[0]).toMatchObject({ askStreamUsage: 'false' });
  });

  it('sends no field for an Anthropic key when the setting is off', async () => {
    const user = userEvent.setup();
    const { sent, action } = recorder();
    panel({ edit: action }, [OPENAI_ROW], KEYS);
    await edit(user);
    await chooseKey(user, 'key-1');
    await save(user);
    await screen.findByText('Model saved.');
    expect(sent).toHaveLength(1);
    expect(sent[0]).not.toHaveProperty('askStreamUsage');
  });

  it('shows the error of IAM for ask_stream_usage at the checkbox', async () => {
    const user = userEvent.setup();
    panel({ edit: () => Promise.resolve({ ok: false, error: errorWith('invalid-input', ErrorReason.MODEL_FIELD_INVALID, { field: 'ask_stream_usage' }) }) }, [OPENAI_ROW], KEYS);
    await edit(user);
    await save(user);
    await screen.findByText(FORM_REASON_COPY[ErrorReason.MODEL_FIELD_INVALID]!);
    expect(box()!.getAttribute('aria-invalid')).toBe('true');
    const described = box()!.getAttribute('aria-describedby')!.split(' ');
    expect(described.map((id) => document.getElementById(id)?.textContent)).toEqual([HELP, FORM_REASON_COPY[ErrorReason.MODEL_FIELD_INVALID]!]);
  });
});
