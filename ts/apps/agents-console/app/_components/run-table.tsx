// SPDX-License-Identifier: Apache-2.0
//
// The runs of one inbox as a table, and the facts and the private fields of one run. The output and the
// error of a run are private: the first is for the owner, and an admin sees "Only the owner can see this".
// Both are agent text, so they are plain text in a <pre>. The status, the error class and the report are
// fixed words of the host (the report is `message` or `silent`), so they need no isolation.
import type { ReactElement } from 'react';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import type { RunView } from '../../lib/operator-view';
import { Time } from './event-table';
import { PrivateField } from './private-field';

export const RUN_OUTPUT_CUT_NOTE = 'The output is cut.';
export const RUN_ERROR_CUT_NOTE = 'The error is cut.';

/** The tokens of a run as text, or `''` when the host gives none. */
export function tokensText(run: RunView): string {
  return run.inputTokens === null && run.outputTokens === null ? '' : `${run.inputTokens ?? '?'} in, ${run.outputTokens ?? '?'} out`;
}

/** The private fields of one run. A run of a list may have a cut output: the note says so. */
export function RunPrivateFields({ run }: { readonly run: RunView }): ReactElement {
  return (
    <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-2 text-sm" data-testid="run-private">
      <dt className="font-medium">Final output</dt>
      <dd className="min-w-0">
        <PrivateField state={run.privateState} value={run.finalOutput} block />
      </dd>
      <dt className="font-medium">Error</dt>
      <dd className="min-w-0">
        <PrivateField state={run.privateState} value={run.error} block />
      </dd>
      {run.outputCut ? (
        <>
          <dt className="font-medium">Output note</dt>
          <dd data-testid="run-output-cut">{RUN_OUTPUT_CUT_NOTE}</dd>
        </>
      ) : null}
      {run.errorCut ? (
        <>
          <dt className="font-medium">Error note</dt>
          <dd data-testid="run-error-cut">{RUN_ERROR_CUT_NOTE}</dd>
        </>
      ) : null}
    </dl>
  );
}

/** The facts of one run that are not private: status, error class, times, tokens and report. */
export function RunFacts({ run }: { readonly run: RunView }): ReactElement {
  const tokens = tokensText(run);
  return (
    <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1 text-sm" data-testid="run-facts">
      <dt className="font-medium">Status</dt>
      <dd className="min-w-0 break-words">
        {run.status}
        {run.errorClass === '' ? null : ` · ${run.errorClass}`}
      </dd>
      <dt className="font-medium">Started</dt>
      <dd>
        <Time value={run.startedAt} />
      </dd>
      <dt className="font-medium">Finished</dt>
      <dd data-testid="run-finished">
        <Time value={run.finishedAt} />
      </dd>
      <dt className="font-medium">Tokens</dt>
      <dd data-testid="run-tokens">{tokens === '' ? 'None' : tokens}</dd>
      {run.report === '' ? null : (
        <>
          <dt className="font-medium">Report</dt>
          <dd className="min-w-0 whitespace-pre-wrap break-words" data-testid="run-report">
            {run.report}
          </dd>
        </>
      )}
    </dl>
  );
}

export function RunTable({ runs }: { readonly runs: readonly RunView[] }): ReactElement {
  return (
    <Table data-testid="run-table">
      <caption className="sr-only">Runs of the inbox</caption>
      <TableHeader>
        <TableRow>
          <TableHead>Started</TableHead>
          <TableHead>Finished</TableHead>
          <TableHead>Status</TableHead>
          <TableHead>Error class</TableHead>
          <TableHead>Tokens</TableHead>
          <TableHead>Report</TableHead>
          <TableHead>Output and error</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {runs.map((run) => (
          <TableRow key={run.runId}>
            <TableCell id={`run-started-${run.runId}`}>
              <Time value={run.startedAt} />
            </TableCell>
            <TableCell>
              <Time value={run.finishedAt} />
            </TableCell>
            <TableCell className="wrap-anywhere">{run.status}</TableCell>
            <TableCell className="wrap-anywhere">{run.errorClass}</TableCell>
            <TableCell>{tokensText(run)}</TableCell>
            <TableCell className="min-w-32 whitespace-pre-wrap wrap-anywhere" data-testid="run-report">
              {run.report}
            </TableCell>
            <TableCell className="min-w-48">
              <details>
                <summary aria-describedby={`run-started-${run.runId}`} className="cursor-pointer text-sm">
                  Show
                </summary>
                <RunPrivateFields run={run} />
              </details>
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}
