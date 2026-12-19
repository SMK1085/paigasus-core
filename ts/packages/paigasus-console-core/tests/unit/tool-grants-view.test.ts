// SPDX-License-Identifier: Apache-2.0
//
// SMA-917: the pure mapping from a GetToolGrant answer to the view the console renders, and the time
// limit of the name lookup on fake timers.
import { create } from '@bufbuild/protobuf';
import { timestampFromDate } from '@bufbuild/protobuf/wkt';
import { BatchGetUsersResponseSchema, GetToolGrantResponseSchema } from '@paigasus/proto/iam';
import { ToolGrantEnforcement, ToolGrantLevel, ToolGrantNameState } from '@paigasus/sdk/iam/types';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ErrorDomain, ErrorReason } from '@paigasus/sdk/errors';
import type { MayI } from '../../src/authorize';
import { organizationPrn, projectPrn } from '../../src/prn-tenancy';
import {
  enforcementOf,
  grantViewOf,
  loadToolGrant,
  putToolGrantForm,
  SET_BY_LOOKUP_TIMEOUT_MS,
  subjectToPb,
  TOOL_POLICIES_CAPABILITY,
  toolGrantRejection,
  type ToolGrantDeps,
  type ToolGrantSubjectRef,
} from '../../src/tool-grants';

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
    expect(view).toMatchObject({ restricted: false, revision: '0', setBy: null, setByLabel: null, setAtLevel: null, updatedAt: null });
  });

  it('a_restricted_answer_carries_set_by_level_and_a_utc_date', () => {
    const answer = create(GetToolGrantResponseSchema, {
      restricted: true,
      revision: 3n,
      setBy: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e1',
      setAtLevel: ToolGrantLevel.PROJECT,
      updatedAt: timestampFromDate(new Date('2026-12-17T23:59:59Z')),
    });
    expect(grantViewOf(answer, NODE)).toMatchObject({
      setBy: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e1',
      setByLabel: 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e1',
      setAtLevel: 'project',
      updatedAt: '2026-12-17',
    });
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

describe('toolGrantRejection', () => {
  const entry = (reason: string) => ({ reason, message: `IAM says ${reason}` });

  it('rejection_priority_picks_subject_invalid_before_exceeds_parent', () => {
    const error = toolGrantRejection([entry('tool-grant-exceeds-parent'), entry('tool-grant-subject-invalid')]);
    expect(error.rawReason).toBe('tool-grant-subject-invalid');
    expect(toolGrantRejection([entry('tool-grant-set-too-large'), entry('tool-grant-unknown-tool'), entry('x-other')]).rawReason).toBe('tool-grant-unknown-tool');
    expect(toolGrantRejection([entry('x-other'), entry('x-second')]).rawReason).toBe('x-other');
  });

  it('a_rejection_error_is_a_complete_paigasus_error', () => {
    const error = toolGrantRejection([entry('tool-grant-exceeds-parent')]);
    expect(error).toMatchObject({
      presentation: 'invalid-input',
      domain: ErrorDomain.IAM,
      rawDomain: 'iam.paigasus.io',
      rawReason: 'tool-grant-exceeds-parent',
      correlationId: null,
      requestId: null,
      retryable: false,
      metadata: {},
    });
    expect(error.reason).toBe(ErrorReason.TOOL_GRANT_EXCEEDS_PARENT);
    expect(error.message).toBe('IAM refused the change.');
    expect(error.message).not.toContain('IAM says');
    expect(structuredClone(error)).toEqual(error);
  });

  it('an_unknown_rejection_reason_keeps_the_raw_reason', () => {
    const error = toolGrantRejection([entry('x-new')]);
    expect(error.reason).toBeNull();
    expect(error.rawReason).toBe('x-new');
  });

  it('an_empty_list_is_generic', () => {
    expect(toolGrantRejection([])).toMatchObject({ presentation: 'generic', domain: null });
  });
});

describe('putToolGrantForm', () => {
  const base = { grant: { subjectKind: 'node', subject: 'prn:pgs:iam:::team/x' }, expectedRevision: '3', names: ['a'] };

  it('put_form_refuses_a_bad_revision_and_a_bad_key_id', () => {
    for (const expectedRevision of ['-1', 'abc', '18446744073709551616', '']) {
      expect(putToolGrantForm.safeParse({ ...base, expectedRevision }).success).toBe(false);
    }
    expect(putToolGrantForm.safeParse({ ...base, expectedRevision: '18446744073709551615' }).success).toBe(true);
    expect(putToolGrantForm.safeParse({ ...base, grant: { subjectKind: 'key', subject: 'not-a-uuid' } }).success).toBe(false);
    expect(putToolGrantForm.safeParse({ ...base, grant: { subjectKind: 'key', subject: '0190a1b2-0000-7000-8000-0000000000a1' } }).success).toBe(true);
  });

  it('put_form_accepts_an_empty_name_list', () => {
    expect(putToolGrantForm.safeParse({ ...base, names: [] }).success).toBe(true);
  });
});

describe('loadToolGrant: the time limit of the name lookup', () => {
  const ORG = '0190a100-0000-7000-8000-00000000000a';
  const PROJECT_PRN = projectPrn(ORG, '0190a1c3-0000-7000-8000-0000000000a1');
  const SAVER = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e1';
  const params = { subject: { kind: 'node', prn: PROJECT_PRN }, managePrn: organizationPrn(ORG), writable: true } as const;
  const after = <T>(ms: number, run: () => T): Promise<T> =>
    new Promise((resolve, reject) => {
      setTimeout(() => {
        try {
          resolve(run());
        } catch (error) {
          reject(error instanceof Error ? error : new Error('not an error'));
        }
      }, ms);
    });
  const boom = (): never => {
    throw new Error('a bug, not an answer of IAM');
  };

  type BatchGetUsers = ToolGrantDeps['users']['batchGetUsers'];
  const named: BatchGetUsers = () => Promise.resolve(create(BatchGetUsersResponseSchema, { users: [{ prn: SAVER, displayName: 'Ada Admin' }] }));

  /** `question` answers ListMemberships. The other question of the view gets its answer at once. */
  function load(question: () => Promise<boolean>, lookup: BatchGetUsers = named) {
    const batchGetUsers = vi.fn<BatchGetUsers>(lookup);
    const mayI: MayI = (action) => (action === 'ListMemberships' ? question() : Promise.resolve(true));
    const started = performance.now();
    const done = loadToolGrant(
      {
        toolPolicies: { getToolGrant: () => Promise.resolve(create(GetToolGrantResponseSchema, { restricted: true, revision: 2n, setBy: SAVER })) },
        users: { batchGetUsers },
        callerPrn: null,
        mayI,
        iam: { state: 'available', service: 'iam', descriptor: { service: 'iam', version: '1', capabilities: [TOOL_POLICIES_CAPABILITY] }, capabilities: [TOOL_POLICIES_CAPABILITY] },
      },
      params,
    ).then((view) => ({ view, took: performance.now() - started }));
    return { done, batchGetUsers };
  }

  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('a_question_that_never_ends_gives_the_prn_at_the_limit_and_no_user_call', async () => {
    const { done, batchGetUsers } = load(() => new Promise(() => undefined));
    await vi.advanceTimersByTimeAsync(SET_BY_LOOKUP_TIMEOUT_MS);
    await expect(done).resolves.toMatchObject({ view: { kind: 'ok', setByLabel: SAVER, canManage: true }, took: SET_BY_LOOKUP_TIMEOUT_MS });
    expect(batchGetUsers).not.toHaveBeenCalled();
    expect(vi.getTimerCount()).toBe(0);
  });

  it('an_answer_after_the_limit_makes_no_user_call', async () => {
    const { done, batchGetUsers } = load(() => after(SET_BY_LOOKUP_TIMEOUT_MS + 500, () => true));
    await vi.runAllTimersAsync();
    await expect(done).resolves.toMatchObject({ view: { setByLabel: SAVER }, took: SET_BY_LOOKUP_TIMEOUT_MS });
    expect(batchGetUsers).not.toHaveBeenCalled();
  });

  it('the_user_call_gets_only_the_time_that_the_question_left', async () => {
    const { done, batchGetUsers } = load(
      () => after(1500, () => true),
      () => new Promise(() => undefined),
    );
    await vi.advanceTimersByTimeAsync(SET_BY_LOOKUP_TIMEOUT_MS);
    await expect(done).resolves.toMatchObject({ view: { setByLabel: SAVER }, took: SET_BY_LOOKUP_TIMEOUT_MS });
    expect(batchGetUsers).toHaveBeenCalledExactlyOnceWith({ scopePrn: organizationPrn(ORG), principalPrns: [SAVER] }, { timeoutMs: SET_BY_LOOKUP_TIMEOUT_MS - 1500 });
  });

  it('a_name_in_time_shows_and_leaves_no_timer', async () => {
    const { done } = load(() => after(100, () => true));
    await vi.advanceTimersByTimeAsync(100);
    await expect(done).resolves.toMatchObject({ view: { setByLabel: 'Ada Admin' }, took: 100 });
    expect(vi.getTimerCount()).toBe(0);
  });

  it('a_thrown_error_in_either_step_gives_the_prn_and_leaves_no_timer', async () => {
    const question = load(() => Promise.reject(new Error('a bug, not an answer of IAM')));
    await expect(question.done).resolves.toMatchObject({ view: { kind: 'ok', setByLabel: SAVER } });
    const lookup = load(() => Promise.resolve(true), boom);
    await expect(lookup.done).resolves.toMatchObject({ view: { kind: 'ok', setByLabel: SAVER } });
    expect(vi.getTimerCount()).toBe(0);
  });

  it('a_failure_after_the_limit_is_not_an_unhandled_rejection', async () => {
    const unhandled = vi.fn();
    process.on('unhandledRejection', unhandled);
    try {
      const { done } = load(() => after(SET_BY_LOOKUP_TIMEOUT_MS + 500, boom));
      await vi.runAllTimersAsync();
      await expect(done).resolves.toMatchObject({ view: { setByLabel: SAVER }, took: SET_BY_LOOKUP_TIMEOUT_MS });
      // Node reports an unhandled rejection after the microtasks, so give it one real turn.
      vi.useRealTimers();
      await new Promise((resolve) => setImmediate(resolve));
      expect(unhandled).not.toHaveBeenCalled();
    } finally {
      process.off('unhandledRejection', unhandled);
    }
  });
});
