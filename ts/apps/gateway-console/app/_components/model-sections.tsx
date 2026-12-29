// SPDX-License-Identifier: Apache-2.0
//
// The rows of the four sections of the Models tab (SMA-1019 spec § 5.2). Each section is its own
// component, so a control can be added to its rows: the key rows take their controls from KeyPanel
// (./key-panel.tsx), and the model rows from ModelPanel (./model-panel.tsx). The others are read
// only. They get plain data only. A section heading, a denial and an error are the block's work (../(console)/models/block.tsx).
//
// Each section is a table that loads completely, so a column header sorts it and a filter shows for a
// long list (SMA-1107 spec § 8, § 9). One record is one <TableBody>: the facts, and below them the
// price and limit line, the base URL and the controls of the record. The body has the key of the
// record, so a sort keeps the state of the controls. CLIENT module, because of useTableView.
'use client';

import type { ReactElement, ReactNode } from 'react';
import { EmptyState, SortableTableHead, Table, TableBody, TableCell, TableFilter, TableHead, TableHeader, TableRow, useTableView, type TableView } from '@paigasus/ui';
import { MODELS_COPY, type NodeKindWord } from '../(console)/models/copy';
import { API_SUPPORT_LABEL, PROVIDER_LABEL, priceText, type AvailableRow, type GrantedRow, type KeyRow, type ModelRowView, type ProviderName } from '../(console)/models/view';

const count = (value: number): string => value.toLocaleString('en-US');

const plural = (value: number, word: string): string => `${String(value)} ${word}${value === 1 ? '' : 's'}`;

const providerText = (provider: ProviderName | null): string => (provider === null ? '' : PROVIDER_LABEL[provider]);

/** The text of an empty section. One sentence with no heading, so not the EmptyState of @paigasus/ui. */
function Empty({ text }: { readonly text: string }): ReactElement {
  return <p className="border-border text-foreground rounded-pgs border border-dashed p-8 text-center text-sm font-medium wrap-anywhere">{text}</p>;
}

/** The filter and the table of a section. With no match, the filter stays and a message replaces the table. */
function SectionTable<T, K extends string>({
  view,
  total,
  filterLabel,
  head,
  children,
}: {
  readonly view: TableView<T, K>;
  readonly total: number;
  readonly filterLabel: string;
  readonly head: ReactNode;
  readonly children: ReactNode;
}): ReactElement {
  return (
    <div className="flex flex-col gap-3">
      <TableFilter label={filterLabel} value={view.filter} onValueChange={view.setFilter} shown={view.rows.length} total={total} />
      {view.rows.length === 0 ? (
        <EmptyState title={MODELS_COPY.noMatch} headingLevel={3} />
      ) : (
        <Table>
          <TableHeader>
            <TableRow>{head}</TableRow>
          </TableHeader>
          {children}
        </Table>
      )}
    </div>
  );
}

/** One record: one body, so its second row stays with its facts in each sort order. */
function Record({ testId, columns, extra, children }: { readonly testId: string; readonly columns: number; readonly extra?: ReactNode; readonly children: ReactNode }): ReactElement {
  return (
    <TableBody data-testid={testId} className="border-border border-b last:border-b-0">
      <TableRow className="border-b-0">{children}</TableRow>
      {extra === undefined ? null : (
        <TableRow className="border-b-0">
          <TableCell colSpan={columns} className="pt-0">
            {extra}
          </TableCell>
        </TableRow>
      )}
    </TableBody>
  );
}

/** The name cell of a record. A long name with no space wraps. */
function NameCell({ name }: { readonly name: string }): ReactElement {
  return (
    <th scope="row" className="p-2 text-left align-middle font-medium wrap-anywhere">
      {name}
    </th>
  );
}

function Cell({ children }: { readonly children: ReactNode }): ReactElement {
  return <TableCell className="wrap-anywhere">{children}</TableCell>;
}

const statusText = (active: boolean): string => (active ? MODELS_COPY.active : MODELS_COPY.disabled);

