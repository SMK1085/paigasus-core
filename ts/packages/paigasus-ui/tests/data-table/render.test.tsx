// SPDX-License-Identifier: Apache-2.0
//
// The markup, the server mode and the empty states of DataTable (SMA-1133).
import { act, render, screen, within } from '@testing-library/react';
import type { ReactElement } from 'react';
import { hydrateRoot } from 'react-dom/client';
import { renderToString } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { PagerProps } from '../../src/components/pager';
import { DataTable, defineDataTable, type DataTableMode } from '../../src/data-table/index';
import { LinkProvider, type LinkProps } from '../../src/nav/link';
import { expectNoAxeViolations } from '../axe';
import { lettersTable, PEOPLE, peopleTable, type Letter, type Person } from './support';

const COMPLETE: DataTableMode = { kind: 'complete', truncated: false };
const NO_PAGES: DataTableMode = { kind: 'server', pager: null };
const NONE: readonly Person[] = [];

const server = (hrefs: Partial<PagerProps> = {}): DataTableMode => ({ kind: 'server', pager: { label: 'People pages', previousHref: null, nextHref: null, ...hrefs } });

/** The first cell of each record. It is the row header with the name. */
const names = (): (string | null)[] => screen.getAllByRole('rowheader').map((cell) => cell.textContent);

function ZoneLink({ href, children }: LinkProps): ReactElement {
  return (
    <a href={href} data-zone="yes">
      {children}
    </a>
  );
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
});

describe('the markup', () => {
  it('renders a native table with the label', () => {
    render(<DataTable table={peopleTable} rows={PEOPLE} mode={COMPLETE} label="People" />);
    const table = screen.getByRole('table', { name: 'People' });
    expect(table.tagName).toBe('TABLE');
    expect(table).not.toHaveAttribute('role');
    expect(screen.queryByRole('grid')).toBeNull();
  });

  it('uses labelledBy', () => {
    render(
      <>
        <h2 id="people-title">All people</h2>
        <DataTable table={peopleTable} rows={PEOPLE} mode={COMPLETE} labelledBy="people-title" />
      </>,
    );
    expect(screen.getByRole('table', { name: 'All people' })).toHaveAttribute('aria-labelledby', 'people-title');
  });

  it('a caption names the table', () => {
    render(<DataTable table={peopleTable} rows={PEOPLE} mode={COMPLETE} label="People" caption="Newest people first" />);
    const table = screen.getByRole('table', { name: 'Newest people first' });
    expect(table).not.toHaveAttribute('aria-label');
    expect(table.querySelector('caption')).toHaveTextContent('Newest people first');
  });

  it.each([
    ['complete', COMPLETE],
    ['server', NO_PAGES],
  ])('renders one tbody and one row for each record, in the input order, in %s mode', (_name, mode) => {
    render(<DataTable table={peopleTable} rows={PEOPLE} mode={mode} label="People" />);
    const table = screen.getByRole<HTMLTableElement>('table');
    expect(table.tBodies).toHaveLength(1);
    expect(table.tBodies[0]?.rows).toHaveLength(PEOPLE.length);
    expect(names()).toEqual(PEOPLE.map((person) => person.name));
  });

  it('prints each value, and nothing for null', () => {
    render(<DataTable table={peopleTable} rows={PEOPLE.slice(6, 7)} mode={NO_PAGES} label="People" />);
    expect(screen.getAllByRole('cell').map((cell) => cell.textContent)).toEqual(['Identity', '', '2024-09-02', 'Edit Lena']);
  });

  it('a rowHeader column renders th scope=row', () => {
    render(<DataTable table={peopleTable} rows={PEOPLE.slice(0, 1)} mode={NO_PAGES} label="People" />);
    const cell = screen.getByText('Mira');
    expect(cell.tagName).toBe('TH');
    expect(cell).toHaveAttribute('scope', 'row');
  });

  it('a headerHidden column has an sr-only header text', () => {
    render(<DataTable table={peopleTable} rows={PEOPLE} mode={NO_PAGES} label="People" />);
    expect(within(screen.getByRole('columnheader', { name: 'Actions' })).getByText('Actions')).toHaveClass('sr-only');
    expect(screen.getByRole('columnheader', { name: 'Name' }).querySelector('.sr-only')).toBeNull();
  });

  it('align end adds text-right to the header and the cells', () => {
    render(<DataTable table={peopleTable} rows={PEOPLE.slice(0, 1)} mode={NO_PAGES} label="People" />);
    expect(screen.getByRole('columnheader', { name: 'Age' })).toHaveClass('text-right');
    expect(screen.getByRole('columnheader', { name: 'Age' })).not.toHaveClass('text-left');
    expect(screen.getByRole('cell', { name: '34' })).toHaveClass('text-right');
    expect(screen.getByRole('columnheader', { name: 'Team' })).not.toHaveClass('text-right');
    expect(screen.getByRole('cell', { name: 'Search' })).not.toHaveClass('text-right');
  });

  it('data-testid is on the table element', () => {
    render(<DataTable table={peopleTable} rows={PEOPLE} mode={NO_PAGES} label="People" data-testid="people" />);
    expect(screen.getByTestId('people')).toBe(screen.getByRole('table'));
  });

  it('a cell value with HTML text stays text', () => {
    const name = '<img src=x onerror=alert(1)>';
    const { container } = render(<DataTable table={peopleTable} rows={[{ id: 'x', name, team: null, age: null, joined: '' }]} mode={NO_PAGES} label="People" />);
    expect(container.querySelector('img')).toBeNull();
    expect(names()).toEqual([name]);
  });
});

