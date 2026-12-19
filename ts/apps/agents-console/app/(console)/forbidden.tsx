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
import type { ReactElement } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import { ErrorState } from '@paigasus/ui';
import { FORBIDDEN_VIEW_CORRELATION, requestCorrelationId } from '@paigasus/console-core';
import { PRESENTATION_COPY } from '../_components/error-copy';
import { CorrelationReference } from '../_components/error-reference';

export default async function Forbidden(): Promise<ReactElement> {
  const correlationId = FORBIDDEN_VIEW_CORRELATION === 'header' ? await requestCorrelationId() : null;
  return (
    <section className="p-8" data-testid="forbidden-view">
      <ErrorState title={PRESENTATION_COPY.forbidden.title} description={PRESENTATION_COPY.forbidden.body} />
      <CorrelationReference id={correlationId} />
      <ZoneLink href="/agents/overview" className="mt-4 inline-block text-sm underline">
        Back to the overview
      </ZoneLink>
    </section>
  );
}
