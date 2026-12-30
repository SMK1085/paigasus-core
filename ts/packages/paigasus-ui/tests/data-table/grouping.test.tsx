// SPDX-License-Identifier: Apache-2.0
//
// The grouping of DataTable in complete mode (SMA-1133).
import { render, screen, within } from '@testing-library/react';
import userEvent, { type UserEvent } from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { DataTable, defineDataTable, type DataTableDefinition, type DataTableMode } from '../../src/data-table/index';
import { expectNoAxeViolations } from '../axe';
import { LETTERS, lettersTable, makePeople, PEOPLE, peopleTable, type Letter, type Person } from './support';

const COMPLETE: DataTableMode = { kind: 'complete', truncated: false };
/** The class of the layer that keeps the border of the last row of a body. */
const LAST_BORDER = '[&_tr:last-child]:border-b';

const people = (rows: readonly Person[] = PEOPLE, table: DataTableDefinition<Person, undefined> = peopleTable, mode: DataTableMode = COMPLETE): ReactElement => (
  <DataTable table={table} rows={rows} mode={mode} label="People" />
);

const select = (): HTMLElement => screen.getByRole('combobox', { name: 'Group by' });
const groupBy = (user: UserEvent, header: string): Promise<void> => user.selectOptions(select(), header);
const bodies = (): HTMLTableSectionElement[] => [...screen.getByRole<HTMLTableElement>('table').tBodies];
const headerButton = (name: string): HTMLElement => screen.getByRole('button', { name });
const groupButtons = (): HTMLElement[] => screen.getAllByRole('button').filter((button) => button.hasAttribute('aria-expanded'));

/** The names of the rows of a body. A group header row holds no name. */
const namesIn = (body: HTMLElement): (string | null)[] => [...body.querySelectorAll('th[scope="row"]')].map((cell) => cell.textContent);
const names = (): (string | null)[] => bodies().flatMap(namesIn);

/** Each group of a table without `detail`: the text of its header, and the names of its rows. */
const groups = (): [string | undefined, (string | null)[]][] =>
  bodies().map((body) => {
    const button = within(body)
      .getAllByRole('button')
      .find((candidate) => candidate.hasAttribute('aria-expanded'));
    // The arrow is hidden from assistive technology, so it is not a part of the name.
    const text = [...(button?.childNodes ?? [])].filter((node) => !(node instanceof Element && node.getAttribute('aria-hidden') === 'true')).map((node) => node.textContent);
    return [button === undefined ? undefined : text.join(''), namesIn(body)];
  });

const BY_TEAM = [
  ['Team: Search (4)', ['Mira', 'noor', 'Oskar', 'Paul']],
  ['Team: Billing (3)', ['Adam', 'Noor', 'Chen']],
  ['Team: None (2)', ['Tariq', 'Ruth']],
  ['Team: Identity (3)', ['Bea', 'Lena', 'Ines']],
];

afterEach(() => {
  vi.restoreAllMocks();
});

describe('the group select', () => {
  it('lists "No grouping" and each column with group: true', () => {
    render(people());
    expect(
      within(select())
        .getAllByRole('option')
        .map((option) => option.textContent),
    ).toEqual(['No grouping', 'Team', 'Joined']);
    expect(select()).toHaveDisplayValue('No grouping');
    expect(bodies()).toHaveLength(1);
  });

  it('has the label of groupLabel', () => {
    render(people(PEOPLE, peopleTable, { ...COMPLETE, groupLabel: 'Group people by' }));
    expect(screen.getByRole('combobox', { name: 'Group people by' })).toBeInTheDocument();
  });

  it('is absent when no column has group', () => {
    const table = defineDataTable<Person>({ rowId: (row) => row.id, columns: (col) => [col.accessor('name', { header: 'Name', rowHeader: true })] });
    render(people(PEOPLE, table));
    expect(screen.queryByRole('combobox')).toBeNull();
  });

  it('is absent when the table has fewer than 2 rows', () => {
    const { rerender } = render(people(PEOPLE.slice(0, 1)));
    expect(screen.queryByRole('combobox')).toBeNull();
    rerender(people([]));
    expect(screen.queryByRole('combobox')).toBeNull();
    rerender(people(PEOPLE.slice(0, 2)));
    expect(select()).toBeInTheDocument();
  });

  it('stays when the filter matches fewer than 2 rows', async () => {
    const user = userEvent.setup();
    render(people());
    await user.type(screen.getByRole('searchbox'), 'mira');
    expect(select()).toBeInTheDocument();
    await user.type(screen.getByRole('searchbox'), 'xx');
    expect(select()).toBeInTheDocument();
  });

  it('a table that falls below 2 rows shows no grouping, because the user has no control to remove it', async () => {
    const user = userEvent.setup();
    const { rerender } = render(people());
    await groupBy(user, 'Team');
    await user.click(headerButton('Team: Search (4)'));
    rerender(people(PEOPLE.slice(0, 1)));
    expect(names()).toEqual(['Mira']);
    expect(groupButtons()).toEqual([]);
  });
});