describe('the row ids', () => {
  const person = (id: string, name: string): Person => ({ id, name, team: null, age: null, joined: '' });
  const letter = (id: string, eventType: string): Letter => ({ id, eventType, owner: 'iam', payload: null });
  const people = (rows: readonly Person[], mode: DataTableMode = NO_PAGES): ReactElement => <DataTable table={peopleTable} rows={rows} mode={mode} label="People" />;
  const letters = (rows: readonly Letter[]): ReactElement => <DataTable table={lettersTable} rows={rows} context={{ org: 'a', showOwner: true }} mode={NO_PAGES} label="Letters" />;
  const events = (): (string | null | undefined)[] => screen.getAllByTestId('letter-row').map((row) => row.firstElementChild?.textContent);

  it.each([
    ['server', NO_PAGES],
    ['complete', COMPLETE],
  ])('new rows replace two rows with the same id in %s mode', (_name, mode) => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const { rerender } = render(people([person('a', 'One'), person('a', 'Two')], mode));
    expect(names()).toEqual(['One', 'Two']);
    rerender(people([person('b', 'Three'), person('c', 'Four')], mode));
    expect(names()).toEqual(['Three', 'Four']);
    rerender(people([person('d', 'Five')], mode));
    expect(names()).toEqual(['Five']);
  });

  it('new rows replace two records with the same id in a table with detail', () => {
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const { rerender } = render(letters([letter('a', 'One'), letter('a', 'Two')]));
    expect(events()).toEqual(['One', 'Two']);
    rerender(letters([letter('b', 'Three'), letter('c', 'Four')]));
    expect(events()).toEqual(['Three', 'Four']);
    rerender(letters([letter('d', 'Five')]));
    expect(events()).toEqual(['Five']);
  });

  it('two rows with the same id both render, and one console error names the id', () => {
    const error = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const rows = [person('the "same" id', 'One'), person('the "same" id', 'Two')];
    const { rerender } = render(people(rows));
    expect(names()).toEqual(['One', 'Two']);
    expect(error).toHaveBeenCalledTimes(1);
    expect(error.mock.calls[0]?.join(' ')).toContain('the "same" id');
    rerender(people(rows));
    rerender(people([...rows]));
    expect(names()).toEqual(['One', 'Two']);
    expect(error).toHaveBeenCalledTimes(1);
  });

  it('logs nothing in production', () => {
    vi.stubEnv('NODE_ENV', 'production');
    const error = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    render(people([person('a', 'One'), person('a', 'Two')]));
    expect(names()).toEqual(['One', 'Two']);
    expect(error).not.toHaveBeenCalled();
  });

  it('two different ids with a space or a quote both render with no console error', () => {
    const error = vi.spyOn(console, 'error');
    render(people([person('a b', 'One'), person('a "b\'', 'Two')]));
    expect(names()).toEqual(['One', 'Two']);
    expect(error).not.toHaveBeenCalled();
  });
});

