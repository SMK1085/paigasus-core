// SPDX-License-Identifier: Apache-2.0
//
// The filter bar of the usage pages (SMA-1149): a GET form, so each view has a URL. It has no state.
// The action is the full path, because a path without the base path leaves the zone.
import type { ReactElement } from 'react';
import { Button, Field, Input } from '@paigasus/ui';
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
  readonly node: boolean;
  readonly message: string | null;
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

export function FilterBar({ path, query, facets, own, node, message }: FilterBarProps): ReactElement {
  const dateMessage = message !== null && isDateMessage(message) ? message : null;
  return (
    // The key makes a new form for new values, so each field shows the values of the URL.
    <form key={JSON.stringify(query)} method="GET" action={path} role="search" aria-label="Filter usage" className="flex flex-wrap items-start gap-3">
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
      {own ? null : (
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
      {own || node ? null : <List name="team" label="Team" all="All teams" selected={query.team} entries={facets.teams} />}
      {own || node ? null : <List name="project" label="Project" all="All projects" selected={query.project} entries={facets.projects} />}
      {own ? null : <List name="key" label="API key" all="All keys" selected={query.key} entries={facets.keys} />}
      <List name="model" label="Model" all="All models" selected={query.model} entries={facets.models} />
      <div className="pt-5">
        <Button type="submit">Apply</Button>
      </div>
      {/* The report does not depend on the lists, so an empty list must not look like a fact. */}
      {facets.failed ? (
        <p role="status" className="text-destructive w-full text-sm">
          {USAGE_COPY.listsFailed}
        </p>
      ) : null}
      {message === null || dateMessage !== null ? null : (
        <p role="alert" className="text-destructive w-full text-sm">
          {message}
        </p>
      )}
    </form>
  );
}
