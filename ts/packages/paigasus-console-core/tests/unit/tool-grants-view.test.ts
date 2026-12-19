// SPDX-License-Identifier: Apache-2.0
//
// SMA-917: the pure mapping from a GetToolGrant answer to the view the console renders.
import { create } from '@bufbuild/protobuf';
import { timestampFromDate } from '@bufbuild/protobuf/wkt';
import { GetToolGrantResponseSchema } from '@paigasus/proto/iam';
import { ToolGrantEnforcement, ToolGrantLevel, ToolGrantNameState } from '@paigasus/sdk/iam/types';
import { describe, expect, it } from 'vitest';
import { enforcementOf, grantViewOf, subjectToPb, type ToolGrantSubjectRef } from '../../src/tool-grants';

const NODE: ToolGrantSubjectRef = { kind: 'node', prn: 'prn:pgs:iam:::team/x' };

describe('grantViewOf', () => {
  it('grant_view_maps_every_name_state', () => {
    const answer = create(GetToolGrantResponseSchema, {
      restricted: true,
      names: [
        { name: 'c', state: ToolGrantNameState.NOT_IN_CATALOG, blockedAt: ToolGrantLevel.ORG },
        { name: 'b', state: ToolGrantNameState.BLOCKED_ABOVE, blockedAt: ToolGrantLevel.TEAM },
        { name: 'a', state: ToolGrantNameState.EFFECTIVE },
      ],
    });
    expect(grantViewOf(answer, NODE).names).toEqual([
      { name: 'a', state: 'effective', blockedAt: null },
      { name: 'b', state: 'blocked-above', blockedAt: 'team' },
      { name: 'c', state: 'not-in-catalog', blockedAt: null },
    ]);
  });

  it('grant_view_maps_an_unspecified_name_state_to_blocked_above', () => {
    const answer = create(GetToolGrantResponseSchema, { restricted: true, names: [{ name: 'a', state: ToolGrantNameState.UNSPECIFIED }] });
    expect(grantViewOf(answer, NODE).names).toEqual([{ name: 'a', state: 'blocked-above', blockedAt: null }]);
  });

  it('grant_view_of_an_unrestricted_answer_has_no_set_by', () => {
    const view = grantViewOf(create(GetToolGrantResponseSchema, { restricted: false, revision: 0n }), NODE);
    expect(view).toMatchObject({ restricted: false, revision: '0', setBy: null, setAtLevel: null, updatedAt: null });
  });

  it('a_restricted_answer_carries_set_by_level_and_a_utc_date', () => {
    const answer = create(GetToolGrantResponseSchema, {
      restricted: true,
      revision: 3n,
      setBy: 'prn:pgs:iam:::principal/p',
      setAtLevel: ToolGrantLevel.PROJECT,
      updatedAt: timestampFromDate(new Date('2026-12-17T23:59:59Z')),
    });
    expect(grantViewOf(answer, NODE)).toMatchObject({ setBy: 'prn:pgs:iam:::principal/p', setAtLevel: 'project', updatedAt: '2026-12-17' });
  });

  it('grant_view_keeps_parent_new_not_selected', () => {
    const answer = create(GetToolGrantResponseSchema, {
      parentEffective: [
        { name: 'a', newNotSelected: false },
        { name: 'b', newNotSelected: true },
      ],
    });
    expect(grantViewOf(answer, NODE).parentEffective).toEqual([
      { name: 'a', newNotSelected: false },
      { name: 'b', newNotSelected: true },
    ]);
  });

  it('grant_view_turns_the_revision_into_a_string', () => {
    expect(grantViewOf(create(GetToolGrantResponseSchema, { restricted: true, revision: 7n }), NODE).revision).toBe('7');
  });
});

describe('enforcementOf', () => {
  it.each([
    [ToolGrantEnforcement.ENFORCED, 'enforced'],
    [ToolGrantEnforcement.LOG_ONLY, 'log-only'],
    [ToolGrantEnforcement.OFF, 'off'],
    [ToolGrantEnforcement.NO_TENANT_SET, 'no-tenant-set'],
    [ToolGrantEnforcement.UNSPECIFIED, 'enforced'],
  ] as const)('enforcement_of_maps_every_enum_value %#', (value, expected) => {
    expect(enforcementOf(value)).toBe(expected);
  });
});

describe('subjectToPb', () => {
  it('subject_to_pb_uses_the_oneof', () => {
    expect(subjectToPb(NODE)).toEqual({ subject: { case: 'nodePrn', value: 'prn:pgs:iam:::team/x' } });
    expect(subjectToPb({ kind: 'key', id: 'k1' })).toEqual({ subject: { case: 'apiKeyId', value: 'k1' } });
  });
});
