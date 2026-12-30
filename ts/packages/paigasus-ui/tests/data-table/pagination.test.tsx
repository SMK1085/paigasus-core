// SPDX-License-Identifier: Apache-2.0
//
// The page controls of DataTable in complete mode (SMA-1133).
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { describe, expect, it } from 'vitest';
import { DataTable, defineDataTable, type DataTableMode } from '../../src/data-table/index';
import { expectNoAxeViolations } from '../axe';
import { makePeople, peopleTable, type Person } from './support';

const COMPLETE: DataTableMode = { kind: 'complete', truncated: false };

const people = (count: number, mode: DataTableMode = COMPLETE): ReactElement => <DataTable table={peopleTable} rows={makePeople(count)} mode={mode} label="People" />;

const names = (): (string | null)[] => screen.getAllByRole('rowheader').map((cell) => cell.textContent);
/** The names of the generated rows from `first` to `last`. The first row has the number 1. */
const range = (first: number, last: number): string[] =>
  makePeople(last)
    .slice(first - 1)
    .map((person) => person.name);
const previous = (): HTMLElement => screen.getByRole('button', { name: 'Previous' });
const next = (): HTMLElement => screen.getByRole('button', { name: 'Next' });
const pageText = (): string | null => screen.getByText(/^Page \d+ of \d+$/).textContent;