describe('the groups', () => {
  it('a grouping renders one tbody for each group, and its first row is the group header', async () => {
    const user = userEvent.setup();
    render(people());
    await groupBy(user, 'Team');
    expect(groups()).toEqual(BY_TEAM);
    for (const body of bodies()) {
      expect(within(body.rows[0] as HTMLElement).getByRole('button')).toHaveAttribute('aria-expanded', 'true');
      expect(body).toHaveClass(LAST_BORDER);
    }
  });

  it('the header is one th scope="rowgroup" that spans all visible columns, with a button', async () => {
    const user = userEvent.setup();
    render(people());
    await groupBy(user, 'Team');
    const button = headerButton('Team: Search (4)');
    expect(button).toHaveAttribute('aria-expanded', 'true');
    expect(button).toHaveAttribute('type', 'button');
    const row = button.closest('tr');
    expect(row?.cells).toHaveLength(1);
    const cell = row?.cells[0];
    expect(cell?.tagName).toBe('TH');
    expect(cell).toHaveAttribute('scope', 'rowgroup');
    expect(cell).toHaveAttribute('colspan', '5');
  });

  it('a null or empty group value has the label "None", also with a groupLabel', async () => {
    const user = userEvent.setup();
    const table = defineDataTable<Person>({
      rowId: (row) => row.id,
      columns: (col) => [col.accessor('name', { header: 'Name', rowHeader: true }), col.accessor('team', { header: 'Team', group: true, groupLabel: (value) => `The ${String(value)} team` })],
    });
    render(people([...PEOPLE.slice(2, 4), { id: 'x', name: 'Empty', team: '', age: 1, joined: '' }], table));
    await groupBy(user, 'Team');
    expect(groups()).toEqual([
      ['Team: The Search team (1)', ['noor']],
      ['Team: None (2)', ['Tariq', 'Empty']],
    ]);
  });

  it('NaN and null are in one group with the label "None"', async () => {
    const user = userEvent.setup();
    const table = defineDataTable<Person>({
      rowId: (row) => row.id,
      columns: (col) => [col.accessor('name', { header: 'Name', rowHeader: true }), col.accessor('age', { header: 'Age', group: true })],
    });
    const person = (id: string, name: string, age: number | null): Person => ({ id, name, team: null, age, joined: '2024-01-01' });
    render(people([person('a', 'One', Number.NaN), person('b', 'Two', 7), person('c', 'Three', null)], table));
    await groupBy(user, 'Age');
    expect(groups()).toEqual([
      ['Age: None (2)', ['One', 'Three']],
      ['Age: 7 (1)', ['Two']],
    ]);
  });

  it('an accessor value that is undefined or a boolean makes groups too', async () => {
    const user = userEvent.setup();
    const table = defineDataTable<Person>({
      rowId: (row) => row.id,
      columns: (col) => [
        col.accessor('name', { header: 'Name', rowHeader: true }),
        col.accessor((row) => (row.age === null ? undefined : row.age > 50), { id: 'senior', header: 'Senior', group: true }),
      ],
    });
    render(people(PEOPLE.slice(5, 8), table));
    await groupBy(user, 'Senior');
    expect(groups().map(([header]) => header)).toEqual(['Senior: false (1)', 'Senior: None (1)', 'Senior: true (1)']);
  });

  it('groupValue and groupLabel of a column make the groups and the header text', async () => {
    const user = userEvent.setup();
    render(people());
    await groupBy(user, 'Joined');
    expect(groups()).toEqual([
      ['Joined: Year 2024 (2)', ['Mira', 'Lena']],
      ['Joined: Year 2021 (1)', ['Adam']],
      ['Joined: Year 2025 (2)', ['noor', 'Chen']],
      ['Joined: Year 2022 (2)', ['Tariq', 'Ines']],
      ['Joined: Year 2023 (2)', ['Bea', 'Paul']],
      ['Joined: Year 2020 (1)', ['Noor']],
      ['Joined: Year 2019 (1)', ['Oskar']],
      ['Joined: Year 2018 (1)', ['Ruth']],
    ]);
  });

  it('after a sort by name, the groups are in the order of their first sorted row, and the rows of a group are sorted', async () => {
    const user = userEvent.setup();
    render(people());
    await groupBy(user, 'Team');
    await user.click(headerButton('Name'));
    expect(groups()).toEqual([
      ['Team: Billing (3)', ['Adam', 'Chen', 'Noor']],
      ['Team: Identity (3)', ['Bea', 'Ines', 'Lena']],
      ['Team: Search (4)', ['Mira', 'noor', 'Oskar', 'Paul']],
      ['Team: None (2)', ['Ruth', 'Tariq']],
    ]);
    await user.click(headerButton('Name'));
    expect(groups()).toEqual([
      ['Team: None (2)', ['Tariq', 'Ruth']],
      ['Team: Search (4)', ['Paul', 'Oskar', 'noor', 'Mira']],
      ['Team: Billing (3)', ['Noor', 'Chen', 'Adam']],
      ['Team: Identity (3)', ['Lena', 'Ines', 'Bea']],
    ]);
  });

  it('the count is the count after the filter, and a group with no matching row is absent', async () => {
    const user = userEvent.setup();
    render(people());
    await groupBy(user, 'Team');
    await user.type(screen.getByRole('searchbox'), 'noor');
    expect(groups()).toEqual([
      ['Team: Search (1)', ['noor']],
      ['Team: Billing (1)', ['Noor']],
    ]);
    expect(screen.getByText('2 of 12 match')).toBeInTheDocument();
  });

  it('"No grouping" gives one tbody in the input order again', async () => {
    const user = userEvent.setup();
    render(people());
    await groupBy(user, 'Team');
    await groupBy(user, 'No grouping');
    expect(bodies()).toHaveLength(1);
    expect(names()).toEqual(PEOPLE.map((person) => person.name));
  });

  it('rows with the same id, in one group and in two groups, stay correct after an update', async () => {
    const errors = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const user = userEvent.setup();
    const row = (name: string, team: string): Person => ({ id: 'same', name, team, age: 1, joined: '2024-01-01' });
    const { rerender } = render(people([row('One', 'A'), row('Two', 'A'), row('Three', 'B')]));
    await groupBy(user, 'Team');
    rerender(people([row('Two', 'A'), row('Three', 'B'), row('Four', 'B')]));
    expect(groups()).toEqual([
      ['Team: A (1)', ['Two']],
      ['Team: B (2)', ['Three', 'Four']],
    ]);
    // The message of the layer, and no duplicate-key error of React.
    expect(errors.mock.calls.map(([message]) => String(message))).toEqual([expect.stringContaining('DataTable: two or more rows have the id "same"')]);
  });
});

