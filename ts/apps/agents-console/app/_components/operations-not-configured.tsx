// SPDX-License-Identifier: Apache-2.0
//
// The state of a page when the agent host answers but has no `agents.operations`: an older host. A retry
// does not help, so the text does not tell the user to retry.
import type { ReactElement } from 'react';
import { EmptyState } from '@paigasus/ui';

export const OPERATIONS_NOT_CONFIGURED_TITLE = 'Inboxes are not configured on this host';
export const OPERATIONS_NOT_CONFIGURED_DESCRIPTION = 'The version of the agent host is too old for this page. Ask your administrator.';

export function OperationsNotConfigured(): ReactElement {
  return <EmptyState title={OPERATIONS_NOT_CONFIGURED_TITLE} description={OPERATIONS_NOT_CONFIGURED_DESCRIPTION} />;
}
