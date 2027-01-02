// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { capabilityWireKey } from './capability.js';
import { Capability, ServiceInfoService } from './generated/paigasus/common/v1/service_info_pb.js';

describe('capabilityWireKey', () => {
  it('spells the ADR-0020 keys exactly', () => {
    expect(capabilityWireKey(Capability.IAM_AUTHZ_CEDAR)).toBe('iam.authz.cedar');
    expect(capabilityWireKey(Capability.IAM_APIKEYS)).toBe('iam.apikeys');
    expect(capabilityWireKey(Capability.IAM_AUDIT)).toBe('iam.audit');
    expect(capabilityWireKey(Capability.GATEWAY_CHAT_STREAM)).toBe('gateway.chat.stream');
    // SMA-629 D3: one segment, not "iam.dead.letters".
    expect(capabilityWireKey(Capability.IAM_DEADLETTERS)).toBe('iam.deadletters');
    // SMA-633: three segments, not "iam.authngrants".
    expect(capabilityWireKey(Capability.IAM_AUTHN_GRANTS)).toBe('iam.authn.grants');
    expect(capabilityWireKey(Capability.IAM_TOOL_POLICIES)).toBe('iam.tool.policies');
    expect(capabilityWireKey(Capability.GATEWAY_DECISION_TRACE)).toBe('gateway.decision.trace');
    expect(capabilityWireKey(Capability.AGENTS_REGISTRY)).toBe('agents.registry');
    // SMA-930: two segments.
    expect(capabilityWireKey(Capability.IAM_INVITATIONS)).toBe('iam.invitations');
    expect(capabilityWireKey(Capability.AGENTS_OPERATIONS)).toBe('agents.operations');
    expect(capabilityWireKey(Capability.AGENTS_APPROVALS)).toBe('agents.approvals');
    expect(capabilityWireKey(Capability.AGENTS_MEMORY)).toBe('agents.memory');
    expect(capabilityWireKey(Capability.AGENTS_TIMERS)).toBe('agents.timers');
    // SMA-974: three segments, not "iam.invitationlinks".
    expect(capabilityWireKey(Capability.IAM_INVITATION_LINKS)).toBe('iam.invitation.links');
    // SMA-986: two segments.
    expect(capabilityWireKey(Capability.IAM_MODELS)).toBe('iam.models');
    expect(capabilityWireKey(Capability.AGENTS_AUTHORING)).toBe('agents.authoring');
    // Three segments, not "gateway.credentialtest".
    expect(capabilityWireKey(Capability.GATEWAY_CREDENTIAL_TEST)).toBe('gateway.credential.test');
    expect(capabilityWireKey(Capability.AGENTS_EXTERNAL)).toBe('agents.external');
    expect(capabilityWireKey(Capability.GATEWAY_USAGE)).toBe('gateway.usage');
    // SMA-1120: three segments.
    expect(capabilityWireKey(Capability.IAM_AUTHZ_GUARDS)).toBe('iam.authz.guards');
    // SMA-1045: three segments.
    expect(capabilityWireKey(Capability.AGENTS_EXTERNAL_CREDENTIAL)).toBe('agents.external.credential');
    // SMA-1179: three segments.
    expect(capabilityWireKey(Capability.GATEWAY_USAGE_EXPORT)).toBe('gateway.usage.export');
  });

  it('has no wire key for the zero sentinel', () => {
    expect(capabilityWireKey(Capability.UNSPECIFIED)).toBeUndefined();
  });

  it('has no wire key for a number the enum does not know', () => {
    // Realistic, not just defensive: a newer service can advertise a
    // capability this build's generated enum predates.
    expect(capabilityWireKey(99 as Capability)).toBeUndefined();
  });

  it('covers exactly the registered capabilities', () => {
    // Guards against a new capability being registered without a corresponding
    // assertion above. 24 members: UNSPECIFIED plus 23 keys.
    const members = Object.values(Capability).filter((v) => typeof v === 'number');
    expect(members).toHaveLength(24);
  });

  it('produces keys matching the documented grammar for every non-sentinel capability', () => {
    const members = Object.values(Capability).filter((v): v is Capability => typeof v === 'number');
    for (const capability of members) {
      if (capability === Capability.UNSPECIFIED) {
        continue;
      }
      const key = capabilityWireKey(capability);
      expect(key).toMatch(/^[a-z][a-z0-9]*(\.[a-z0-9]+)*$/);
    }
  });
});

describe('generated ServiceInfoService', () => {
  it('is declared in paigasus.common.v1', () => {
    expect(ServiceInfoService.typeName).toBe('paigasus.common.v1.ServiceInfoService');
  });
});
