// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The tables of the Models tab (SMA-1019 spec § 5.2, SMA-1107 spec § 8). The sections are read only
// here: the only buttons are the sort headers and no control.
import { cleanup, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it } from 'vitest';
import { AvailableSection, GrantedSection, KeysSection, ModelsSection } from '../../app/_components/model-sections';
import { MODELS_COPY } from '../../app/(console)/models/copy';
import type { AvailableRow, GrantedRow, KeyRow, ModelRowView } from '../../app/(console)/models/view';

const KEY: KeyRow = { id: 'k1', name: 'anthropic-main', provider: 'anthropic', baseUrl: null, hint: 'x4Qz', active: true, generation: '1', usedBy: ['a', 'b'] };

const MODEL: ModelRowView = {
  id: 'm1',
  name: 'claude-main',
  provider: 'anthropic',
  vendorModel: 'claude-sonnet-5-5',
  keyId: 'k1',
  keyName: 'anthropic-main',
  active: true,
  notUsable: null,
  maxOutputTokens: 64000,
  contextWindowTokens: 200000,
  prices: { input: '3', output: null, cacheRead: null, cacheWrite: null },
  grantCount: 2,
  apiSupport: null,
};

afterEach(cleanup);

/** The buttons of a section that are not a sort header. */
const controlCount = (html: string): number => {
  const host = document.createElement('div');
  host.innerHTML = html;
  return host.querySelectorAll('button:not(th button)').length;
};

const names = (): (string | null)[] => screen.getAllByRole('rowheader').map((cell) => cell.textContent);
const models = (length: number): ModelRowView[] => Array.from({ length }, (_, index) => ({ ...MODEL, id: `m${String(index)}`, name: `model-${String(index)}` }));

describe('KeysSection', () => {
  it('shows the name, the provider, the hint, the state and the number of models', () => {
    const html = renderToStaticMarkup(<KeysSection rows={[KEY]} showUsedBy />);
    for (const text of ['anthropic-main', 'Anthropic', 'ends in x4Qz', 'Active', 'Used by', '2 models']) expect(html).toContain(text);
    expect(controlCount(html)).toBe(0);
  });

  it('shows no hint for a short key and no count when the models are not loaded', () => {
    const html = renderToStaticMarkup(<KeysSection rows={[{ ...KEY, hint: '', active: false }]} showUsedBy={false} />);
    expect(html).not.toContain('ends in');
    expect(html).not.toContain('Used by');
    expect(html).toContain('Disabled');
  });
});

describe('ModelsSection', () => {
  it('shows a missing price as "no price", never as $0', () => {
    const html = renderToStaticMarkup(<ModelsSection rows={[MODEL]} />);
    expect(html).toContain('$3 in · no price out per 1M tokens');
    expect(html).not.toContain('$0');
    expect(html).toContain('max output 64,000');
    expect(html).toContain('context 200,000');
    expect(html).toContain('anthropic-main');
    expect(html).toContain('2 grants');
    expect(controlCount(html)).toBe(0);
  });

  it.each([
    ['chat_completions', 'Chat Completions'],
    ['responses', 'Responses'],
    ['both', 'Chat Completions and Responses'],
  ] as const)('shows the supported API of an OpenAI model: %s', (apiSupport, label) => {
    const html = renderToStaticMarkup(<ModelsSection rows={[{ ...MODEL, provider: 'openai', vendorModel: 'gpt-6', apiSupport }]} />);
    expect(html).toContain(`>${label}</td>`);
  });

  it('shows no supported API for an Anthropic model', () => {
    const html = renderToStaticMarkup(<ModelsSection rows={[MODEL]} />);
    expect(html).not.toContain('Chat Completions');
    expect(html).not.toContain('Responses');
  });

  it('shows the reason and no key name and no grant count when they are not known', () => {
    const html = renderToStaticMarkup(<ModelsSection rows={[{ ...MODEL, provider: null, keyName: null, grantCount: null, notUsable: 'Not usable now.' }]} />);
    expect(html).toContain('Not usable now.');
    expect(html).not.toContain('anthropic-main');
    expect(html).not.toContain('grant');
  });
});

