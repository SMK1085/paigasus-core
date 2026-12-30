// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The tables of the Models tab (SMA-1019 spec § 5.2, SMA-1107 spec § 8). The sections are read only
// here: the only buttons are the sort headers and no control.
import { cleanup, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it } from 'vitest';
import { AvailableSection, GrantedSection, KeysSection, ModelsSection } from '../../app/_components/model-sections';
import type { KeyRow, ModelRowView } from '../../app/(console)/models/view';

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
