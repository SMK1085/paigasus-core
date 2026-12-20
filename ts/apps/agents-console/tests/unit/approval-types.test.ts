// SPDX-License-Identifier: Apache-2.0
//
// @paigasus/console-core does not depend on @paigasus/ui, so it defines its own ApprovalViewData
// and ApprovalFailure. This file sees both packages and proves by the type checker that the two
// definitions fit: each way for the failure kinds, and one way for the view. A drift fails `tsc`.
import type { ApprovalFailure, ApprovalViewData } from '@paigasus/console-core';
import type { ApprovalView, FailureKind } from '@paigasus/ui';
import { expect, expectTypeOf, it } from 'vitest';

it('ApprovalViewData is assignable to ApprovalView, and the other way', () => {
  expectTypeOf<ApprovalViewData>().toMatchTypeOf<ApprovalView>();
  expectTypeOf<ApprovalView>().toMatchTypeOf<ApprovalViewData>();
  const fromCore = (value: ApprovalViewData): ApprovalView => value;
  const toCore = (value: ApprovalView): ApprovalViewData => value;
  expect([typeof fromCore, typeof toCore]).toEqual(['function', 'function']);
});

it('ApprovalFailure and FailureKind are the same union', () => {
  expectTypeOf<ApprovalFailure>().toEqualTypeOf<FailureKind>();
  const fromCore = (value: ApprovalFailure): FailureKind => value;
  const toCore = (value: FailureKind): ApprovalFailure => value;
  expect([typeof fromCore, typeof toCore]).toEqual(['function', 'function']);
});