describe('open and closed groups', () => {
  it('a click on the header button hides the rows of the group, and a second click shows them', async () => {
    const user = userEvent.setup();
    render(people());
    await groupBy(user, 'Team');
    const button = headerButton('Team: Billing (3)');
    await user.click(button);
    expect(button).toHaveAttribute('aria-expanded', 'false');
    expect(button).toHaveFocus();
    expect(groups()).toEqual(BY_TEAM.map(([header, rows]) => [header, header === 'Team: Billing (3)' ? [] : rows]));
    await user.click(button);
    expect(button).toHaveAttribute('aria-expanded', 'true');
    expect(groups()).toEqual(BY_TEAM);
  });

  it('a closed group stays closed after a change of the filter and of the sort', async () => {
    const user = userEvent.setup();
    render(people());
    await groupBy(user, 'Team');
    await user.click(headerButton('Team: Billing (3)'));
    await user.type(screen.getByRole('searchbox'), 'noor');
    expect(headerButton('Team: Billing (1)')).toHaveAttribute('aria-expanded', 'false');
    expect(names()).toEqual(['noor']);
    // The filter removes the group. The group comes back closed.
    await user.clear(screen.getByRole('searchbox'));
    await user.type(screen.getByRole('searchbox'), 'mira');
    expect(groups()).toEqual([['Team: Search (1)', ['Mira']]]);
    await user.clear(screen.getByRole('searchbox'));
    await user.click(headerButton('Name'));
    expect(headerButton('Team: Billing (3)')).toHaveAttribute('aria-expanded', 'false');
    expect(groupButtons().filter((button) => button.getAttribute('aria-expanded') === 'false')).toHaveLength(1);
  });

  it('a closed group stays closed after new rows arrive, and a new group is open', async () => {
    const user = userEvent.setup();
    const { rerender } = render(people());
    await groupBy(user, 'Team');
    await user.click(headerButton('Team: Billing (3)'));
    const add = (id: string, team: string): Person => ({ id, name: id, team, age: 1, joined: '2024-01-01' });
    rerender(people([...PEOPLE, add('n1', 'Billing'), add('n2', 'Platform')]));
    expect(headerButton('Team: Billing (4)')).toHaveAttribute('aria-expanded', 'false');
    expect(headerButton('Team: Platform (1)')).toHaveAttribute('aria-expanded', 'true');
    expect(names()).toContain('n2');
    expect(names()).not.toContain('n1');
  });

  it('a group that goes away and comes back is still closed', async () => {
    const user = userEvent.setup();
    const { rerender } = render(people());
    await groupBy(user, 'Team');
    await user.click(headerButton('Team: Billing (3)'));
    rerender(people(PEOPLE.filter((person) => person.team !== 'Billing')));
    expect(groups().map(([header]) => header)).toEqual(['Team: Search (4)', 'Team: None (2)', 'Team: Identity (3)']);
    rerender(people());
    expect(headerButton('Team: Billing (3)')).toHaveAttribute('aria-expanded', 'false');
  });

  it('a change of the group column opens all groups', async () => {
    const user = userEvent.setup();
    render(people());
    await groupBy(user, 'Team');
    await user.click(headerButton('Team: Billing (3)'));
    await groupBy(user, 'Joined');
    for (const button of groupButtons()) expect(button).toHaveAttribute('aria-expanded', 'true');
    await groupBy(user, 'Team');
    expect(groups()).toEqual(BY_TEAM);
  });
});

