// SPDX-License-Identifier: Apache-2.0
//
// The state of the approval page (SMA-795): what the loader gives the page. The shared view types
// and texts are in @paigasus/ui.
import type { ApprovalView, FailureKind, Phase } from '@paigasus/ui';

export type ApprovalPageState =
  { readonly kind: 'approval'; readonly approval: ApprovalView; readonly phase: Phase } | { readonly kind: 'failure'; readonly failure: FailureKind; readonly correlationId: string | null };