describe('server mode', () => {
  it.each([
    ['both hrefs', '/p', '/n'],
    ['only next', null, '/n'],
    ['only previous', '/p', null],
  ])('renders the Pager with the hrefs: %s', (_name, previousHref, nextHref) => {
    render(
      <LinkProvider link={ZoneLink}>
        <DataTable table={peopleTable} rows={PEOPLE} mode={server({ previousHref, nextHref })} label="People" />
      </LinkProvider>,
    );
    const links = within(screen.getByRole('navigation', { name: 'People pages' })).getAllByRole('link');
    expect(links.map((link) => link.getAttribute('href'))).toEqual([previousHref, nextHref].filter((href) => href !== null));
    for (const link of links) expect(link).toHaveAttribute('data-zone', 'yes');
  });

  it('puts the pager after the scroll container of the table', () => {
    render(<DataTable table={peopleTable} rows={PEOPLE} mode={server({ nextHref: '/n' })} label="People" />);
    const table = screen.getByRole('table');
    const nav = screen.getByRole('navigation');
    expect(table.parentElement).not.toContainElement(nav);
    expect(table.parentElement?.nextElementSibling).toBe(nav.parentElement);
  });

  it('renders no nav with pager null', () => {
    render(<DataTable table={peopleTable} rows={PEOPLE} mode={NO_PAGES} label="People" />);
    expect(screen.queryByRole('navigation')).toBeNull();
  });
});

describe('the states with no rows', () => {
  it.each([
    ['server', NO_PAGES],
    ['complete', COMPLETE],
  ])('%s mode with no rows and an empty prop shows the EmptyState at heading level 3 and no table', (_name, mode) => {
    render(<DataTable table={peopleTable} rows={NONE} mode={mode} label="People" empty={{ title: 'No people', description: 'Invite one.' }} />);
    expect(screen.getByRole('heading', { level: 3, name: 'No people' })).toBeInTheDocument();
    expect(screen.getByText('Invite one.')).toBeInTheDocument();
    expect(screen.queryByRole('table')).toBeNull();
  });

  it.each([2, 4] as const)('headingLevel: %i gives a heading of this level', (headingLevel) => {
    render(<DataTable table={peopleTable} rows={NONE} mode={NO_PAGES} label="People" empty={{ title: 'No people', headingLevel }} />);
    expect(screen.getByRole('heading', { name: 'No people' }).tagName).toBe(`H${String(headingLevel)}`);
  });

  it.each([
    ['server', NO_PAGES],
    ['server, with a pager that has no href,', server()],
    ['complete', COMPLETE],
  ])('%s mode with no rows and no empty prop renders no content, and the empty wrapper takes no space', (_name, mode) => {
    const { container } = render(<DataTable table={peopleTable} rows={NONE} mode={mode} label="People" />);
    // The CSS `:empty` matches only an element with no child.
    expect(container.firstElementChild).toBeEmptyDOMElement();
    expect(container.firstElementChild).toHaveClass('empty:hidden');
  });

  it('server mode with no rows and a previousHref shows "No more rows." and the pager', () => {
    render(<DataTable table={peopleTable} rows={NONE} mode={server({ previousHref: '/p' })} label="People" empty={{ title: 'No people' }} />);
    expect(screen.getByText('No more rows.')).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Previous' })).toHaveAttribute('href', '/p');
    expect(screen.queryByText('No people')).toBeNull();
    expect(screen.queryByRole('table')).toBeNull();
  });

  it('server mode with no rows and only a nextHref shows the empty state and the pager', () => {
    render(<DataTable table={peopleTable} rows={NONE} mode={server({ nextHref: '/n' })} label="People" empty={{ title: 'No people' }} />);
    expect(screen.getByRole('heading', { name: 'No people' })).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Next' })).toBeInTheDocument();
  });

  it('the toolbar renders with rows and with no rows', () => {
    const toolbar = <button type="button">Server filter</button>;
    const { rerender } = render(<DataTable table={peopleTable} rows={PEOPLE} mode={NO_PAGES} label="People" toolbar={toolbar} />);
    expect(screen.getByRole('button', { name: 'Server filter' })).toBeInTheDocument();
    rerender(<DataTable table={peopleTable} rows={NONE} mode={NO_PAGES} label="People" toolbar={toolbar} />);
    expect(screen.getByRole('button', { name: 'Server filter' })).toBeInTheDocument();
  });
});

