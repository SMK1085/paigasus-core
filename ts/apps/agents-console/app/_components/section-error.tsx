// SPDX-License-Identifier: Apache-2.0
//
// The read of one SECTION of a page failed. SERVER component: the adapter of this app for
// SectionErrorView. It NEVER throws, so the rest of the page still renders. A caller AWAITS it as a
// function (see error-tail.tsx).
import type { ReactElement } from 'react';
import { SectionErrorView } from '@paigasus/app-shell';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { errorTail } from './error-tail';
import { PRESENTATION_COPY } from './error-copy';

export async function SectionError({ error, headingLevel = 3 }: { error: PaigasusError; headingLevel?: 2 | 3 }): Promise<ReactElement> {
  const copy = PRESENTATION_COPY[error.presentation];
  const empty = error.presentation === 'disabled' || error.presentation === 'not-found';
  return (
    <SectionErrorView
      presentation={error.presentation}
      title={copy.title}
      body={copy.body}
      tone={empty ? 'empty' : 'error'}
      headingLevel={headingLevel}
      tail={empty ? undefined : await errorTail(error)}
    />
  );
}
