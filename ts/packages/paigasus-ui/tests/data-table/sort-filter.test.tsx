// SPDX-License-Identifier: Apache-2.0
//
// The sort and the text filter of DataTable in complete mode (SMA-1133).
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { describe, expect, it } from 'vitest';
import { DataTable, defineDataTable, type DataTableDefinition, type DataTableMode } from '../../src/data-table/index';
import { expectNoAxeViolations } from '../axe';
import { PEOPLE, peopleTable, type Person } from './support';

const COMPLETE: DataTableMode = { kind: 'complete', truncated: false };

const people = (rows: readonly Person[] = PEOPLE, table: DataTableDefinition<Person, undefined> = peopleTable): ReactElement => <DataTable table={table} rows={rows} mode={COMPLETE} label="People" />;

const INPUT_ORDER = PEOPLE.map((person) => person.name);
const names = (): (string | null)[] => screen.getAllByRole('rowheader').map((cell) => cell.textContent);
const head = (name: string): HTMLElement => screen.getByRole('columnheader', { name });
const sortButton = (name: string): HTMLElement => within(head(name)).getByRole('button', { name });
/** The columns with aria-sort, with the direction of each one. */
const sorted = (): (string | null)[][] =>
  screen
    .getAllByRole('columnheader')
    .filter((cell) => cell.hasAttribute('aria-sort'))
    .map((cell) => [within(cell).getByRole('button').childNodes[0]?.textContent ?? null, cell.getAttribute('aria-sort')]);

