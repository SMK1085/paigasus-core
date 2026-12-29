// SPDX-License-Identifier: Apache-2.0
//
// The 403 view. Next renders it, with HTTP 403, when a page under (console)
// calls forbidden() — PageError does that for a `forbidden` presentation. It renders INSIDE the
// (console) layout, so the shell stays. It needs
// experimental.authInterrupts (next.config.ts).
//
// It shows a fixed title, the correlation id of the request and a way back. It never shows the
// message of a service. forbidden() takes no argument, so the id comes from the request header that
// proxy.ts set. The log lines of this app hold the same id. FORBIDDEN_VIEW_CORRELATION records
// whether that route works (@paigasus/console-core's correlation.ts); under 'fallback' the view
// shows no id.
import type { Metadata } from 'next';
import type { ReactElement } from 'react';
import { ForbiddenView } from '@paigasus/app-shell';
import { FORBIDDEN_VIEW_CORRELATION, requestCorrelationId } from '@paigasus/console-core';
import { PRESENTATION_COPY } from '../_components/error-copy';

export const metadata: Metadata = { title: 'Access denied' };

export default async function Forbidden(): Promise<ReactElement> {
  const correlationId = FORBIDDEN_VIEW_CORRELATION === 'header' ? await requestCorrelationId() : null;
  return (
    <ForbiddenView title={PRESENTATION_COPY.forbidden.title} body={PRESENTATION_COPY.forbidden.body} correlationId={correlationId} back={{ href: '/agents/overview', label: 'Back to the overview' }} />
  );
}