describe('an empty section', () => {
  it('has no heading of its own, so no heading is at the level of the section heading', () => {
    for (const element of [
      <KeysSection key="k" rows={[]} showUsedBy />,
      <ModelsSection key="m" rows={[]} />,
      <GrantedSection key="g" rows={[]} kind="team" />,
      <AvailableSection key="a" rows={[]} kind="team" />,
    ])
      expect(renderToStaticMarkup(element)).not.toMatch(/<h[1-6]/);
  });
});

describe('GrantedSection', () => {
  const row = { modelId: 'm9', name: 'gpt-main', provider: 'openai', ownerLabel: 'from Acme', notUsable: null, statusKnown: true } as const;

  it('shows a usable model', () => {
    const html = renderToStaticMarkup(<GrantedSection rows={[row]} kind="team" />);
    for (const text of ['gpt-main', 'OpenAI', 'from Acme', 'Usable']) expect(html).toContain(text);
  });

  it('claims no status when the status is not known', () => {
    const html = renderToStaticMarkup(<GrantedSection rows={[{ ...row, name: 'm9', provider: null, ownerLabel: '', statusKnown: false }]} kind="team" />);
    expect(html).toContain('m9');
    expect(html).not.toMatch(/usable/i);
  });
});

describe('AvailableSection', () => {
  it('does not say that agents use only Anthropic models', () => {
    const rows = [{ name: 'claude-main', provider: 'anthropic', ownerLabel: 'own', maxOutputTokens: 1, contextWindowTokens: 3 }] as const;
    expect(renderToStaticMarkup(<AvailableSection rows={rows} kind="team" />)).not.toContain('Agents can use only');
    expect(renderToStaticMarkup(<AvailableSection rows={[]} kind="team" />)).not.toContain('Agents can use only');
  });
});

describe('the tables', () => {
  it('is a table with one body for each model, and sorts by name', async () => {
    const user = userEvent.setup();
    render(
      <ModelsSection
        rows={[
          { ...MODEL, id: 'b', name: 'beta' },
          { ...MODEL, id: 'a', name: 'alpha' },
        ]}
      />,
    );
    expect(screen.getByRole('table')).toBeDefined();
    expect(screen.getAllByTestId('model-row').map((body) => body.tagName)).toEqual(['TBODY', 'TBODY']);
    expect(names()).toEqual(['beta', 'alpha']);
    await user.click(screen.getByRole('button', { name: 'Name' }));
    expect(names()).toEqual(['alpha', 'beta']);
    expect(screen.getByRole('columnheader', { name: 'Name' }).getAttribute('aria-sort')).toBe('ascending');
    await user.click(screen.getByRole('button', { name: 'Name' }));
    expect(names()).toEqual(['beta', 'alpha']);
  });

  it('keeps the state of the controls of a row after a sort', async () => {
    const user = userEvent.setup();
    render(
      <ModelsSection
        rows={[
          { ...MODEL, id: 'b', name: 'beta' },
          { ...MODEL, id: 'a', name: 'alpha' },
        ]}
        controls={(row) => <input aria-label={row.name} />}
      />,
    );
    await user.type(screen.getByLabelText('beta'), 'typed');
    await user.click(screen.getByRole('button', { name: 'Name' }));
    expect(screen.getByLabelText<HTMLInputElement>('beta').value).toBe('typed');
  });

  it('shows the filter only for a long list', () => {
    render(<ModelsSection rows={models(10)} />);
    expect(screen.queryByRole('searchbox')).toBeNull();
    cleanup();
    render(<ModelsSection rows={models(11)} />);
    expect(screen.getByRole('searchbox', { name: 'Filter models' })).toBeDefined();
  });

  it('filters, and says when nothing matches', async () => {
    const user = userEvent.setup();
    render(<ModelsSection rows={models(11)} />);
    const filter = screen.getByRole('searchbox', { name: 'Filter models' });
    await user.type(filter, 'model-10');
    expect(names()).toEqual(['model-10']);
    expect(screen.getByText('1 of 11 match')).toBeDefined();
    await user.clear(filter);
    await user.type(filter, 'no such model');
    expect(screen.queryByRole('table')).toBeNull();
    expect(screen.getByText('Nothing matches this filter.')).toBeDefined();
    expect(screen.getByRole('searchbox', { name: 'Filter models' })).toBeDefined();
  });

  it('gives each table its filter', () => {
    const many = <T,>(make: (index: number) => T): T[] => Array.from({ length: 11 }, (_, index) => make(index));
    render(
      <>
        <KeysSection rows={many((i) => ({ ...KEY, id: `k${String(i)}` }))} showUsedBy />
        <GrantedSection rows={many((i) => ({ modelId: `g${String(i)}`, name: `g${String(i)}`, provider: 'openai' as const, ownerLabel: 'own', notUsable: null, statusKnown: true }))} kind="team" />
        <AvailableSection rows={many((i) => ({ name: `a${String(i)}`, provider: 'openai' as const, ownerLabel: 'own', maxOutputTokens: 1, contextWindowTokens: 3 }))} kind="team" />
      </>,
    );
    for (const name of ['Filter keys', 'Filter granted models', 'Filter available models']) expect(screen.getByRole('searchbox', { name })).toBeDefined();
  });
});