describe('the server render and axe', () => {
  it('renderToString gives the table, and hydrateRoot gives no console error', async () => {
    const error = vi.spyOn(console, 'error');
    const recoverable = vi.fn();
    const view = <DataTable table={peopleTable} rows={PEOPLE} mode={server({ nextHref: '/n' })} label="People" />;
    const container = document.createElement('div');
    container.innerHTML = renderToString(view);
    document.body.append(container);
    expect(names()).toEqual(PEOPLE.map((person) => person.name));

    const root = await act(() => hydrateRoot(container, view, { onRecoverableError: recoverable }));
    expect(names()).toEqual(PEOPLE.map((person) => person.name));
    expect(error).not.toHaveBeenCalled();
    expect(recoverable).not.toHaveBeenCalled();

    act(() => {
      root.unmount();
    });
    container.remove();
  });

  it('has no axe violations in server mode with rows', async () => {
    render(<DataTable table={peopleTable} rows={PEOPLE} mode={server({ previousHref: '/p', nextHref: '/n' })} label="People" />);
    await expectNoAxeViolations();
  });

  it('has no axe violations with the empty state', async () => {
    render(<DataTable table={peopleTable} rows={NONE} mode={server({ nextHref: '/n' })} label="People" empty={{ title: 'No people' }} />);
    await expectNoAxeViolations();
  });
});

describe('a column with nowrap', () => {
  const table = defineDataTable<Person>({
    rowId: (row) => row.id,
    columns: (col) => [
      col.accessor('name', { header: 'Name', rowHeader: true, nowrap: true }),
      col.accessor('team', { header: 'Team', sort: true, nowrap: true, cellProps: () => ({ className: 'font-mono' }) }),
      col.accessor('age', { header: 'Age' }),
    ],
  });

  it('keeps the header and the cells of the column on one line, and no other column', () => {
    render(<DataTable table={table} rows={PEOPLE.slice(0, 1)} mode={COMPLETE} label="People" />);
    const [name, team, age] = screen.getAllByRole('columnheader');
    expect(name).toHaveClass('whitespace-nowrap');
    expect(team).toHaveClass('whitespace-nowrap');
    expect(age).not.toHaveClass('whitespace-nowrap');
    expect(screen.getByRole('rowheader')).toHaveClass('whitespace-nowrap');
    const cells = screen.getAllByRole('cell');
    expect(cells[0]).toHaveClass('whitespace-nowrap', 'font-mono');
    expect(cells[1]).not.toHaveClass('whitespace-nowrap');
  });

  it("with 'cells', lets the header wrap on a narrow window and keeps the cells on one line", () => {
    const narrow = defineDataTable<Person>({
      rowId: (row) => row.id,
      columns: (col) => [col.accessor('name', { header: 'Name', rowHeader: true, nowrap: 'cells' }), col.accessor('age', { header: 'Age', align: 'end', nowrap: 'cells' })],
    });
    render(<DataTable table={narrow} rows={PEOPLE.slice(0, 1)} mode={COMPLETE} label="People" />);
    for (const header of screen.getAllByRole('columnheader')) {
      expect(header).toHaveClass('sm:whitespace-nowrap');
      expect(header).not.toHaveClass('whitespace-nowrap');
    }
    expect(screen.getByRole('rowheader')).toHaveClass('whitespace-nowrap');
    expect(screen.getByRole('cell')).toHaveClass('whitespace-nowrap');
  });
});
