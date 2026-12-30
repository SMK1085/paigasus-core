// SPDX-License-Identifier: Apache-2.0
//
// The view of an access page for a degraded IAM, as on the Audit page (SMA-1117). No IAM call was made.
import type { ReactElement } from 'react';
import { ConsolePage } from '@paigasus/app-shell';
import { ErrorState, PageHeader } from '@paigasus/ui';
import { PRESENTATION_COPY } from '../../_components/error-copy';

export function AccessDegraded({
  title,
  crumbs,
  testId,
}: {
  readonly title: string;
  readonly crumbs: readonly { readonly label: string; readonly href?: string }[];
  readonly testId: string;
}): ReactElement {
  return (
    <ConsolePage crumbs={[...crumbs]} className="gap-6" data-testid={testId} header={<PageHeader title={title} />}>
      <ErrorState title={PRESENTATION_COPY.degraded.title} description={PRESENTATION_COPY.degraded.body} />
    </ConsolePage>
  );
}