describe('the vendor keys table', () => {
  const key = (id: string, over: Partial<KeyRow> = {}): KeyRow => ({ ...KEY, id, name: id, ...over });
  const records = (): HTMLElement[] => screen.getAllByTestId('model-key-row');

  it('has the name of its card', () => {
    render(<KeysSection rows={[KEY]} showUsedBy />);
    expect(screen.getByRole('table', { name: 'Vendor keys' })).toBeDefined();
  });

  it('gives a detail row only to a key with a base URL or with controls', () => {
    render(<KeysSection rows={[key('a', { baseUrl: 'https://vendor.example.com' }), key('b')]} showUsedBy />);
    expect(records().map((body) => body.tagName)).toEqual(['TBODY', 'TBODY']);
    expect(records().map((body) => body.querySelectorAll('tr').length)).toEqual([2, 1]);
    expect(screen.getByText('https://vendor.example.com').classList.contains('break-all')).toBe(true);
    cleanup();
    render(<KeysSection rows={[key('a'), key('b')]} showUsedBy controls={(row) => (row.id === 'a' ? <span>x</span> : null)} />);
    expect(records().map((body) => body.querySelectorAll('tr').length)).toEqual([2, 1]);
  });

  it('spans the detail area over the visible columns', () => {
    const rows = [key('a', { baseUrl: 'https://vendor.example.com' })];
    const span = (): number | undefined => screen.getByText('https://vendor.example.com').closest('td')?.colSpan;
    const { rerender } = render(<KeysSection rows={rows} showUsedBy />);
    expect(span()).toBe(5);
    rerender(<KeysSection rows={rows} showUsedBy={false} />);
    expect(span()).toBe(4);
    expect(screen.queryByRole('columnheader', { name: 'Used by' })).toBeNull();
  });

  it('sorts by the number of models', async () => {
    const user = userEvent.setup();
    const used = (length: number): string[] => Array.from({ length }, (_, index) => `m${String(index)}`);
    render(<KeysSection rows={[key('ten', { usedBy: used(10) }), key('two', { usedBy: used(2) }), key('one', { usedBy: used(1) })]} showUsedBy />);
    await user.click(screen.getByRole('button', { name: 'Used by' }));
    expect(names()).toEqual(['one', 'two', 'ten']);
    expect(within(screen.getByRole('columnheader', { name: 'Key' })).queryByRole('button')).toBeNull();
  });

  it('groups the keys by provider and by status', async () => {
    const user = userEvent.setup();
    render(<KeysSection rows={[key('a'), key('b'), key('c', { provider: 'openai' })]} showUsedBy />);
    const select = screen.getByLabelText<HTMLSelectElement>('Group keys by');
    expect([...select.options].map((option) => option.textContent)).toEqual(['No grouping', 'Provider', 'Status']);
    await user.selectOptions(select, 'Provider');
    expect(screen.getByRole('button', { name: 'Provider: Anthropic (2)' })).toBeDefined();
    expect(screen.getByRole('button', { name: 'Provider: OpenAI (1)' })).toBeDefined();
  });

  it('shows more than 50 keys on one page', () => {
    render(<KeysSection rows={Array.from({ length: 60 }, (_, index) => key(`k${String(index)}`))} showUsedBy />);
    expect(records()).toHaveLength(60);
    expect(screen.queryByRole('navigation')).toBeNull();
  });
});

