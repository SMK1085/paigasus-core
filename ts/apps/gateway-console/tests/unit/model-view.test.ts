// SPDX-License-Identifier: Apache-2.0
//
// The pure functions of the Models tab (SMA-1019 spec § 5.2): the price text and the one reason why
// a model is not usable.
import { describe, expect, it } from 'vitest';
import { notUsableReason, ownNotUsableReason, priceText } from '../../app/(console)/models/view';

const ORG = 'prn:pgs:iam:::organization/0190a100-0000-7000-8000-00000000000a';
const TEAM = 'prn:pgs:iam::0190a100-0000-7000-8000-00000000000a:team/0190a1b2-0000-7000-8000-0000000000a1';

describe('priceText', () => {
  it.each([
    [undefined, 'no price'],
    [null, 'no price'],
    ['3', '$3'],
    ['0', '$0'],
    ['0.25', '$0.25'],
  ] as const)('gives %s as %s', (price, text) => {
    expect(priceText(price)).toBe(text);
  });
});

const GRANTED = { name: 'claude-main', ownerScopePrn: ORG, disabled: false, keyDisabled: false };

describe('notUsableReason of a granted model', () => {
  it('is null when the same name of the same owner is available', () => {
    expect(notUsableReason(GRANTED, [{ name: 'claude-main', ownerScopePrn: ORG }])).toBeNull();
  });

  it('gives the disabled model first', () => {
    expect(notUsableReason({ ...GRANTED, disabled: true, keyDisabled: true }, [{ name: 'claude-main', ownerScopePrn: TEAM }])).toBe('The model is disabled.');
  });

  it('gives the disabled key before the name that another owner has', () => {
    expect(notUsableReason({ ...GRANTED, keyDisabled: true }, [{ name: 'claude-main', ownerScopePrn: TEAM }])).toBe('The key of this model is disabled.');
  });

  it('says that another model with this name takes its place', () => {
    expect(notUsableReason(GRANTED, [{ name: 'claude-main', ownerScopePrn: TEAM }])).toBe('Another model with this name takes its place here.');
  });

  it('says only that it is not usable now when no cause is known', () => {
    expect(notUsableReason(GRANTED, [])).toBe('Not usable now.');
  });

  it('says that another model takes its place when the scope has a model with this name', () => {
    expect(notUsableReason(GRANTED, [], new Set(['claude-main']))).toBe('Another model with this name takes its place here.');
    expect(notUsableReason(GRANTED, null, new Set(['claude-main']))).toBe('Another model with this name takes its place here.');
    expect(notUsableReason(GRANTED, [], new Set(['other']))).toBe('Not usable now.');
    expect(notUsableReason({ ...GRANTED, disabled: true }, [], new Set(['claude-main']))).toBe('The model is disabled.');
    expect(notUsableReason(GRANTED, [{ name: 'claude-main', ownerScopePrn: ORG }], new Set(['claude-main']))).toBeNull();
  });

  it('gives a disabled state also without the list of available models, and else nothing', () => {
    expect(notUsableReason({ ...GRANTED, disabled: true }, null)).toBe('The model is disabled.');
    expect(notUsableReason(GRANTED, null)).toBeNull();
  });
});

const OWN = { name: 'claude-main', ownerScopePrn: TEAM, disabled: false };

describe('ownNotUsableReason', () => {
  it('is null for an available model', () => {
    expect(ownNotUsableReason(OWN, { name: 'main', disabled: false }, [{ name: 'claude-main', ownerScopePrn: TEAM }])).toBeNull();
  });

  it('names the disabled key', () => {
    expect(ownNotUsableReason(OWN, { name: 'openai', disabled: true }, [])).toBe('The key "openai" is disabled.');
  });

  it('claims no cause when the keys are not loaded', () => {
    expect(ownNotUsableReason(OWN, null, [])).toBe('Not usable now.');
  });

  it('claims no cause when the key is active', () => {
    expect(ownNotUsableReason(OWN, { name: 'openai', disabled: false }, [])).toBe('Not usable now.');
  });

  it('never says that another model takes its place: in IAM the model of the scope wins', () => {
    expect(ownNotUsableReason(OWN, { name: 'openai', disabled: false }, [{ name: 'claude-main', ownerScopePrn: ORG }])).toBe('Not usable now.');
  });

  it('gives the disabled model first', () => {
    expect(ownNotUsableReason({ ...OWN, disabled: true }, { name: 'openai', disabled: true }, [])).toBe('The model is disabled.');
  });
});
