// SPDX-License-Identifier: Apache-2.0
//
// The report of a usage page failed (SMA-1149). SERVER component. The page head and the filter bar
// stay. The text names no service and repeats no message of the gateway. Its caller AWAITS it as a
// function (see error-tail.tsx).
import type { ReactElement } from 'react';
import { SectionErrorView } from '@paigasus/app-shell';
import type { PaigasusError } from '@paigasus/sdk/errors';
import { errorTail } from '../../_components/error-tail';
import { USAGE_COPY } from './copy';

export async function UsageSectionError({ error }: { readonly error: PaigasusError }): Promise<ReactElement> {
  const body = error.presentation === 'degraded' ? USAGE_COPY.notAnswering : USAGE_COPY.failed;
  return <SectionErrorView presentation={error.presentation} headingLevel={2} title={USAGE_COPY.errorTitle} body={body} tail={await errorTail(error)} />;
}
