// SPDX-License-Identifier: Apache-2.0
//
// The console's own client for `GET /v1/decisions/trace` (SMA-802 spec § 5.9). It lives here and
// not in @paigasus/sdk: the export is a console feature and the SDK has no use for it. It returns
// the raw `Response`, so the route can pass a 200 body on as a stream with no buffering.
import 'server-only';

/** Longer than the gateway's own wait for the export stage and its IAM calls. Covers the response HEAD only. */
export const DECISION_TRACE_HEADER_TIMEOUT_MS = 75_000;

export type TraceQuery = { org: string; since: string; until: string; principal?: string | undefined; apiKey?: string | undefined };

export function fetchDecisionTrace(baseUrl: string, bearer: string, query: TraceQuery, correlationId: string | null, signal: AbortSignal): Promise<Response> {
  let url = `${baseUrl.replace(/\/+$/, '')}/v1/decisions/trace?since=${encodeURIComponent(query.since)}&until=${encodeURIComponent(query.until)}`;
  if (query.principal !== undefined) url += `&principal=${encodeURIComponent(query.principal)}`;
  if (query.apiKey !== undefined) url += `&api_key=${encodeURIComponent(query.apiKey)}`;
  const headers: Record<string, string> = { authorization: `Bearer ${bearer}`, 'paigasus-org': query.org };
  if (correlationId !== null) headers['paigasus-correlation-id'] = correlationId;
  // The timeout bounds the wait for the response HEAD only. The timer is cleared when the head
  // arrives, so a slow body (a large export) is bounded by the caller's `signal` alone. After the
  // head, a stalled body has two bounds: the browser's `request.signal` (the caller passes it as
  // `signal`) and the gateway's own `timeout_secs`, which ends the export on its side.
  const timeout = new AbortController();
  const timer = setTimeout(() => timeout.abort(new DOMException('The gateway did not answer in time.', 'TimeoutError')), DECISION_TRACE_HEADER_TIMEOUT_MS);
  return fetch(url, { method: 'GET', headers, signal: AbortSignal.any([signal, timeout.signal]), cache: 'no-store' }).finally(() => clearTimeout(timer));
}
