// SPDX-License-Identifier: Apache-2.0
//
// The runs of one inbox as a table, and the fields of one run. The output and the error of a run are
// private: the first is for the owner, and an admin sees "Only the owner can see this". Both are agent
// text, so they are plain text in a <pre>.
import type { ReactElement } from 'react';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import type { RunView } from '../../lib/operator-view';
import { Time } from './event-table';
import { PrivateField } from './private-field';

const NONE = '';

function tokens(run: RunView): string {
  return run.inputTokens === null && run.outputTokens === null ? NONE : `${run.inputTokens ?? '?'} in, ${run.outputTokens ?? '?'} out`;
}

/** The private fields of one run. */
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
          <TableHead>Output and error</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {runs.map((run) => (
          <TableRow key={run.runId}>
            <TableCell>
              <Time value={run.startedAt} />
            </TableCell>
            <TableCell>
              <Time value={run.finishedAt} />
            </TableCell>
            <TableCell className="wrap-anywhere">{run.status}</TableCell>
            <TableCell className="wrap-anywhere">{run.errorClass}</TableCell>
            <TableCell>{tokens(run)}</TableCell>
            <TableCell className="min-w-48">
              <details>
                <summary className="cursor-pointer text-sm">Show</summary>
                <RunPrivateFields run={run} />
              </details>
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}