function expectNoPages(): void {
  expect(screen.queryByRole('navigation')).toBeNull();
  expect(screen.queryByRole('button', { name: 'Previous' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Next' })).toBeNull();
  expect(screen.queryByText(/^Page /)).toBeNull();
}

describe('the page controls', () => {
  it.each([12, 50])('the footer is absent when the rows fit on one page (%i rows)', (count) => {
    render(people(count));
    expect(names()).toEqual(range(1, count));
    expectNoPages();
    expect(screen.getByRole('table').parentElement?.nextElementSibling).toBeNull();
  });

  it('page 1 shows rows 1 to 50 and the text "Page 1 of 3"', () => {
    render(people(120));
    expect(names()).toEqual(range(1, 50));
    expect(pageText()).toBe('Page 1 of 3');
    for (const button of [previous(), next()]) expect(button).toHaveAttribute('type', 'button');
  });

  it('Next shows rows 51 to 100, and Previous goes back', async () => {
    const user = userEvent.setup();
    render(people(120));
    await user.click(next());
    expect(names()).toEqual(range(51, 100));
    expect(pageText()).toBe('Page 2 of 3');
    for (const button of [previous(), next()]) expect(button).not.toHaveAttribute('aria-disabled');
    await user.click(previous());
    expect(names()).toEqual(range(1, 50));
    expect(pageText()).toBe('Page 1 of 3');
  });

  it('Previous has aria-disabled="true" on the first page, is not disabled, and a click does nothing', async () => {
    const user = userEvent.setup();
    render(people(120));
    expect(previous()).toHaveAttribute('aria-disabled', 'true');
    expect(previous()).not.toHaveAttribute('disabled');
    expect(next()).not.toHaveAttribute('aria-disabled');
    await user.click(previous());
    expect(previous()).toHaveFocus();
    expect(pageText()).toBe('Page 1 of 3');
    expect(names()).toEqual(range(1, 50));
    // A page index below zero in the state would make this click go to page 1 again.
    await user.click(next());
    expect(pageText()).toBe('Page 2 of 3');
  });

  it('Next has aria-disabled="true" on the last page, is not disabled, and a click does nothing', async () => {
    const user = userEvent.setup();
    render(people(120));
    await user.click(next());
    await user.click(next());
    expect(next()).toHaveAttribute('aria-disabled', 'true');
    expect(next()).not.toHaveAttribute('disabled');
    expect(previous()).not.toHaveAttribute('aria-disabled');
    await user.click(next());
    expect(pageText()).toBe('Page 3 of 3');
    expect(names()).toEqual(range(101, 120));
    await user.click(previous());
    expect(pageText()).toBe('Page 2 of 3');
  });

  it('the focus stays on the button after a click on Next at the last page change', async () => {
    const user = userEvent.setup();
    render(people(120));
    const button = next();
    await user.click(button);
    await user.click(button);
    expect(pageText()).toBe('Page 3 of 3');
    expect(document.activeElement).toBe(button);
  });

  it('the page text is in a live region of its own, which stays after a page change', async () => {
    const user = userEvent.setup();
    const { container } = render(people(120));
    const live = [...container.querySelectorAll('[aria-live="polite"]')].filter((region) => region.textContent.includes('Page'));
    expect(live.map((region) => region.textContent)).toEqual(['Page 1 of 3']);
    await user.click(next());
    expect(live[0]).toBeInTheDocument();
    expect(live[0]).toHaveTextContent(/^Page 2 of 3$/);
  });

  it('pageSize: 10 gives "Page 1 of 12"', () => {
    render(people(120, { ...COMPLETE, pageSize: 10 }));
    expect(pageText()).toBe('Page 1 of 12');
    expect(names()).toEqual(range(1, 10));
  });

  it.each([0, -5, 0.5, Number.NaN, Number.POSITIVE_INFINITY])('pageSize: %d gives the default page size', (pageSize) => {
    const { rerender } = render(people(120, { ...COMPLETE, pageSize }));
    expect(pageText()).toBe('Page 1 of 3');
    expect(names()).toEqual(range(1, 50));
    rerender(people(0, { ...COMPLETE, pageSize }));
    expect(screen.queryByRole('table')).toBeNull();
    expectNoPages();
  });

  it('the navigation has the name of the table', () => {
    const { unmount } = render(people(120));
    expect(within(screen.getByRole('navigation', { name: 'People pages' })).getAllByRole('button')).toEqual([previous(), next()]);
    unmount();
    render(
      <>
        <h2 id="people-heading">All people</h2>
        <DataTable table={peopleTable} rows={makePeople(120)} mode={COMPLETE} labelledBy="people-heading" />
      </>,
    );
    expect(screen.getByRole('navigation', { name: 'All people' })).toBeInTheDocument();
  });
});

describe('the page after a change', () => {
  it('a change of the sort goes to page 1', async () => {
    const user = userEvent.setup();
    render(people(120));
    const sortByName = (): Promise<void> => user.click(within(screen.getByRole('columnheader', { name: 'Name' })).getByRole('button'));
    await user.click(next());
    await sortByName();
    expect(pageText()).toBe('Page 1 of 3');
    expect(names()).toEqual(range(1, 50));
    await user.click(next());
    await sortByName();
    expect(pageText()).toBe('Page 1 of 3');
    // The sort reads all rows, not only the rows of the page.
    expect(names()).toEqual(range(71, 120).reverse());
  });

  it('a change of the filter goes to page 1', async () => {
    const user = userEvent.setup();
    render(people(120));
    await user.click(next());
    // All 120 rows match, so the page would also exist without the change.
    await user.type(screen.getByRole('searchbox'), 'person');
    expect(pageText()).toBe('Page 1 of 3');
    await user.click(next());
    await user.clear(screen.getByRole('searchbox'));
    expect(pageText()).toBe('Page 1 of 3');
  });

  it('a sort that the table drops with its hidden column goes to page 1', async () => {
    const user = userEvent.setup();
    const table = defineDataTable<Person, { readonly showAge: boolean }>({
      rowId: (row) => row.id,
      columns: (col) => [col.accessor('name', { header: 'Name', rowHeader: true }), col.accessor('age', { header: 'Age', sort: true })],
      columnVisible: (columnId, context) => columnId !== 'age' || context.showAge,
    });
    const view = (showAge: boolean): ReactElement => <DataTable table={table} rows={makePeople(120)} context={{ showAge }} mode={COMPLETE} label="People" />;
    const { rerender } = render(view(true));
    await user.click(screen.getByRole('button', { name: 'Age' }));
    await user.click(next());
    rerender(view(false));
    expect(pageText()).toBe('Page 1 of 3');
    expect(names()).toEqual(range(1, 50));
  });

  it('new rows keep the page', async () => {
    const user = userEvent.setup();
    const { rerender } = render(people(120));
    await user.click(next());
    rerender(people(121));
    expect(await screen.findByText('Page 2 of 3')).toBeInTheDocument();
    expect(names()).toEqual(range(51, 100));
  });

  it('fewer rows show the last page that exists', async () => {
    const user = userEvent.setup();
    const { rerender } = render(people(120));
    await user.click(next());
    await user.click(next());
    rerender(people(60));
    expect(pageText()).toBe('Page 2 of 2');
    expect(names()).toEqual(range(51, 60));
    // One click is sufficient, because the state has the page that shows.
    await user.click(previous());
    expect(pageText()).toBe('Page 1 of 2');
  });

  it('the filter count reads all rows, not the page', async () => {
    const user = userEvent.setup();
    render(people(120));
    await user.type(screen.getByRole('searchbox'), 'search');
    expect(screen.getByText('70 of 120 match')).toBeInTheDocument();
    expect(pageText()).toBe('Page 1 of 2');
    await user.click(next());
    expect(names()).toEqual(range(51, 70));
    expect(screen.getByText('70 of 120 match')).toBeInTheDocument();
  });
});

describe('the pages in the other modes', () => {
  it('a truncated complete list still has pages', async () => {
    const user = userEvent.setup();
    render(people(120, { kind: 'complete', truncated: true }));
    expect(names()).toEqual(range(1, 50));
    expect(pageText()).toBe('Page 1 of 3');
    await user.click(next());
    expect(names()).toEqual(range(51, 100));
    expect(pageText()).toBe('Page 2 of 3');
    for (const header of screen.getAllByRole('columnheader')) expect(within(header).queryByRole('button')).toBeNull();
    expect(screen.queryByRole('searchbox')).toBeNull();
  });

  it('a truncated complete list obeys pageSize', () => {
    render(people(120, { kind: 'complete', truncated: true, pageSize: 10 }));
    expect(names()).toEqual(range(1, 10));
    expect(pageText()).toBe('Page 1 of 12');
  });

  it('server mode with no pager shows all its rows', () => {
    render(people(120, { kind: 'server', pager: null }));
    expect(names()).toEqual(range(1, 120));
    expectNoPages();
  });
});

it('has no axe violations', async () => {
  render(people(120, { ...COMPLETE, pageSize: 20 }));
  expect(pageText()).toBe('Page 1 of 6');
  await expectNoAxeViolations();
});
