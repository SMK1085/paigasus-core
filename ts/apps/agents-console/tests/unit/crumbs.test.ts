// SPDX-License-Identifier: Apache-2.0
//
// lib/crumbs.ts: the trails of the pages of one organization, and the name of the organization.
import { describe, expect, it } from 'vitest';
import { agentLabel, agentsCrumbs, homeCrumb, inboxLabel, inboxesCrumbs, orgCrumbs, orgNameOf } from '../../lib/crumbs';

const ORG = '0190a100-0000-7000-8000-00000000000a';
const OTHER = '0190a100-0000-7000-8000-00000000000b';

const scopes = (orgId: string): Parameters<typeof orgNameOf>[0] => ({
  ok: true,
  value: { entries: [{ kind: 'organization', prn: `prn:pgs:iam::${orgId}:organization/${orgId}`, orgId, label: 'Acme', lifecycle: null, denied: false }], hiddenCount: 0, grantsListed: true },
});

describe('the trails', () => {
  it('starts at Home', () => {
    expect(homeCrumb).toEqual({ label: 'Home', href: '/agents/overview' });
  });

  it('has Home and the organization', () => {
    expect(orgCrumbs(ORG, 'Acme')).toEqual([
      { label: 'Home', href: '/agents/overview' },
      { label: 'Acme', href: `/agents/orgs/${ORG}` },
    ]);
  });

  it('has Home, the organization and Agents', () => {
    expect(agentsCrumbs(ORG, 'Acme')).toEqual([
      { label: 'Home', href: '/agents/overview' },
      { label: 'Acme', href: `/agents/orgs/${ORG}` },
      { label: 'Agents', href: `/agents/orgs/${ORG}/agents` },
    ]);
  });
});

describe('the trail of the inbox list', () => {
  it('has Home, the organization and Inboxes', () => {
    expect(inboxesCrumbs(ORG, 'Acme')).toEqual([
      { label: 'Home', href: '/agents/overview' },
      { label: 'Acme', href: `/agents/orgs/${ORG}` },
      { label: 'Inboxes', href: `/agents/orgs/${ORG}/inboxes` },
    ]);
  });
});

describe('agentLabel', () => {
  it('removes each bidi control from an agent name', () => {
    expect(agentLabel('a\u202Eb')).toBe('ab');
    expect(agentLabel('\u2067a\u2069b\u202A')).toBe('ab');
  });
});

describe('inboxLabel', () => {
  it('isolates the agent name and adds the principal', () => {
    expect(inboxLabel('support', 'owner@example.test')).toBe('\u2068support\u2069 (owner@example.test)');
  });

  it('removes each bidi control from the agent name, so the name cannot end the isolate', () => {
    const controls = ['\u202A', '\u202B', '\u202C', '\u202D', '\u202E', '\u2066', '\u2067', '\u2068', '\u2069'];
    expect(inboxLabel(`a${controls.join('b')}c`, 'owner@example.test')).toBe(`\u2068a${'b'.repeat(controls.length - 1)}c\u2069 (owner@example.test)`);
  });
});

describe('orgNameOf', () => {
  it('gives the label of a listed organization, also with an upper-case id in the scopes', () => {
    expect(orgNameOf(scopes(ORG), ORG)).toBe('Acme');
    expect(orgNameOf(scopes(ORG.toUpperCase()), ORG)).toBe('Acme');
  });

  it('gives the UUID of an organization that is not listed', () => {
    expect(orgNameOf(scopes(ORG), OTHER)).toBe(OTHER);
  });
});