describe('the pages with a grouping', () => {
  it('a grouped table has no page footer, and the footer comes back with "No grouping", on page 1', async () => {
    const user = userEvent.setup();
    render(people(makePeople(120)));
    await user.click(headerButton('Next'));
    expect(screen.getByText('Page 2 of 3')).toBeInTheDocument();
    await groupBy(user, 'Team');
    expect(screen.queryByRole('navigation')).toBeNull();
    expect(screen.queryByText(/^Page /)).toBeNull();
    expect(groups().map(([header, rows]) => [header, rows.length])).toEqual([
      ['Team: Search (70)', 70],
      ['Team: Billing (50)', 50],
    ]);
    await groupBy(user, 'No grouping');
    expect(screen.getByText('Page 1 of 3')).toBeInTheDocument();
    expect(names()).toHaveLength(50);
    expect(names()[0]).toBe('Person 001');
  });
});

describe('a hidden column', () => {
  type Hidden = { readonly hidden: string | null };
  const table = defineDataTable<Person, Hidden>({
    rowId: (row) => row.id,
    columns: (col) => [
      col.accessor('name', { header: 'Name', rowHeader: true }),
      col.accessor('team', { header: 'Team', sort: true, group: true }),
      col.accessor('age', { header: 'Age', sort: true, group: true }),
    ],
    columnVisible: (columnId, context) => columnId !== context.hidden,
  });
  const view = (hidden: string | null): ReactElement => <DataTable table={table} rows={PEOPLE} context={{ hidden }} mode={COMPLETE} label="People" />;
  const optionTexts = (): (string | null)[] =>
    within(select())
      .getAllByRole('option')
      .map((option) => option.textContent);

  it('columnVisible false for the group column drops the grouping', async () => {
    const user = userEvent.setup();
    const { rerender } = render(view(null));
    await groupBy(user, 'Team');
    expect(headerButton('Team: Search (4)').closest('th')).toHaveAttribute('colspan', '3');
    rerender(view('age'));
    expect(headerButton('Team: Search (4)').closest('th')).toHaveAttribute('colspan', '2');
    rerender(view('team'));
    expect(bodies()).toHaveLength(1);
    expect(names()).toEqual(PEOPLE.map((person) => person.name));
    expect(optionTexts()).toEqual(['No grouping', 'Age']);
    expect(select()).toHaveDisplayValue('No grouping');
    rerender(view(null));
    expect(select()).toHaveDisplayValue('No grouping');
    expect(bodies()).toHaveLength(1);
  });

  it('columnVisible false for the sorted column drops the sort', async () => {
    const user = userEvent.setup();
    const { rerender } = render(view(null));
    await groupBy(user, 'Team');
    await user.click(headerButton('Age'));
    expect(groups()[0]).toEqual(['Team: Identity (3)', ['Bea', 'Ines', 'Lena']]);
    rerender(view('age'));
    expect(document.querySelector('[aria-sort]')).toBeNull();
    expect(groups()).toEqual(BY_TEAM);
  });
});