export function KeysSection({
  rows,
  showUsedBy,
  controls,
}: {
  readonly rows: readonly KeyRow[];
  readonly showUsedBy: boolean;
  /** The controls of one row. Absent for a person who cannot change a key. */
  readonly controls?: (row: KeyRow) => ReactNode;
}): ReactElement {
  const view = useTableView(rows, {
    columns: { name: (row) => row.name, provider: (row) => providerText(row.provider), status: (row) => statusText(row.active), usedBy: (row) => row.usedBy.length },
    filterText: (row) => `${row.name} ${providerText(row.provider)}`,
  });
  if (rows.length === 0) return <Empty text={MODELS_COPY.noKeys} />;
  const columns = showUsedBy ? 5 : 4;
  return (
    <SectionTable
      view={view}
      total={rows.length}
      filterLabel={MODELS_COPY.filterKeys}
      head={
        <>
          <SortableTableHead label={MODELS_COPY.columnName} {...view.sortProps('name')} />
          <SortableTableHead label={MODELS_COPY.columnProvider} {...view.sortProps('provider')} />
          <TableHead>{MODELS_COPY.columnKey}</TableHead>
          <SortableTableHead label={MODELS_COPY.columnStatus} {...view.sortProps('status')} />
          {showUsedBy ? <SortableTableHead label={MODELS_COPY.columnUsedBy} {...view.sortProps('usedBy')} /> : null}
        </>
      }
    >
      {view.rows.map((row) => {
        const below = controls?.(row);
        const extra =
          row.baseUrl === null && below === undefined ? undefined : (
            <div className="flex flex-col gap-1">
              {row.baseUrl === null ? null : <p className="text-muted-foreground break-all">{row.baseUrl}</p>}
              {below}
            </div>
          );
        return (
          <Record key={row.id} testId="model-key-row" columns={columns} extra={extra}>
            <NameCell name={row.name} />
            <Cell>{providerText(row.provider)}</Cell>
            <Cell>{row.hint === '' ? '' : `ends in ${row.hint}`}</Cell>
            <Cell>{statusText(row.active)}</Cell>
            {showUsedBy ? <Cell>{plural(row.usedBy.length, 'model')}</Cell> : null}
          </Record>
        );
      })}
    </SectionTable>
  );
}

function priceLine(prices: ModelRowView['prices']): string {
  const main = `${priceText(prices.input)} in · ${priceText(prices.output)} out`;
  const cacheRead = prices.cacheRead === null ? '' : ` · ${priceText(prices.cacheRead)} cache read`;
  const cacheWrite = prices.cacheWrite === null ? '' : ` · ${priceText(prices.cacheWrite)} cache write`;
  return `${main}${cacheRead}${cacheWrite} per 1M tokens`;
}

const modelStatus = (row: ModelRowView): string => row.notUsable ?? statusText(row.active);

export function ModelsSection({
  rows,
  controls,
}: {
  readonly rows: readonly ModelRowView[];
  /** The controls of one row. Absent for a person who cannot change a model. */
  readonly controls?: (row: ModelRowView) => ReactNode;
}): ReactElement {
  const view = useTableView(rows, {
    columns: {
      name: (row) => row.name,
      provider: (row) => providerText(row.provider),
      vendorModel: (row) => row.vendorModel,
      key: (row) => row.keyName,
      status: modelStatus,
    },
    filterText: (row) => `${row.name} ${providerText(row.provider)} ${row.vendorModel}`,
  });
  if (rows.length === 0) return <Empty text={MODELS_COPY.noModels} />;
  return (
    <SectionTable
      view={view}
      total={rows.length}
      filterLabel={MODELS_COPY.filterModels}
      head={
        <>
          <SortableTableHead label={MODELS_COPY.columnName} {...view.sortProps('name')} />
          <SortableTableHead label={MODELS_COPY.columnProvider} {...view.sortProps('provider')} />
          <SortableTableHead label={MODELS_COPY.columnVendorModel} {...view.sortProps('vendorModel')} />
          <TableHead>{MODELS_COPY.columnApi}</TableHead>
          <SortableTableHead label={MODELS_COPY.columnKey} {...view.sortProps('key')} />
          <SortableTableHead label={MODELS_COPY.columnStatus} {...view.sortProps('status')} />
        </>
      }
    >
      {view.rows.map((row) => (
        <Record
          key={row.id}
          testId="model-row"
          columns={6}
          extra={
            <div className="flex flex-col gap-1">
              <p className="text-muted-foreground flex flex-wrap gap-x-3">
                <span>{priceLine(row.prices)}</span>
                <span>{`max output ${count(row.maxOutputTokens)}`}</span>
                <span>{`context ${count(row.contextWindowTokens)}`}</span>
                {row.grantCount === null ? null : <span>{plural(row.grantCount, 'grant')}</span>}
              </p>
              {controls?.(row)}
            </div>
          }
        >
          <NameCell name={row.name} />
          <Cell>{providerText(row.provider)}</Cell>
          <Cell>{row.vendorModel}</Cell>
          <Cell>{row.apiSupport === null ? '' : API_SUPPORT_LABEL[row.apiSupport]}</Cell>
          <Cell>{row.keyName ?? ''}</Cell>
          <Cell>{modelStatus(row)}</Cell>
        </Record>
      ))}
    </SectionTable>
  );
}

