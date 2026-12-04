// SPDX-License-Identifier: Apache-2.0
//
// The decision trace export form (SMA-802 spec § 5.9). CLIENT component. The browser never holds a
// token: it posts to the zone's own route handler. On a 200 the trace is saved at once as a Blob
// through an `<a download>`, and the Blob is kept so "Save again" saves the same bytes. The form
// shows no limit number: a limit is shown only when the gateway sends it back as an error message.
'use client';

import { useState, type FormEvent, type ReactElement } from 'react';
import { Input, Label, PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import { FORBIDDEN_MESSAGE, fromUtcInput, saveBlob, traceFileName } from './decision-trace-file';

/** The route under the zone's basePath: a browser fetch does not add the basePath. */
export const DECISION_TRACE_PATH = '/gateway/api/decision-trace';
const UNREACHABLE_TEXT = 'The console could not reach the decision trace route.';
const INCOMPLETE_TEXT = 'The decision trace answer could not be read.';
const LOGIN_PATH = '/gateway/auth/login';

type ShownError = { readonly message: string; readonly correlationId: string | null; readonly relogin: boolean };
type Exported = {
  readonly blob: Blob;
  readonly fileName: string;
  readonly lines: number;
  readonly skipped: readonly (readonly [string, number])[];
  readonly summary: readonly string[];
  readonly warnings: readonly string[];
};

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === 'object' && value !== null;
const strings = (value: unknown): readonly string[] => (Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : []);

/**
 * The copy is chosen by the error CODE, never by the status alone (P15). Only the AuthzDenied code
 * gets the permission text; any other 403 shows the gateway message. A 401 means "log in again"
 * only when it has no gateway code: the BFF's own session-expired answer. A gateway 401 such as
 * decision-export-dpop-unsupported keeps its own message.
 */
async function errorOfResponse(response: Response): Promise<ShownError> {
  const fallback = response.headers.get('paigasus-correlation-id');
  try {
    const body: unknown = await response.json();
    const error = isRecord(body) && isRecord(body['error']) ? body['error'] : {};
    const message = typeof error['message'] === 'string' ? error['message'] : `HTTP ${String(response.status)}`;
    const rawReason = typeof error['rawReason'] === 'string' ? error['rawReason'] : null;
    const correlationId = typeof error['correlationId'] === 'string' ? error['correlationId'] : fallback;
    return {
      message: response.status === 403 && rawReason === 'insufficient-permissions' ? FORBIDDEN_MESSAGE : message,
      correlationId,
      relogin: response.status === 401 && rawReason === null,
    };
  } catch {
    return { message: `HTTP ${String(response.status)}`, correlationId: fallback, relogin: false };
  }
}

function exportedOf(body: unknown, orgId: string): Exported | null {
  if (!isRecord(body) || typeof body['trace'] !== 'string' || typeof body['since'] !== 'string' || typeof body['until'] !== 'string') return null;
  const skipped = isRecord(body['skipped']) ? Object.entries(body['skipped']).filter((entry): entry is [string, number] => typeof entry[1] === 'number') : [];
  return {
    blob: new Blob([body['trace']], { type: 'text/plain' }),
    fileName: traceFileName(orgId, body['since'], body['until']),
    lines: typeof body['lines'] === 'number' ? body['lines'] : 0,
    skipped,
    summary: strings(body['summary']),
    warnings: strings(body['warnings']),
  };
}

export function DecisionTraceForm({ orgId }: { readonly orgId: string }): ReactElement {
  const [since, setSince] = useState('');
  const [until, setUntil] = useState('');
  const [principal, setPrincipal] = useState('');
  const [apiKey, setApiKey] = useState('');
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<ShownError | null>(null);
  const [result, setResult] = useState<Exported | null>(null);

  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    if (running || since === '' || until === '') return;
    setRunning(true);
    setError(null);
    setResult(null);
    const request = {
      org: orgId,
      since: fromUtcInput(since),
      until: fromUtcInput(until),
      ...(principal.trim() === '' ? {} : { principal: principal.trim() }),
      ...(apiKey.trim() === '' ? {} : { apiKey: apiKey.trim() }),
    };
    try {
      const response = await fetch(DECISION_TRACE_PATH, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(request) });
      if (!response.ok) {
        setError(await errorOfResponse(response));
        return;
      }
      const done = exportedOf(await response.json(), orgId);
      if (done === null) {
        setError({ message: INCOMPLETE_TEXT, correlationId: response.headers.get('paigasus-correlation-id'), relogin: false });
        return;
      }
      setResult(done);
      saveBlob(done.blob, done.fileName);
    } catch {
      setError({ message: UNREACHABLE_TEXT, correlationId: null, relogin: false });
    } finally {
      setRunning(false);
    }
  }

  return (
    <section className="flex flex-col gap-4" data-testid="decision-trace">
      {/* noValidate: the submit button is disabled until both times are set, and jsdom cannot validate a datetime-local step. */}
      <form aria-label="Decision trace export" noValidate className="flex flex-col gap-2" onSubmit={(event) => void submit(event)}>
        <Label htmlFor="decision-trace-since">From (UTC)</Label>
        <Input id="decision-trace-since" type="datetime-local" value={since} onChange={(event) => setSince(event.target.value)} />
        <Label htmlFor="decision-trace-until">To (UTC)</Label>
        <Input id="decision-trace-until" type="datetime-local" value={until} onChange={(event) => setUntil(event.target.value)} />
        <Label htmlFor="decision-trace-principal">Principal (optional)</Label>
        <Input id="decision-trace-principal" value={principal} onChange={(event) => setPrincipal(event.target.value)} />
        <Label htmlFor="decision-trace-api-key">API key ID (optional)</Label>
        <Input id="decision-trace-api-key" value={apiKey} onChange={(event) => setApiKey(event.target.value)} />
        <div className="flex gap-2">
          <button type="submit" className={PRIMARY_BUTTON_CLASS} disabled={running || since === '' || until === ''}>
            Export trace
          </button>
        </div>
      </form>
      {error === null ? null : (
        <div role="alert" data-testid="decision-trace-error" data-correlation-id={error.correlationId ?? ''}>
          <p>{error.message}</p>
          {error.relogin ? (
            <p>
              <a href={LOGIN_PATH} className="underline">
                Sign in again
              </a>
            </p>
          ) : null}
          {error.correlationId === null ? null : (
            <p className="text-xs">
              Reference: <code>{error.correlationId}</code>
            </p>
          )}
        </div>
      )}
      {result === null ? null : (
        <div className="flex flex-col gap-2" data-testid="decision-trace-result">
          <p data-testid="decision-trace-lines">{`${String(result.lines)} lines exported`}</p>
          <p data-testid="decision-trace-file-name">
            <code>{result.fileName}</code>
          </p>
          {result.skipped.length === 0 ? null : <p data-testid="decision-trace-skipped">{`Skipped: ${result.skipped.map(([reason, count]) => `${reason} ${String(count)}`).join(' · ')}`}</p>}
          {result.summary.length === 0 ? null : (
            <ul data-testid="decision-trace-summary">
              {result.summary.map((line) => (
                <li key={line}>{line}</li>
              ))}
            </ul>
          )}
          {result.warnings.length === 0 ? null : (
            <ul data-testid="decision-trace-warnings">
              {result.warnings.map((line) => (
                <li key={line}>{line}</li>
              ))}
            </ul>
          )}
          <div>
            <button type="button" className={SECONDARY_BUTTON_CLASS} onClick={() => saveBlob(result.blob, result.fileName)}>
              Save again
            </button>
          </div>
        </div>
      )}
    </section>
  );
}