describe('the models table', () => {
  const model = (id: string, over: Partial<ModelRowView> = {}): ModelRowView => ({ ...MODEL, id, name: id, ...over });

  it('sorts the models by API', async () => {
    const user = userEvent.setup();
    render(<ModelsSection rows={[model('none'), model('resp', { apiSupport: 'responses' }), model('chat', { apiSupport: 'chat_completions' })]} />);
    const header = () => screen.getByRole('button', { name: MODELS_COPY.columnApi });
    await user.click(header());
    expect(names()).toEqual(['chat', 'resp', 'none']);
    await user.click(header());
    expect(names()).toEqual(['resp', 'chat', 'none']);
  });

  it('groups the models by provider, API, key and status', async () => {
    const user = userEvent.setup();
    render(<ModelsSection rows={[model('a'), model('b', { provider: null })]} />);
    const select = screen.getByLabelText<HTMLSelectElement>('Group models by');
    expect([...select.options].map((option) => option.textContent)).toEqual(['No grouping', MODELS_COPY.columnProvider, MODELS_COPY.columnApi, MODELS_COPY.columnKey, MODELS_COPY.columnStatus]);
    await user.selectOptions(select, MODELS_COPY.columnProvider);
    expect(screen.getByRole('button', { name: 'Provider: Not known (1)' })).toBeDefined();
    expect(screen.queryByText(/Provider: None/)).toBeNull();
  });

  it('groups a key name that is not known as "Not known"', async () => {
    const user = userEvent.setup();
    render(<ModelsSection rows={[model('a'), model('b', { keyName: null })]} />);
    await user.selectOptions(screen.getByLabelText('Group models by'), MODELS_COPY.columnKey);
    expect(screen.getByRole('button', { name: `${MODELS_COPY.columnKey}: Not known (1)` })).toBeDefined();
    expect(screen.queryByText(new RegExp(`${MODELS_COPY.columnKey}: None`))).toBeNull();
  });

  it('groups an API that is not known as "Not known", and the API of an Anthropic model as "None"', async () => {
    const user = userEvent.setup();
    render(
      <ModelsSection
        rows={[
          model('newer', { provider: 'openai', apiSupport: null, apiSupportUnknown: true }),
          model('no-provider', { provider: null }),
          model('new-provider', { provider: 'unknown' }),
          model('anthropic'),
          model('stored', { provider: null, apiSupport: 'responses' }),
        ]}
      />,
    );
    await user.selectOptions(screen.getByLabelText('Group models by'), MODELS_COPY.columnApi);
    for (const name of ['Not known (3)', 'None (1)', 'Responses (1)']) expect(screen.getByRole('button', { name: `${MODELS_COPY.columnApi}: ${name}` })).toBeDefined();
  });

  it('shows more than 50 models on one page', () => {
    render(<ModelsSection rows={models(60)} />);
    expect(screen.getAllByTestId('model-row')).toHaveLength(60);
    expect(screen.queryByRole('navigation')).toBeNull();
  });

  it('has the name of its card', () => {
    render(<ModelsSection rows={[MODEL]} />);
    expect(screen.getByRole('table', { name: 'Models' })).toBeDefined();
  });
});

