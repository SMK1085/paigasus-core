// SPDX-License-Identifier: Apache-2.0
//
// The rows of the Models tab (SMA-1019 spec § 5.2). The tab is read only here: no control.
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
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

describe('KeysSection', () => {
  it('shows the name, the provider, the hint, the state and the number of models', () => {
    const html = renderToStaticMarkup(<KeysSection rows={[KEY]} showUsedBy />);
    for (const text of ['anthropic-main', 'Anthropic', 'ends in x4Qz', 'Active', 'Used by 2 models']) expect(html).toContain(text);
    expect(html).not.toContain('<button');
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
    expect(html).toContain('key: anthropic-main');
    expect(html).toContain('2 grants');
    expect(html).not.toContain('<button');
  });

  it.each([
    ['chat_completions', 'Chat Completions'],
    ['responses', 'Responses'],
    ['both', 'Chat Completions and Responses'],
  ] as const)('shows the supported API of an OpenAI model: %s', (apiSupport, label) => {
    const html = renderToStaticMarkup(<ModelsSection rows={[{ ...MODEL, provider: 'openai', vendorModel: 'gpt-6', apiSupport }]} />);
    expect(html).toContain(`<span>${label}</span>`);
  });

  it('shows no supported API for an Anthropic model', () => {
    const html = renderToStaticMarkup(<ModelsSection rows={[MODEL]} />);
    expect(html).not.toContain('Chat Completions');
    expect(html).not.toContain('Responses');
  });

  it('shows the reason and no key name and no grant count when they are not known', () => {
    const html = renderToStaticMarkup(<ModelsSection rows={[{ ...MODEL, provider: null, keyName: null, grantCount: null, notUsable: 'Not usable now.' }]} />);
    expect(html).toContain('Not usable now.');
    expect(html).not.toContain('key:');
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
