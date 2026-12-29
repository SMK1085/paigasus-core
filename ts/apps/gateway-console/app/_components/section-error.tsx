// SPDX-License-Identifier: Apache-2.0
//
// A SECTION read failed: the service accounts or the Projects list of a settings page (SMA-636).
// SERVER component. It NEVER throws: the rest of the page still renders. Its callers AWAIT it as a
// function (see error-tail.tsx), so a page returns a fully resolved tree. The markup is in
// @paigasus/app-shell (SMA-1111). The default heading level is 3, below the h2 of a SectionCard.
import type { ReactElement } from 'react';
import { SectionErrorView } from '@paigasus/app-shell';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { errorTail } from './error-tail';
import { PRESENTATION_COPY } from './error-copy';

export async function SectionError({ error, headingLevel = 3 }: { error: PaigasusError; headingLevel?: 2 | 3 }): Promise<ReactElement> {
  const copy = PRESENTATION_COPY[error.presentation];
  if (error.presentation === 'disabled' || error.presentation === 'not-found') {
    return <SectionErrorView presentation={error.presentation} tone="empty" headingLevel={headingLevel} title={copy.title} body={copy.body} />;
  }
  return <SectionErrorView presentation={error.presentation} headingLevel={headingLevel} title={copy.title} body={copy.body} tail={await errorTail(error)} />;
}