const grantedStatus = (row: GrantedRow): string => (row.statusKnown ? (row.notUsable ?? MODELS_COPY.usable) : '');

export function GrantedSection({ rows, kind }: { readonly rows: readonly GrantedRow[]; readonly kind: NodeKindWord }): ReactElement {
  const view = useTableView(rows, {
    columns: {
      name: (row) => row.name,
      provider: (row) => providerText(row.provider),
      owner: (row) => row.ownerLabel,
      status: (row) => (row.statusKnown ? grantedStatus(row) : null),
    },
    filterText: (row) => `${row.name} ${providerText(row.provider)} ${row.ownerLabel}`,
  });
  if (rows.length === 0) return <Empty text={MODELS_COPY.noGranted(kind)} />;
  return (
    <SectionTable
      view={view}
      total={rows.length}
      filterLabel={MODELS_COPY.filterGranted}
      head={
        <>
          <SortableTableHead label={MODELS_COPY.columnName} {...view.sortProps('name')} />
          <SortableTableHead label={MODELS_COPY.columnProvider} {...view.sortProps('provider')} />
          <SortableTableHead label={MODELS_COPY.columnOwner} {...view.sortProps('owner')} />
          <SortableTableHead label={MODELS_COPY.columnStatus} {...view.sortProps('status')} />
        </>
      }
    >
      {view.rows.map((row) => (
        <Record key={row.modelId} testId="granted-row" columns={4}>
          <NameCell name={row.name} />
          <Cell>{providerText(row.provider)}</Cell>
          <Cell>{row.ownerLabel}</Cell>
          <Cell>{grantedStatus(row)}</Cell>
        </Record>
      ))}
    </SectionTable>
  );
}

export function AvailableSection({ rows, kind }: { readonly rows: readonly AvailableRow[]; readonly kind: NodeKindWord }): ReactElement {
  const view = useTableView(rows, {
    columns: { name: (row) => row.name, provider: (row) => providerText(row.provider), owner: (row) => row.ownerLabel },
    filterText: (row) => `${row.name} ${providerText(row.provider)} ${row.ownerLabel}`,
  });
  if (rows.length === 0) return <Empty text={MODELS_COPY.noAvailable(kind)} />;
  return (
    <SectionTable
      view={view}
      total={rows.length}
      filterLabel={MODELS_COPY.filterAvailable}
      head={
        <>
          <SortableTableHead label={MODELS_COPY.columnName} {...view.sortProps('name')} />
          <SortableTableHead label={MODELS_COPY.columnProvider} {...view.sortProps('provider')} />
          <SortableTableHead label={MODELS_COPY.columnOwner} {...view.sortProps('owner')} />
        </>
      }
    >
      {view.rows.map((row) => (
        <Record key={row.name} testId="available-row" columns={3}>
          <NameCell name={row.name} />
          <Cell>{providerText(row.provider)}</Cell>
          <Cell>{row.ownerLabel}</Cell>
        </Record>
      ))}
    </SectionTable>
  );
}