describe('the sort', () => {
  it('the first render keeps the input order', () => {
    render(people());
    expect(names()).toEqual(INPUT_ORDER);
    expect(sorted()).toEqual([]);
  });

  it('a sortable header holds a button with the column name, and a column without sort holds none', () => {
    render(people());
    for (const name of ['Name', 'Team', 'Age', 'Joined']) expect(sortButton(name)).toHaveAttribute('type', 'button');
    expect(within(head('Actions')).queryByRole('button')).toBeNull();
    expect(head('Age')).toHaveClass('text-right');
  });

  it('the first click sorts ascending, the second descending and the third ascending again', async () => {
    const user = userEvent.setup();
    render(people());
    const ascending = ['Adam', 'Bea', 'Chen', 'Ines', 'Lena', 'Mira', 'noor', 'Noor', 'Oskar', 'Paul', 'Ruth', 'Tariq'];
    await user.click(sortButton('Name'));
    expect(names()).toEqual(ascending);
    expect(sorted()).toEqual([['Name', 'ascending']]);
    await user.click(sortButton('Name'));
    // The two names that differ only in case are equal, so they keep the input order.
    expect(names()).toEqual(['Tariq', 'Ruth', 'Paul', 'Oskar', 'noor', 'Noor', 'Mira', 'Lena', 'Ines', 'Chen', 'Bea', 'Adam']);
    expect(sorted()).toEqual([['Name', 'descending']]);
    await user.click(sortButton('Name'));
    expect(names()).toEqual(ascending);
    expect(sorted()).toEqual([['Name', 'ascending']]);
  });

  it('a click on another column starts ascending, also after a descending sort', async () => {
    const user = userEvent.setup();
    render(people());
    await user.click(sortButton('Name'));
    await user.click(sortButton('Name'));
    expect(sorted()).toEqual([['Name', 'descending']]);
    await user.click(sortButton('Team'));
    expect(sorted()).toEqual([['Team', 'ascending']]);
  });

  it('a number column also sorts ascending on the first click, and null is last in both directions', async () => {
    const user = userEvent.setup();
    render(people());
    await user.click(sortButton('Age'));
    expect(sorted()).toEqual([['Age', 'ascending']]);
    expect(names()).toEqual(['Bea', 'Chen', 'noor', 'Ines', 'Mira', 'Noor', 'Tariq', 'Ruth', 'Adam', 'Oskar', 'Paul', 'Lena']);
    await user.click(sortButton('Age'));
    expect(sorted()).toEqual([['Age', 'descending']]);
    expect(names()).toEqual(['Paul', 'Oskar', 'Adam', 'Ruth', 'Tariq', 'Noor', 'Mira', 'Ines', 'noor', 'Chen', 'Bea', 'Lena']);
  });

  it('undefined is last in both directions', async () => {
    const user = userEvent.setup();
    const table = defineDataTable<Person>({
      rowId: (row) => row.id,
      columns: (col) => [col.accessor('name', { header: 'Name', rowHeader: true }), col.accessor((row) => row.age ?? undefined, { id: 'years', header: 'Years', sort: true })],
    });
    render(people(PEOPLE, table));
    // A column without sort, with a visible name.
    expect(within(head('Name')).queryByRole('button')).toBeNull();
    await user.click(sortButton('Years'));
    expect([names()[0], names().at(-1)]).toEqual(['Bea', 'Lena']);
    await user.click(sortButton('Years'));
    expect([names()[0], names().at(-1)]).toEqual(['Paul', 'Lena']);
  });

  it('an empty text is last in both directions', async () => {
    const user = userEvent.setup();
    const noTeam: Person = { id: 'p00', name: 'Zoe', team: '', age: 20, joined: '2024-01-01' };
    render(people([noTeam, ...PEOPLE.slice(0, 3)]));
    await user.click(sortButton('Team'));
    expect(names()).toEqual(['Adam', 'Mira', 'noor', 'Zoe']);
    await user.click(sortButton('Team'));
    expect(names()).toEqual(['Mira', 'noor', 'Adam', 'Zoe']);
  });

  it('equal values keep the input order in both directions', async () => {
    const user = userEvent.setup();
    render(people());
    await user.click(sortButton('Team'));
    expect(names()).toEqual(['Adam', 'Noor', 'Chen', 'Bea', 'Lena', 'Ines', 'Mira', 'noor', 'Oskar', 'Paul', 'Tariq', 'Ruth']);
    await user.click(sortButton('Team'));
    expect(names()).toEqual(['Mira', 'noor', 'Oskar', 'Paul', 'Bea', 'Lena', 'Ines', 'Adam', 'Noor', 'Chen', 'Tariq', 'Ruth']);
  });

  it('a Shift click does the same as a click, and one column sorts at a time', async () => {
    const user = userEvent.setup();
    render(people());
    await user.click(sortButton('Name'));
    await user.keyboard('{Shift>}');
    await user.click(sortButton('Team'));
    expect(sorted()).toEqual([['Team', 'ascending']]);
    // A second sort by name would put Chen before Noor.
    expect(names().slice(0, 3)).toEqual(['Adam', 'Noor', 'Chen']);
    await user.click(sortButton('Team'));
    await user.keyboard('{/Shift}');
    expect(sorted()).toEqual([['Team', 'descending']]);
  });

  it('the sort arrow is aria-hidden', async () => {
    const user = userEvent.setup();
    render(people());
    await user.click(sortButton('Name'));
    expect(within(sortButton('Name')).getByText('↑')).toHaveAttribute('aria-hidden', 'true');
    await user.click(sortButton('Name'));
    expect(within(sortButton('Name')).getByText('↓')).toHaveAttribute('aria-hidden', 'true');
  });

  it('a sort with no grouping keeps the DOM node of each row', async () => {
    const user = userEvent.setup();
    render(people());
    const rowOf = (name: string): HTMLElement | null => screen.getByRole('rowheader', { name }).closest('tr');
    const before = INPUT_ORDER.map(rowOf);
    await user.click(sortButton('Age'));
    expect(names()).not.toEqual(INPUT_ORDER);
    INPUT_ORDER.map(rowOf).forEach((row, index) => {
      expect(row).toBe(before[index]);
    });
  });

  it('a column that becomes hidden drops its sort', async () => {
    const user = userEvent.setup();
    const table = defineDataTable<Person, { readonly showAge: boolean }>({
      rowId: (row) => row.id,
      columns: (col) => [col.accessor('name', { header: 'Name', rowHeader: true }), col.accessor('age', { header: 'Age', sort: true })],
      columnVisible: (columnId, context) => columnId !== 'age' || context.showAge,
    });
    const view = (showAge: boolean): ReactElement => <DataTable table={table} rows={PEOPLE} context={{ showAge }} mode={COMPLETE} label="People" />;
    const { rerender } = render(view(true));
    await user.click(sortButton('Age'));
    expect(names()[0]).toBe('Bea');
    rerender(view(false));
    expect(names()).toEqual(INPUT_ORDER);
    rerender(view(true));
    expect(names()).toEqual(INPUT_ORDER);
    expect(sorted()).toEqual([]);
  });
});

