// SPDX-License-Identifier: Apache-2.0
//
// A SECTION read failed (spec § 6.1, second column): one part of a page, for example "All
// organizations" or a member list. SERVER component. It NEVER throws: the rest of the page still
// renders. A forbidden section shows the 403 inline, WITH the correlation id, because the
// PaigasusError is right here (unlike the page-level view, spec § 6.2).
import type { ReactElement } from 'react';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { SectionErrorView } from '@paigasus/app-shell';
import { errorTail } from './error-tail';
import { PRESENTATION_COPY } from './error-copy';

export async function SectionError({
  error,
  headingLevel = 3,
}: {
  readonly error: PaigasusError;
  /** The default 3 is for the body of a `SectionCard`, below its `h2`. */
  readonly headingLevel?: 2 | 3;
}): Promise<ReactElement> {
  const copy = PRESENTATION_COPY[error.presentation];
  const view = { presentation: error.presentation, title: copy.title, body: copy.body, headingLevel };
  if (error.presentation === 'disabled' || error.presentation === 'not-found') return <SectionErrorView {...view} tone="empty" />;
  return <SectionErrorView {...view} tail={await errorTail(error)} />;
}
