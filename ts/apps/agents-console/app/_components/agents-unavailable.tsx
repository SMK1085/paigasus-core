// SPDX-License-Identifier: Apache-2.0
//
// The state of a page when the agent host cannot serve the agent registry. A retry does not help
// when the host answers but is too old, so the text does not tell the user to retry.
import type { ReactElement } from 'react';
import { EmptyState } from '@paigasus/ui';

export const AGENTS_UNAVAILABLE_DESCRIPTION = 'The agent host does not answer, or its version is too old for this page. If this continues, ask your administrator.';

export function AgentsUnavailable(): ReactElement {
  return <EmptyState title="Agents are not available" description={AGENTS_UNAVAILABLE_DESCRIPTION} />;
}
