// SPDX-License-Identifier: Apache-2.0
//
// The 404 view of the record pages (SMA-1163). It is the same for an unknown, a foreign, a removed and a
// malformed record id, so it does not tell which one. Next gives a not-found view no parameter.
import type { ReactElement } from 'react';
import { NotFoundView } from '@paigasus/app-shell';
import { LOGS_COPY } from './copy';

export default function RecordNotFound(): ReactElement {
  return <NotFoundView title={LOGS_COPY.notFoundTitle} body={LOGS_COPY.notFoundBody} back={{ href: '/gateway/overview', label: 'Back to the gateway overview' }} />;
}
