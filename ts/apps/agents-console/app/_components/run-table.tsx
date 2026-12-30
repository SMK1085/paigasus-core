// SPDX-License-Identifier: Apache-2.0
//
// The runs of one inbox as a table. The output and the error of a run are private: run-parts.tsx shows
// them. The status, the error class and the report are fixed words of the host (the report is `message`
// or `silent`), so they need no isolation.
import type { ReactElement } from 'react';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import type { RunView } from '../../lib/operator-view';
import { RunPrivateFields, tokensText } from './run-parts';
import { Time } from './time';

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