describe('a table with detail', () => {
  const ROWS: readonly Letter[] = [...LETTERS, { id: 'l4', eventType: 'org.deleted', owner: 'iam', payload: null }];
  const letters = (rows: readonly Letter[] = ROWS): ReactElement => <DataTable table={lettersTable} rows={rows} context={{ org: 'a', showOwner: true }} mode={COMPLETE} label="Letters" />;
  /** The record id of each body. A group header has its text here. */
  const layout = (): (string | null)[] =>
    bodies().map(
      (body) =>
        body.getAttribute('data-id') ??
        within(body)
          .getByRole('button')
          .textContent.replace(/[^\w: ()]/g, ''),
    );

  it('a group header is alone in its own tbody, and its th has no scope', async () => {
    const user = userEvent.setup();
    render(letters());
    await groupBy(user, 'Owner');
    expect(layout()).toEqual(['Owner: iam (2)', 'l1', 'l4', 'Owner: agents (1)', 'l2', 'Owner: gateway (1)', 'l3']);
    const cell = headerButton('Owner: iam (2)').closest('th');
    expect(cell).not.toHaveAttribute('scope');
    expect(cell).toHaveAttribute('colspan', '3');
    expect(bodies()[0]?.rows).toHaveLength(1);
    // Record l1 has its detail row in its own tbody.
    expect(bodies()[1]?.rows).toHaveLength(2);
    for (const body of bodies()) expect(body).toHaveClass(LAST_BORDER);
    await user.click(headerButton('Owner: iam (2)'));
    expect(layout()).toEqual(['Owner: iam (2)', 'Owner: agents (1)', 'l2', 'Owner: gateway (1)', 'l3']);
  });

  it('one closed group is one tbody, so its last row has no border', async () => {
    const user = userEvent.setup();
    render(letters(ROWS.filter((row) => row.owner === 'iam')));
    await groupBy(user, 'Owner');
    expect(bodies()[0]).toHaveClass(LAST_BORDER);
    await user.click(headerButton('Owner: iam (2)'));
    expect(bodies()).toHaveLength(1);
    expect(bodies()[0]).not.toHaveClass(LAST_BORDER);
  });

  it('has no axe violations', async () => {
    const user = userEvent.setup();
    render(letters());
    await groupBy(user, 'Owner');
    await user.click(headerButton('Owner: agents (1)'));
    await expectNoAxeViolations();
  });
});

it('a group label with HTML text stays text in the header and in the select', async () => {
  const user = userEvent.setup();
  const html = '<img src=x alt="bad">';
  const table = defineDataTable<Person>({
    rowId: (row) => row.id,
    columns: (col) => [col.accessor('name', { header: 'Name', rowHeader: true }), col.accessor('team', { header: `<b>Team</b>`, group: true, groupLabel: () => html })],
  });
  const { container } = render(people(PEOPLE.slice(0, 3), table));
  expect(within(select()).getByRole('option', { name: '<b>Team</b>' })).toBeInTheDocument();
  // user-event compares a text with the escaped HTML of an option, so this call uses the value.
  await groupBy(user, 'team');
  expect(groups().map(([header]) => header)).toEqual([`<b>Team</b>: ${html} (2)`, `<b>Team</b>: ${html} (1)`]);
  expect(container.querySelector('img, b')).toBeNull();
});

it('has no axe violations with open and with closed groups', async () => {
  const user = userEvent.setup();
  render(people());
  await groupBy(user, 'Team');
  await expectNoAxeViolations();
  await user.click(headerButton('Team: Billing (3)'));
  await expectNoAxeViolations();
});
