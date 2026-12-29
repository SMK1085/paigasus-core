// SPDX-License-Identifier: Apache-2.0
//
// The read of one SECTION of a page failed. SERVER component. It NEVER throws, so the rest of the page
// still renders. A caller AWAITS it as a function (see error-tail.tsx).
import type { ReactElement } from 'react';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { EmptyState, ErrorState } from '@paigasus/ui';
import { errorTail } from './error-tail';
import { PRESENTATION_COPY } from './error-copy';

export async function SectionError({ error }: { error: PaigasusError }): Promise<ReactElement> {
  const copy = PRESENTATION_COPY[error.presentation];
  if (error.presentation === 'disabled' || error.presentation === 'not-found') {
    return (
      <div data-testid="section-error" data-presentation={error.presentation}>
        <EmptyState title={copy.title} description={copy.body} headingLevel={3} />
      </div>
    );
  }
  return (
    <div data-testid="section-error" data-presentation={error.presentation}>
      <ErrorState title={copy.title} description={copy.body} />
      {await errorTail(error)}
    </div>
  );
}