describe('the text filter', () => {
  it('the input is absent with 10 rows and present with 11', () => {
    const { unmount } = render(people(PEOPLE.slice(0, 10)));
    expect(screen.queryByRole('searchbox')).toBeNull();
    unmount();
    render(people(PEOPLE.slice(0, 11)));
    expect(screen.getByRole('searchbox', { name: 'Filter' })).toBeInTheDocument();
  });

  it('the input stays after the rows go down to 5', () => {
    const { rerender } = render(people());
    const input = screen.getByRole('searchbox');
    rerender(people(PEOPLE.slice(0, 5)));
    expect(screen.getByRole('searchbox')).toBe(input);
  });

  it('the input keeps the focus when the rows become few and the filter becomes empty', async () => {
    const user = userEvent.setup();
    const { rerender } = render(people());
    const input = screen.getByRole('searchbox');
    await user.type(input, 'a');
    rerender(people(PEOPLE.slice(0, 5)));
    await user.clear(input);
    expect(screen.getByRole('searchbox')).toBe(input);
    expect(input).toHaveFocus();
    expect(input).toHaveValue('');
  });

  it('the input is absent when no column has filter', () => {
    const table = defineDataTable<Person>({ rowId: (row) => row.id, columns: (col) => [col.accessor('name', { header: 'Name', sort: true, rowHeader: true })] });
    render(people(PEOPLE, table));
    expect(screen.queryByRole('searchbox')).toBeNull();
    expect(names()).toEqual(INPUT_ORDER);
  });

  it('filterLabel names the input', () => {
    render(<DataTable table={peopleTable} rows={PEOPLE} mode={{ ...COMPLETE, filterLabel: 'Filter people' }} label="People" />);
    expect(screen.getByRole('searchbox', { name: 'Filter people' })).toBeInTheDocument();
  });

  it('matches text of two columns with a trimmed, case-free input', async () => {
    const user = userEvent.setup();
    render(people());
    await user.type(screen.getByRole('searchbox'), '  MIRA search ');
    expect(names()).toEqual(['Mira']);
  });

  it('reads only the columns with filter', async () => {
    const user = userEvent.setup();
    render(people());
    await user.type(screen.getByRole('searchbox'), '2024');
    expect(screen.queryByRole('table')).toBeNull();
  });

  it('reads a column whose first value is null', async () => {
    const user = userEvent.setup();
    render(people([{ id: 'p00', name: 'Zoe', team: null, age: 20, joined: '2024-01-01' }, ...PEOPLE]));
    await user.type(screen.getByRole('searchbox'), 'billing');
    expect(names()).toEqual(['Adam', 'Noor', 'Chen']);
  });

  it('null is no text for the filter', async () => {
    const user = userEvent.setup();
    render(people());
    await user.type(screen.getByRole('searchbox'), 'null');
    expect(screen.queryByRole('table')).toBeNull();
  });

  it('filterText of a column replaces its value', async () => {
    const user = userEvent.setup();
    const table = defineDataTable<Person>({
      rowId: (row) => row.id,
      columns: (col) => [col.accessor('name', { header: 'Name', filter: true, filterText: (row) => (row.id === 'p04' ? 'zebra' : ''), rowHeader: true })],
    });
    render(people(PEOPLE, table));
    await user.type(screen.getByRole('searchbox'), 'zebra');
    expect(names()).toEqual(['Tariq']);
    await user.clear(screen.getByRole('searchbox'));
    await user.type(screen.getByRole('searchbox'), 'Tariq');
    expect(screen.queryByRole('table')).toBeNull();
  });

  it('the live region shows the count, and is empty for an empty input', async () => {
    const user = userEvent.setup();
    const { container } = render(people());
    const live = container.querySelector('[aria-live="polite"]');
    expect(live).toBeEmptyDOMElement();
    await user.type(screen.getByRole('searchbox'), 'search');
    expect(live).toHaveTextContent(/^4 of 12 match$/);
    expect(live).toBeInTheDocument();
    await user.clear(screen.getByRole('searchbox'));
    expect(live).toBeEmptyDOMElement();
    expect(names()).toEqual(INPUT_ORDER);
  });

  it('no match shows "Nothing matches this filter." at heading level 3 and keeps the input', async () => {
    const user = userEvent.setup();
    render(people());
    const input = screen.getByRole('searchbox');
    await user.type(input, 'xyz');
    expect(screen.getByRole('heading', { level: 3, name: 'Nothing matches this filter.' })).toBeInTheDocument();
    expect(screen.queryByRole('table')).toBeNull();
    expect(screen.getByText('0 of 12 match')).toBeInTheDocument();
    expect(input).toBeInTheDocument();
    expect(input).toHaveFocus();
  });

  it('the no match heading has the level of the empty state', async () => {
    const user = userEvent.setup();
    render(<DataTable table={peopleTable} rows={PEOPLE} mode={COMPLETE} label="People" empty={{ title: 'No people', description: 'Invite one.', headingLevel: 4 }} />);
    await user.type(screen.getByRole('searchbox'), 'xyz');
    expect(screen.getByRole('heading', { level: 4, name: 'Nothing matches this filter.' })).toBeInTheDocument();
    expect(screen.queryByText('Invite one.')).toBeNull();
  });
});

