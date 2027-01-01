// SPDX-License-Identifier: Apache-2.0
//
// The filter bar of the usage pages (SMA-1149): a GET form, so each view has a URL. It has no state.
// The action is the full path, because a path without the base path leaves the zone.
//
// CLIENT module (SMA-1150): Field clones its child. When a server module makes the child, `next dev`
// can send it as a lazy reference, Field then throws, and the page answers 500. Each prop is plain
// data, so the module can be on the client side.
'use client';

import type { ReactElement } from 'react';
import { Button, Field, Input } from '@paigasus/ui';
import { LOGS_COPY, RESULT_TEXT } from '../logs/copy';
import { isRequestId, type LogsFilter } from '../logs/query';
import { USAGE_COPY } from './copy';
import { isDateMessage, isDateText, type UsageQuery } from './query';
import type { FacetsView, FacetView } from './load';

const SELECT_CLASS = 'border-input bg-background text-foreground rounded-pgs h-9 max-w-64 border px-2 text-sm';

const RANGES = [
  ['24h', 'Last 24 hours'],
  ['7d', 'Last 7 days'],
  ['30d', 'Last 30 days'],
  ['90d', 'Last 90 days'],
  ['custom', 'Custom range'],
] as const;

const CALLS = [
  ['user', 'User calls'],
  ['system', 'System calls'],
  ['all', 'All calls'],
] as const;

const DATE_DESCRIPTION = 'UTC. Only for a custom range.';

export type FilterBarProps = {
  readonly path: string;
  readonly query: UsageQuery;
  readonly facets: FacetsView;
  readonly own: boolean;
  /** No answer told the view: a field of a value that the URL has stays, so Apply does not drop it. */
  readonly unknown: boolean;
  readonly node: boolean;
  readonly message: string | null;
  /** The filters of the single requests, for the Logs page (SMA-1162). The own view has them too. */
  readonly logs?: LogsFilter;
};

function List({
  name,
  label,
  all,
  selected,
  entries,
}: {
  readonly name: string;
  readonly label: string;
  readonly all: string;
  readonly selected: string | null;
  readonly entries: readonly FacetView[];
}): ReactElement {
  return (
    <Field label={label} htmlFor={`usage-${name}`}>
      <select name={name} defaultValue={selected ?? ''} className={SELECT_CLASS}>
        <option value="">{all}</option>
        {entries.map((entry) => (
          <option key={entry.value} value={entry.value}>
            {entry.label}
          </option>
        ))}
      </select>
    </Field>
  );
}

function DateField({ name, label, value, error }: { readonly name: string; readonly label: string; readonly value: string; readonly error: string | null }): ReactElement {
  return (
    <Field label={label} htmlFor={`usage-${name}`} description={DATE_DESCRIPTION} {...(error === null ? {} : { error })}>
      {/* A date field drops a value that is no date, so a refused value shows in a text field. */}
      <Input name={name} type={value === '' || isDateText(value) ? 'date' : 'text'} defaultValue={value} className="w-44" />
    </Field>
  );
}

function Check({ name, label, checked }: { readonly name: string; readonly label: string; readonly checked: boolean }): ReactElement {
  return (
    <label className="mt-5 flex h-9 items-center gap-2 text-sm">
      <input type="checkbox" name={name} value="1" defaultChecked={checked} />
      {label}
    </label>
  );
}

function RecordFilters({ logs }: { readonly logs: LogsFilter }): ReactElement {
  // From the value, so the field is marked also when the message of another field comes first.
  const requestError = logs.request === null || isRequestId(logs.request) ? null : LOGS_COPY.requestId;
  return (
    <>
      <Field label="Result" htmlFor="usage-result">
        <select name="result" defaultValue={logs.result ?? ''} className={SELECT_CLASS}>
          <option value="">All results</option>
          {Object.entries(RESULT_TEXT).map(([value, label]) => (
            <option key={value} value={value}>
              {label}
            </option>
          ))}
        </select>
      </Field>
      <Field label="Request ID" htmlFor="usage-request" {...(requestError === null ? {} : { error: requestError })}>
        <Input name="request" type="text" defaultValue={logs.request ?? ''} className="w-80 max-w-full" />
      </Field>
      <Check name="noprice" label="No price" checked={logs.noPrice} />
      <Check name="estimated" label="Estimated" checked={logs.estimated} />
    </>
  );
}

export function FilterBar({ path, query, facets, own, unknown, node, message, logs }: FilterBarProps): ReactElement {
  const shows = (set: boolean): boolean => !own || (unknown && set);
  const dateMessage = message !== null && isDateMessage(message) ? message : null;
  return (
    // The key makes a new form for new values, so each field shows the values of the URL.
    <form key={JSON.stringify([query, logs])} method="GET" action={path} role="search" aria-label="Filter usage" className="flex flex-wrap items-start gap-3">
      <Field label="Range" htmlFor="usage-range">
        <select name="range" defaultValue={query.range} className={SELECT_CLASS}>
          {RANGES.map(([value, label]) => (
            <option key={value} value={value}>
              {label}
            </option>
          ))}
        </select>
      </Field>
      <DateField name="from" label="From" value={query.from} error={dateMessage} />
      <DateField name="to" label="To" value={query.to} error={null} />
      {!shows(query.calls !== 'user') ? null : (
        <Field label="Calls" htmlFor="usage-calls">
          <select name="calls" defaultValue={query.calls} className={SELECT_CLASS}>
            {CALLS.map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
        </Field>
      )}
      {node || !shows(query.team !== null) ? null : <List name="team" label="Team" all="All teams" selected={query.team} entries={facets.teams} />}
      {node || !shows(query.project !== null) ? null : <List name="project" label="Project" all="All projects" selected={query.project} entries={facets.projects} />}
      {!shows(query.key !== null) ? null : <List name="key" label="API key" all="All keys" selected={query.key} entries={facets.keys} />}
      <List name="model" label="Model" all="All models" selected={query.model} entries={facets.models} />
      {logs === undefined ? null : <RecordFilters logs={logs} />}
      <div className="pt-5">
        <Button type="submit">Apply</Button>
      </div>
      {/* The report does not depend on the lists, so an empty list must not look like a fact. */}
      {facets.failed ? (
        <p role="status" className="text-destructive w-full text-sm">
          {USAGE_COPY.listsFailed}
        </p>
      ) : null}
      {message === null || dateMessage !== null || message === LOGS_COPY.requestId ? null : (
        <p role="alert" className="text-destructive w-full text-sm">
          {message}
        </p>
      )}
    </form>
  );
}