/** A row of one of the two tables: its name and the fields that differ from the default. */
type Named = { readonly name: string; readonly provider?: AvailableRow['provider']; readonly ownerLabel?: string };

describe('the granted and available tables', () => {
  const granted = (name: string, over: Partial<GrantedRow> = {}): GrantedRow => ({ modelId: name, name, provider: 'openai', ownerLabel: 'own', notUsable: null, statusKnown: true, ...over });
  const available = (name: string, over: Partial<AvailableRow> = {}): AvailableRow => ({ name, provider: 'openai', ownerLabel: 'own', maxOutputTokens: 1, contextWindowTokens: 3, ...over });
  const options = (label: string): (string | null)[] => [...screen.getByLabelText<HTMLSelectElement>(label).options].map((option) => option.textContent);

  it('has one tr for each granted and each available model', () => {
    render(
      <>
        <GrantedSection rows={[granted('g1'), granted('g2')]} kind="team" />
        <AvailableSection rows={[available('a1'), available('a2')]} kind="team" />
      </>,
    );
    expect(screen.getAllByTestId('granted-row').map((row) => row.tagName)).toEqual(['TR', 'TR']);
    expect(screen.getAllByTestId('available-row').map((row) => row.tagName)).toEqual(['TR', 'TR']);
    for (const table of screen.getAllByRole('table')) expect(table.querySelectorAll('tbody')).toHaveLength(1);
  });

  it('groups an unknown status as "Not known"', async () => {
    const user = userEvent.setup();
    render(<GrantedSection rows={[granted('unknown', { statusKnown: false }), granted('ok')]} kind="team" />);
    await user.selectOptions(screen.getByLabelText('Group granted models by'), MODELS_COPY.columnStatus);
    expect(screen.getByRole('button', { name: 'Status: Not known (1)' })).toBeDefined();
    expect(screen.getByRole('button', { name: 'Status: Usable (1)' })).toBeDefined();
    expect(screen.queryByText(/Status: None/)).toBeNull();
  });

  it('groups a provider that is not known as "Not known"', async () => {
    const user = userEvent.setup();
    render(<GrantedSection rows={[granted('none', { provider: null }), granted('openai')]} kind="team" />);
    await user.selectOptions(screen.getByLabelText('Group granted models by'), MODELS_COPY.columnProvider);
    expect(screen.getByRole('button', { name: `${MODELS_COPY.columnProvider}: Not known (1)` })).toBeDefined();
    expect(screen.queryByText(new RegExp(`${MODELS_COPY.columnProvider}: None`))).toBeNull();
  });

  it('groups an owner that is not known as "Not known"', async () => {
    const user = userEvent.setup();
    render(<GrantedSection rows={[granted('none', { ownerLabel: '' }), granted('own')]} kind="team" />);
    await user.selectOptions(screen.getByLabelText('Group granted models by'), MODELS_COPY.columnOwner);
    expect(screen.getByRole('button', { name: `${MODELS_COPY.columnOwner}: Not known (1)` })).toBeDefined();
    expect(screen.queryByText(new RegExp(`${MODELS_COPY.columnOwner}: None`))).toBeNull();
    cleanup();
    render(<AvailableSection rows={[available('none', { ownerLabel: '' }), available('own')]} kind="team" />);
    await user.selectOptions(screen.getByLabelText('Group available models by'), MODELS_COPY.columnOwner);
    expect(screen.getByRole('button', { name: `${MODELS_COPY.columnOwner}: Not known (1)` })).toBeDefined();
    expect(screen.queryByText(new RegExp(`${MODELS_COPY.columnOwner}: None`))).toBeNull();
  });

  it('sorts an unknown status last in both directions', async () => {
    const user = userEvent.setup();
    render(<GrantedSection rows={[granted('unknown', { statusKnown: false }), granted('ok'), granted('off', { notUsable: 'Not usable now.' })]} kind="team" />);
    const header = () => screen.getByRole('button', { name: MODELS_COPY.columnStatus });
    await user.click(header());
    expect(names()).toEqual(['off', 'ok', 'unknown']);
    await user.click(header());
    expect(names()).toEqual(['ok', 'off', 'unknown']);
  });

  it('groups the available models by provider and owner', () => {
    render(<AvailableSection rows={[available('a1'), available('a2')]} kind="team" />);
    expect(options('Group available models by')).toEqual(['No grouping', MODELS_COPY.columnProvider, MODELS_COPY.columnOwner]);
  });

  it('groups the granted models by provider, owner and status', () => {
    render(<GrantedSection rows={[granted('g1'), granted('g2')]} kind="team" />);
    expect(options('Group granted models by')).toEqual(['No grouping', MODELS_COPY.columnProvider, MODELS_COPY.columnOwner, MODELS_COPY.columnStatus]);
  });

  /** The two tables have the same provider and owner columns. */
  const TABLES = [
    ['granted', MODELS_COPY.filterGranted, (rows: readonly Named[]) => <GrantedSection rows={rows.map(({ name, ...over }) => granted(name, over))} kind="team" />],
    ['available', MODELS_COPY.filterAvailable, (rows: readonly Named[]) => <AvailableSection rows={rows.map(({ name, ...over }) => available(name, over))} kind="team" />],
  ] as const;

  it.each(TABLES)('sorts the %s models by provider and by owner', async (_, __, table) => {
    const user = userEvent.setup();
    render(
      table([
        { name: 'x', provider: 'openai', ownerLabel: 'Beta' },
        { name: 'y', provider: 'anthropic', ownerLabel: 'Gamma' },
        { name: 'z', provider: 'openai', ownerLabel: 'Alpha' },
      ]),
    );
    await user.click(screen.getByRole('button', { name: MODELS_COPY.columnProvider }));
    expect(names()).toEqual(['y', 'x', 'z']);
    await user.click(screen.getByRole('button', { name: MODELS_COPY.columnOwner }));
    expect(names()).toEqual(['z', 'x', 'y']);
  });

  it.each(TABLES)('filters the %s models by owner and by provider', async (_, label, table) => {
    const user = userEvent.setup();
    const others: Named[] = Array.from({ length: 9 }, (__, index) => ({ name: `m${String(index)}` }));
    render(table([...others, { name: 'owned', ownerLabel: 'from Acme' }, { name: 'claude', provider: 'anthropic' }]));
    const filter = screen.getByRole('searchbox', { name: label });
    await user.type(filter, 'Acme');
    expect(names()).toEqual(['owned']);
    await user.clear(filter);
    await user.type(filter, 'Anthropic');
    expect(names()).toEqual(['claude']);
  });

  it('leaves the status cell empty when the status is not known', () => {
    render(<GrantedSection rows={[granted('unknown', { statusKnown: false })]} kind="team" />);
    // The name is the row header. The cells are provider, owner and status.
    const cells = within(screen.getByTestId('granted-row')).getAllByRole('cell');
    expect(cells).toHaveLength(3);
    expect(cells[2]?.textContent).toBe('');
  });

  it('has a name for each table', () => {
    render(
      <>
        <GrantedSection rows={[granted('g1')]} kind="team" />
        <AvailableSection rows={[available('a1')]} kind="team" />
      </>,
    );
    expect(screen.getByRole('table', { name: 'Granted models' })).toBeDefined();
    expect(screen.getByRole('table', { name: 'Available models' })).toBeDefined();
  });
});