describe('the text filter and a hidden column', () => {
  type Shown = { readonly hidden: readonly string[] };
  const table = defineDataTable<Person, Shown>({
    rowId: (row) => row.id,
    columns: (col) => [
      col.accessor('id', { header: 'Id', rowHeader: true }),
      col.accessor('name', { header: 'Name', filter: true }),
      col.accessor('team', { header: 'Team', filter: true, filterText: (row) => row.team ?? '' }),
    ],
    columnVisible: (columnId, { hidden }) => !hidden.includes(columnId),
  });
  const view = (hidden: readonly string[], rows: readonly Person[] = PEOPLE, mode: DataTableMode = COMPLETE): ReactElement => (
    <DataTable table={table} rows={rows} context={{ hidden }} mode={mode} label="People" />
  );
  const ALL_IDS = PEOPLE.map((person) => person.id);

  it('the text of a column that is hidden from the start matches no row', async () => {
    const user = userEvent.setup();
    render(view(['team']));
    await user.type(screen.getByRole('searchbox'), 'billing');
    expect(screen.queryByRole('table')).toBeNull();
    await user.clear(screen.getByRole('searchbox'));
    await user.type(screen.getByRole('searchbox'), 'mira');
    expect(names()).toEqual(['p01']);
  });

  it('the input is absent when each filter column is hidden', () => {
    render(view(['name', 'team']));
    expect(screen.queryByRole('searchbox')).toBeNull();
    expect(names()).toEqual(ALL_IDS);
  });

  it('a column that hides while a filter is active no longer matches, and matches again when it comes back', async () => {
    const user = userEvent.setup();
    // The rows and the input do not change, so only the change of the columns can make a new result.
    const { rerender } = render(view([]));
    // The text "in" is in the team "Billing" and in the name "Ines".
    await user.type(screen.getByRole('searchbox'), 'in');
    expect(names()).toEqual(['p02', 'p06', 'p09', 'p11']);
    rerender(view(['team']));
    expect(names()).toEqual(['p11']);
    expect(screen.getByText('1 of 12 match')).toBeInTheDocument();
    rerender(view([]));
    expect(names()).toEqual(['p02', 'p06', 'p09', 'p11']);
  });

  it('the filter goes away with its last visible column, and does not come back', async () => {
    const user = userEvent.setup();
    const { rerender } = render(view(['name']));
    await user.type(screen.getByRole('searchbox'), 'billing');
    expect(names()).toEqual(['p02', 'p06', 'p09']);
    rerender(view(['name', 'team']));
    expect(screen.queryByRole('searchbox')).toBeNull();
    expect(names()).toEqual(ALL_IDS);
    rerender(view(['name']));
    expect(screen.getByRole('searchbox')).toHaveValue('');
    expect(names()).toEqual(ALL_IDS);
  });

  it('a filter that the table drops with its last visible column goes to page 1', async () => {
    const user = userEvent.setup();
    const mode: DataTableMode = { ...COMPLETE, pageSize: 2 };
    const { rerender } = render(view(['name'], PEOPLE, mode));
    await user.type(screen.getByRole('searchbox'), 'billing');
    await user.click(screen.getByRole('button', { name: 'Next' }));
    rerender(view(['name', 'team'], PEOPLE, mode));
    expect(screen.getByText('Page 1 of 6')).toBeInTheDocument();
    expect(names()).toEqual(['p01', 'p02']);
  });
});

describe('the sort and the filter together', () => {
  it('stay when new rows arrive', async () => {
    const user = userEvent.setup();
    const { rerender } = render(people());
    await user.click(sortButton('Name'));
    await user.type(screen.getByRole('searchbox'), 'search');
    expect(names()).toEqual(['Mira', 'noor', 'Oskar', 'Paul']);
    rerender(people([...PEOPLE, { id: 'p13', name: 'Nina', team: 'Search', age: 1, joined: '2026-01-01' }]));
    expect(names()).toEqual(['Mira', 'Nina', 'noor', 'Oskar', 'Paul']);
    expect(sorted()).toEqual([['Name', 'ascending']]);
    expect(screen.getByRole('searchbox')).toHaveValue('search');
    expect(screen.getByText('5 of 13 match')).toBeInTheDocument();
  });

  it('a sort and a filter do not change the input array', async () => {
    const user = userEvent.setup();
    const frozen = Object.freeze([...PEOPLE]);
    render(people(frozen));
    await user.click(sortButton('Name'));
    await user.type(screen.getByRole('searchbox'), 'search');
    expect(names()).toEqual(['Mira', 'noor', 'Oskar', 'Paul']);
    expect(frozen).toEqual(PEOPLE);
  });

  it('has no axe violations', async () => {
    const user = userEvent.setup();
    render(people());
    await user.click(sortButton('Name'));
    await user.type(screen.getByRole('searchbox'), 'search');
    expect(names()).toHaveLength(4);
    await expectNoAxeViolations();
  });
});
