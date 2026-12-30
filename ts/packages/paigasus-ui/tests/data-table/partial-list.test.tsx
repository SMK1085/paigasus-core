// SPDX-License-Identifier: Apache-2.0
//
// Guard (d) of the table layer (SMA-1133): a table that has only a part of its list gets no sort, no
// filter and no grouping, because each of them would show a wrong result for the full list.
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { describe, expect, it } from 'vitest';
import { DataTable, type DataTableMode } from '../../src/data-table/index';
import { PEOPLE, peopleTable } from './support';

const COMPLETE: DataTableMode = { kind: 'complete', truncated: false };
const TRUNCATED: DataTableMode = { kind: 'complete', truncated: true };

const people = (mode: DataTableMode): ReactElement => <DataTable table={peopleTable} rows={PEOPLE} mode={mode} label="People" />;

const INPUT_ORDER = PEOPLE.map((person) => person.name);
const names = (): (string | null)[] => screen.getAllByRole('rowheader').map((cell) => cell.textContent);
const headerButtons = (): HTMLElement[] => screen.getAllByRole('columnheader').flatMap((cell) => within(cell).queryAllByRole('button'));

function expectNoControls(): void {
  expect(headerButtons()).toEqual([]);
  expect(screen.queryByRole('searchbox')).toBeNull();
  expect(screen.queryByRole('combobox')).toBeNull();
  expect(names()).toEqual(INPUT_ORDER);
}

describe('a partial list', () => {
  it.each<[string, DataTableMode]>([
    ['server mode', { kind: 'server', pager: null }],
    ['complete mode with truncated: true', TRUNCATED],
  ])('%s has no sort button, no filter and no group control', (_name, mode) => {
    render(people(mode));
    expectNoControls();
  });

  it('complete mode with truncated: false has the controls (negative control)', () => {
    render(people(COMPLETE));
    expect(headerButtons().map((button) => button.textContent)).toEqual(['Name', 'Team', 'Age', 'Joined']);
    expect(screen.getByRole('searchbox')).toBeInTheDocument();
    expect(screen.getByRole('combobox', { name: 'Group by' })).toBeInTheDocument();
  });

  it('a list that becomes partial loses its active sort and filter', async () => {
    const user = userEvent.setup();
    const { rerender } = render(people(COMPLETE));
    await user.click(screen.getByRole('button', { name: 'Name' }));
    await user.type(screen.getByRole('searchbox'), 'search');
    expect(names()).toEqual(['Mira', 'noor', 'Oskar', 'Paul']);
    rerender(people(TRUNCATED));
    expectNoControls();
    expect(document.querySelector('[aria-sort]')).toBeNull();
  });

  it('a list that becomes partial loses its active grouping and gets its pages', async () => {
    const user = userEvent.setup();
    const { rerender } = render(people({ ...COMPLETE, pageSize: 5 }));
    await user.selectOptions(screen.getByRole('combobox'), 'Team');
    expect(document.querySelectorAll('tbody')).toHaveLength(4);
    expect(screen.queryByRole('navigation')).toBeNull();
    rerender(people({ ...TRUNCATED, pageSize: 5 }));
    expect(screen.queryByRole('combobox')).toBeNull();
    expect(document.querySelectorAll('tbody')).toHaveLength(1);
    expect(names()).toEqual(INPUT_ORDER.slice(0, 5));
    expect(screen.getByText('Page 1 of 3')).toBeInTheDocument();
  });
});
