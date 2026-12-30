// SPDX-License-Identifier: Apache-2.0
import { describe, expectTypeOf, it } from 'vitest';
import { DataTable, defineDataTable, type ColumnHelper, type DataTableDefinition, type DataTableMode, type DataTableProps } from '../../src/data-table/index';
import { PEOPLE, peopleTable, type Person } from './support';

type OrgContext = { readonly org: string };

declare const col: ColumnHelper<Person, OrgContext>;

describe('the column helper', () => {
  it('infers the value of a key accessor', () => {
    col.accessor('age', {
      header: 'Age',
      cell: ({ getValue, row, context }) => {
        expectTypeOf(getValue()).toEqualTypeOf<number | null>();
        expectTypeOf(row.original).toEqualTypeOf<Person>();
        expectTypeOf(context).toEqualTypeOf<OrgContext>();
        return null;
      },
    });
  });

  it('infers the value of a function accessor', () => {
    col.accessor((row) => row.joined.length, {
      id: 'length',
      header: 'Length',
      cell: ({ getValue }) => {
        expectTypeOf(getValue()).toEqualTypeOf<number>();
        return null;
      },
    });
  });

  it('refuses a function accessor with no id', () => {
    // @ts-expect-error a function accessor needs an id
    col.accessor((row: Person) => row.joined, { header: 'Joined' });
  });

  it('refuses a key that the row does not have', () => {
    // @ts-expect-error Person has no key 'email'
    col.accessor('email', { header: 'Email' });
  });

  it('refuses a sort on a display column', () => {
    // @ts-expect-error a display column has no value, so it cannot sort
    col.display({ id: 'actions', header: 'Actions', sort: true });
  });

  it('refuses an option of the library', () => {
    // @ts-expect-error enableSorting is an option of the library, not of the layer
    col.accessor('name', { header: 'Name', enableSorting: true });
  });
});

describe('defineDataTable', () => {
  it('has the context undefined by default', () => {
    expectTypeOf(peopleTable).toEqualTypeOf<DataTableDefinition<Person, undefined>>();
  });

  it('gives the context to the functions of a definition', () => {
    defineDataTable<Person, OrgContext>({
      rowId: (row) => row.id,
      columns: (helper) => [helper.accessor('name', { header: 'Name' }), helper.display({ id: 'org', header: 'Org', cell: ({ context }) => context.org })],
      rowProps: (row, context) => {
        expectTypeOf(context).toEqualTypeOf<OrgContext>();
        return { 'data-testid': row.id };
      },
    });
  });
});

describe('DataTableProps', () => {
  const mode: DataTableMode = { kind: 'complete', truncated: false };
  const base = { table: peopleTable, rows: PEOPLE, mode };
  type Props = DataTableProps<Person, undefined>;

  it('requires the context only when the definition has one', () => {
    expectTypeOf<DataTableProps<Person, OrgContext>>().toHaveProperty('context').toEqualTypeOf<OrgContext>();
    expectTypeOf<{ context: OrgContext }>().toExtend<Pick<DataTableProps<Person, OrgContext>, 'context'>>();
    // An empty object fits a type only when the type has no required key.
    expectTypeOf<Record<never, never>>().not.toExtend<Pick<DataTableProps<Person, OrgContext>, 'context'>>();
    expectTypeOf<Record<never, never>>().toExtend<Pick<Props, 'context'>>();
  });

  it('takes one accessible name', () => {
    expectTypeOf({ ...base, label: 'People' }).toExtend<Props>();
    expectTypeOf({ ...base, labelledBy: 'people' }).toExtend<Props>();
    // @ts-expect-error a table has a label or a labelledBy, not the two
    const both: Props = { ...base, label: 'People', labelledBy: 'people' };
    // @ts-expect-error a table needs an accessible name
    const neither: Props = { ...base };
    void both;
    void neither;
  });

  it('refuses a mode with a wrong key or with no truncated', () => {
    // @ts-expect-error server mode has no text filter
    const server: DataTableMode = { kind: 'server', pager: null, filterLabel: 'x' };
    // @ts-expect-error the caller must state if the server cut the list
    const complete: DataTableMode = { kind: 'complete' };
    void server;
    void complete;
  });

  it('takes the row type from the definition, not from the rows', () => {
    // @ts-expect-error a row must have each field of Person
    DataTable({ table: peopleTable, rows: [{ id: 'p01' }], mode, label: 'People' });
  });
});
