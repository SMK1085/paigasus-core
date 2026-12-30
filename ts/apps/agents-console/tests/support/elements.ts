// SPDX-License-Identifier: Apache-2.0
//
// Reads a React element tree without a render. The table tests use it to read the props of DataTable.
import { isValidElement, type ReactElement, type ReactNode } from 'react';

/** Every element in the tree whose component is called `name`. It walks `children`, and calls no component. */
export function elementsNamed(node: ReactNode, name: string, out: ReactElement<Record<string, unknown>>[] = []): ReactElement<Record<string, unknown>>[] {
  if (Array.isArray(node)) {
    for (const child of node as ReactNode[]) elementsNamed(child, name, out);
    return out;
  }
  if (!isValidElement(node)) return out;
  const element = node as ReactElement<Record<string, unknown>>;
  if (typeof element.type === 'function' && element.type.name === name) out.push(element);
  elementsNamed(element.props['children'] as ReactNode, name, out);
  return out;
}

export type DataTableTestProps = {
  readonly rows: readonly unknown[];
  readonly label: string;
  readonly mode: unknown;
  readonly empty: unknown;
  readonly context?: Readonly<Record<string, unknown>>;
  readonly 'data-testid': string;
};

/** The props of the one DataTable in `node`. They are the values that go to the browser. */
export function dataTableProps(node: ReactNode): DataTableTestProps {
  const found = elementsNamed(node, 'DataTable');
  if (found.length !== 1) throw new Error(`expected one DataTable, found ${String(found.length)}`);
  return found[0]?.props as unknown as DataTableTestProps;
}
