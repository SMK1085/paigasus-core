// SPDX-License-Identifier: Apache-2.0
//
// SMA-630 spec § 4.5 (D8), SMA-636 spec § 5.7. An app may not import @paigasus/proto, so the
// loaders and the e2e worlds can name a node status or an API key status only through this
// guard-free entry. Each must be the registry enum ITSELF, as a runtime value, or a screen compares
// against a copy that can drift.
import {
  ApiKeyStatus as ProtoApiKeyStatus,
  InvitationFailure as ProtoInvitationFailure,
  InvitationState as ProtoInvitationState,
  ModelApiSupport as ProtoModelApiSupport,
  ModelProvider as ProtoModelProvider,
  ModelState as ProtoModelState,
  NodeStatus as ProtoNodeStatus,
  PrincipalKind as ProtoPrincipalKind,
} from '@paigasus/proto/iam';
import { describe, expect, it } from 'vitest';

import { ApiKeyStatus, InvitationFailure, InvitationState, ModelApiSupport, ModelProvider, ModelState, NodeStatus, PrincipalKind } from '../src/iam/types.js';

describe('the guard-free ./iam/types entry', () => {
  it('re-exports NodeStatus as a runtime value', () => {
    expect(NodeStatus.UNSPECIFIED).toBe(0);
    expect(NodeStatus.ACTIVE).toBe(1);
    expect(NodeStatus.ARCHIVED).toBe(2);
  });

  it('re-exports the registry enum object, not a copy', () => {
    expect(NodeStatus).toBe(ProtoNodeStatus);
  });

  it('re-exports ApiKeyStatus as the registry enum object (SMA-636)', () => {
    expect(ApiKeyStatus.UNSPECIFIED).toBe(0);
    expect(ApiKeyStatus.ACTIVE).toBe(1);
    expect(ApiKeyStatus.REVOKED).toBe(2);
    expect(ApiKeyStatus).toBe(ProtoApiKeyStatus);
  });

  it('re-exports PrincipalKind as the registry enum object (SMA-676)', () => {
    expect(PrincipalKind.UNSPECIFIED).toBe(0);
    expect(PrincipalKind.USER).toBe(1);
    expect(PrincipalKind.SERVICE_ACCOUNT).toBe(2);
    expect(PrincipalKind).toBe(ProtoPrincipalKind);
  });

  it('re-exports InvitationState and InvitationFailure as the registry enum objects (SMA-930)', () => {
    expect(InvitationState.PENDING).toBe(1);
    expect(InvitationState.EXPIRED).toBe(2);
    expect(InvitationState.FAILED).toBe(3);
    expect(InvitationState).toBe(ProtoInvitationState);
    expect(InvitationFailure.EMAIL_NOT_VERIFIED).toBe(1);
    expect(InvitationFailure.USER_EXISTS).toBe(6);
    expect(InvitationFailure).toBe(ProtoInvitationFailure);
  });

  it('re-exports ModelProvider and ModelState as the registry enum objects (SMA-1019)', () => {
    expect(ModelProvider.ANTHROPIC).toBe(1);
    expect(ModelProvider.OPENAI).toBe(2);
    expect(ModelProvider.OPENAI_COMPATIBLE).toBe(3);
    expect(ModelState.ACTIVE).toBe(1);
    expect(ModelState.DISABLED).toBe(2);
    expect(ModelProvider).toBe(ProtoModelProvider);
    expect(ModelState).toBe(ProtoModelState);
  });

  it('re-exports ModelApiSupport as the registry enum object (SMA-1030)', () => {
    expect(ModelApiSupport.UNSPECIFIED).toBe(0);
    expect(ModelApiSupport.CHAT_COMPLETIONS).toBe(1);
    expect(ModelApiSupport.RESPONSES).toBe(2);
    expect(ModelApiSupport.BOTH).toBe(3);
    expect(ModelApiSupport).toBe(ProtoModelApiSupport);
  });
});
