// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { agentPrn, parseAgentPrn } from '../../src/agent-prn';

const ORG = '0190a100-0000-7000-8000-00000000000a';
const AGENT = '0190a100-0000-7000-8000-0000000000a1';

describe('agent PRN', () => {
  it('builds the canonical form and reads it back', () => {
    const prn = agentPrn(ORG, AGENT);
    expect(prn).toBe(`prn:pgs:agents::${ORG}:agent/${AGENT}`);
    expect(parseAgentPrn(prn)).toEqual({ orgId: ORG, agentId: AGENT });
  });

  it('gives null for another service, resource type, region or an empty org', () => {
    expect(parseAgentPrn(`prn:pgs:iam::${ORG}:agent/${AGENT}`)).toBeNull();
    expect(parseAgentPrn(`prn:pgs:agents::${ORG}:inbox/${AGENT}`)).toBeNull();
    expect(parseAgentPrn(`prn:pgs:agents:eu-1:${ORG}:agent/${AGENT}`)).toBeNull();
    expect(parseAgentPrn(`prn:pgs:agents:::agent/${AGENT}`)).toBeNull();
    expect(parseAgentPrn('')).toBeNull();
  });

  it('gives null when the organization or the agent id is not a UUID', () => {
    expect(parseAgentPrn(`prn:pgs:agents::acme:agent/${AGENT}`)).toBeNull();
    expect(parseAgentPrn(`prn:pgs:agents::${ORG}:agent/abc`)).toBeNull();
  });

  it('refuses an id that is not a UUID', () => {
    expect(() => agentPrn('x', AGENT)).toThrow(TypeError);
  });
});
