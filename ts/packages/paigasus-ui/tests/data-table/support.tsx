// SPDX-License-Identifier: Apache-2.0
'use client';

import { defineDataTable } from '../../src/data-table/index';

export type Person = {
  readonly id: string;
  readonly name: string;
  readonly team: string | null;
  readonly age: number | null;
  /** An ISO date. */
  readonly joined: string;
};

/** Three teams and two rows with no team, one row with no age, and two names that differ only in case. */
export const PEOPLE: readonly Person[] = [
  { id: 'p01', name: 'Mira', team: 'Search', age: 34, joined: '2024-03-11' },
  { id: 'p02', name: 'Adam', team: 'Billing', age: 52, joined: '2021-07-01' },
  { id: 'p03', name: 'noor', team: 'Search', age: 29, joined: '2025-01-20' },
  { id: 'p04', name: 'Tariq', team: null, age: 41, joined: '2022-11-05' },
  { id: 'p05', name: 'Bea', team: 'Identity', age: 9, joined: '2023-05-17' },
  { id: 'p06', name: 'Noor', team: 'Billing', age: 38, joined: '2020-02-29' },
  { id: 'p07', name: 'Lena', team: 'Identity', age: null, joined: '2024-09-02' },
  { id: 'p08', name: 'Oskar', team: 'Search', age: 60, joined: '2019-12-31' },
  { id: 'p09', name: 'Chen', team: 'Billing', age: 27, joined: '2025-06-08' },
  { id: 'p10', name: 'Ruth', team: null, age: 45, joined: '2018-04-23' },
  { id: 'p11', name: 'Ines', team: 'Identity', age: 31, joined: '2022-08-14' },
  { id: 'p12', name: 'Paul', team: 'Search', age: 100, joined: '2023-10-30' },
];

export const peopleTable = defineDataTable<Person>({
  rowId: (row) => row.id,
  columns: (col) => [
    col.accessor('name', { header: 'Name', sort: true, filter: true, rowHeader: true }),
    col.accessor('team', { header: 'Team', sort: true, filter: true, group: true }),
    col.accessor('age', { header: 'Age', sort: true, align: 'end' }),
    col.accessor('joined', { header: 'Joined', sort: true, group: true, groupValue: (row) => Number(row.joined.slice(0, 4)), groupLabel: (value) => `Year ${String(value)}` }),
    col.display({ id: 'actions', header: 'Actions', headerHidden: true, cell: ({ row }) => <button type="button">Edit {row.original.name}</button> }),
  ],
});

export type Letter = {
  readonly id: string;
  readonly eventType: string;
  readonly owner: string;
  /** null means that the letter has no detail area. */
  readonly payload: string | null;
};

export type LettersContext = { readonly org: string; readonly showOwner: boolean };

export const LETTERS: readonly Letter[] = [
  { id: 'l1', eventType: 'org.created', owner: 'iam', payload: '{"n":1}' },
  { id: 'l2', eventType: 'team.deleted', owner: 'agents', payload: null },
  { id: 'l3', eventType: 'key.revoked', owner: 'gateway', payload: '{"n":3}' },
];

/** The form of the dead-letter table: a detail area, and attributes on each part of a record. */
export const lettersTable = defineDataTable<Letter, LettersContext>({
  rowId: (row) => row.id,
  columns: (col) => [
    col.accessor('eventType', { header: 'Event type', cellProps: (row, context) => ({ className: 'font-mono', id: `event-${row.id}`, 'data-org': context.org, 'aria-label': `Event ${row.id}` }) }),
    col.accessor('owner', { header: 'Owner', group: true }),
    col.display({ id: 'org', header: 'Organization', cell: ({ context }) => context.org }),
  ],
  rowProps: (row) => ({ 'data-testid': 'letter-row', 'data-id': row.id }),
  detail: (row) => (row.payload === null ? null : <pre>{row.payload}</pre>),
  recordProps: (row, context) => ({ 'data-testid': 'record', 'data-id': row.id, 'data-org': context.org }),
  columnVisible: (columnId, context) => columnId !== 'owner' || context.showOwner,
});

/** Generated rows in the order of their names. The first 70 rows are in the team "Search", the others in "Billing". */
export function makePeople(count: number): readonly Person[] {
  return Array.from({ length: count }, (_, index) => {
    const number = String(index + 1).padStart(3, '0');
    return { id: `g${number}`, name: `Person ${number}`, team: index < 70 ? 'Search' : 'Billing', age: 20 + (index % 50), joined: '2024-01-01' };
  });
}
