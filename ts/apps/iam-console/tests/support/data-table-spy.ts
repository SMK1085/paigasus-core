// SPDX-License-Identifier: Apache-2.0
//
// A spy on `DataTable` of @paigasus/ui/data-table. The real table renders, and the spy records its props.
// A test file makes the spy with `vi.hoisted` and gives it to `spyOnDataTable` in its `vi.mock` factory.
import type { Mock } from 'vitest';

export type TableProps = { readonly label?: string; readonly rows: readonly Record<string, unknown>[] };

export async function spyOnDataTable(importOriginal: () => Promise<unknown>, spy: Mock): Promise<object> {
  const actual = (await importOriginal()) as typeof import('@paigasus/ui/data-table');
  spy.mockImplementation(actual.DataTable);
  return { ...actual, DataTable: spy };
}

/** The props of the first render of the table with this `label`. With no `label`: of the first render. */
export function tableProps(spy: Mock, label?: string): TableProps {
  const calls = spy.mock.calls as unknown as readonly [TableProps][];
  const found = calls.find(([props]) => label === undefined || props.label === label);
  if (found === undefined) throw new Error(`No render of the table${label === undefined ? '' : ` "${label}"`}`);
  return found[0];
}
