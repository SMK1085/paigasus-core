// SPDX-License-Identifier: Apache-2.0
//
// lib/agent-prn.ts over the kernel. The canonical form is the one that paigasus-agent-host-core
// ids.rs pins: `prn:pgs:agents::<org uuid>:agent/<agent uuid>`.
import { describe, expect, it } from 'vitest';
import { agentPrn, uuidOfPrn } from '../../lib/agent-prn';

const ORG = '0190a100-0000-7000-8000-00000000000a';
const AGENT = '0190a100-0000-7000-8000-0000000000a1';

describe('agentPrn', () => {
  it('builds the canonical PRN of the agent host', () => {
    expect(agentPrn(ORG, AGENT)).toBe(`prn:pgs:agents::${ORG}:agent/${AGENT}`);
  });

  it('lower-cases the ids', () => {
    expect(agentPrn(ORG.toUpperCase(), AGENT.toUpperCase())).toBe(`prn:pgs:agents::${ORG}:agent/${AGENT}`);
  });

  it('refuses an id that is not a UUID', () => {
    expect(() => agentPrn('x', AGENT)).toThrow(TypeError);
    expect(() => agentPrn(ORG, 'x')).toThrow(TypeError);
  });
});

describe('uuidOfPrn', () => {
  it('reads the agent id of an agent PRN', () => {
    expect(uuidOfPrn(agentPrn(ORG, AGENT))).toBe(AGENT);
  });

  it.each([
    ['an empty text', ''],
    ['text that is not a PRN', 'not-a-prn'],
    ['an IAM organization PRN', `prn:pgs:iam:::organization/${ORG}`],
    ['an agent PRN of the service iam', `prn:pgs:iam::${ORG}:agent/${AGENT}`],
    ['an inbox PRN', `prn:pgs:agents::${ORG}:inbox/${AGENT}`],
    ['an agent PRN with a region', `prn:pgs:agents:eu-1:${ORG}:agent/${AGENT}`],
    ['an agent PRN with no org', `prn:pgs:agents:::agent/${AGENT}`],
    ['a PRN that is too long', `prn:pgs:agents::${ORG}:agent/${AGENT}${'a'.repeat(600)}`],
  ])('gives null for %s', (_label, prn) => {
    expect(uuidOfPrn(prn)).toBeNull();
  });
});
