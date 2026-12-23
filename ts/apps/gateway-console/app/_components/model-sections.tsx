// SPDX-License-Identifier: Apache-2.0
//
// The rows of the four sections of the Models tab (SMA-1019 spec § 5.2). Each section is its own
// component, so a control can be added to its rows: the key rows take their controls from KeyPanel
// (./key-panel.tsx), and the model rows from ModelPanel (./model-panel.tsx). The others are read
// only. They get plain data only. A section heading, a denial and an error are the block's work (../(console)/models/block.tsx).
import type { ReactElement, ReactNode } from 'react';
import { MODELS_COPY, type NodeKindWord } from '../(console)/models/copy';
import { PROVIDER_LABEL, priceText, type AvailableRow, type GrantedRow, type KeyRow, type ModelRowView } from '../(console)/models/view';

const count = (value: number): string => value.toLocaleString('en-US');

const plural = (value: number, word: string): string => `${String(value)} ${word}${value === 1 ? '' : 's'}`;

function Rows({ children }: { readonly children: ReactNode }): ReactElement {
  return <ul className="divide-border flex flex-col divide-y text-sm">{children}</ul>;
}

/**
 * The text of an empty section. Not the EmptyState of @paigasus/ui: its title is an h2, the level of
 * the section heading.
 */
function Empty({ text }: { readonly text: string }): ReactElement {
  return <p className="border-border text-foreground rounded-pgs border border-dashed p-8 text-center text-sm font-medium wrap-anywhere">{text}</p>;
}

/** The first line of a row: the name, and then the short facts. A long name with no space wraps. */
function Line({ name, facts }: { readonly name?: string; readonly facts: readonly (string | null)[] }): ReactElement {
  return (
    <p className="flex flex-wrap gap-x-3 gap-y-1 wrap-anywhere">
      {name === undefined ? null : <span className="font-medium">{name}</span>}
      {facts
        .filter((fact) => fact !== null && fact !== '')
        .map((fact) => (
          <span key={fact}>{fact}</span>
        ))}
    </p>
  );
}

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
  if (rows.length === 0) return <Empty text={MODELS_COPY.noKeys} />;
  return (
    <Rows>
      {rows.map((row) => (
        <li key={row.id} data-testid="model-key-row" className="flex flex-col gap-1 py-2">
          <Line
            name={row.name}
            facts={[
              PROVIDER_LABEL[row.provider],
              row.hint === '' ? null : `ends in ${row.hint}`,
              row.active ? MODELS_COPY.active : MODELS_COPY.disabled,
              showUsedBy ? `Used by ${plural(row.usedBy.length, 'model')}` : null,
            ]}
          />
          {row.baseUrl === null ? null : <p className="text-muted-foreground break-all">{row.baseUrl}</p>}
          {controls?.(row)}
        </li>
      ))}
    </Rows>
  );
}

function priceLine(prices: ModelRowView['prices']): string {
  const main = `${priceText(prices.input)} in · ${priceText(prices.output)} out`;
  const cacheRead = prices.cacheRead === null ? '' : ` · ${priceText(prices.cacheRead)} cache read`;
  const cacheWrite = prices.cacheWrite === null ? '' : ` · ${priceText(prices.cacheWrite)} cache write`;
  return `${main}${cacheRead}${cacheWrite} per 1M tokens`;
}

export function ModelsSection({
  rows,
  controls,
}: {
  readonly rows: readonly ModelRowView[];
  /** The controls of one row. Absent for a person who cannot change a model. */
  readonly controls?: (row: ModelRowView) => ReactNode;
}): ReactElement {
  if (rows.length === 0) return <Empty text={MODELS_COPY.noModels} />;
  return (
    <Rows>
      {rows.map((row) => (
        <li key={row.id} data-testid="model-row" className="flex flex-col gap-1 py-2">
          <Line
            name={row.name}
            facts={[
              `${row.provider === null ? '' : `${PROVIDER_LABEL[row.provider]} · `}${row.vendorModel}`,
              row.keyName === null ? null : `key: ${row.keyName}`,
              row.notUsable ?? (row.active ? MODELS_COPY.active : MODELS_COPY.disabled),
            ]}
          />
          <p className="text-muted-foreground flex flex-wrap gap-x-3">
            <span>{priceLine(row.prices)}</span>
            <span>{`max output ${count(row.maxOutputTokens)}`}</span>
            <span>{`context ${count(row.contextWindowTokens)}`}</span>
            {row.grantCount === null ? null : <span>{plural(row.grantCount, 'grant')}</span>}
          </p>
          {controls?.(row)}
        </li>
      ))}
    </Rows>
  );
}

export function GrantedSection({ rows, kind }: { readonly rows: readonly GrantedRow[]; readonly kind: NodeKindWord }): ReactElement {
  if (rows.length === 0) return <Empty text={MODELS_COPY.noGranted(kind)} />;
  return (
    <Rows>
      {rows.map((row) => (
        <li key={row.modelId} data-testid="granted-row" className="py-2">
          <Line name={row.name} facts={[row.provider === null ? null : PROVIDER_LABEL[row.provider], row.ownerLabel, row.statusKnown ? (row.notUsable ?? MODELS_COPY.usable) : null]} />
        </li>
      ))}
    </Rows>
  );
}

export function AvailableSection({ rows, kind }: { readonly rows: readonly AvailableRow[]; readonly kind: NodeKindWord }): ReactElement {
  return (
    <div className="flex flex-col gap-2">
      {rows.length === 0 ? (
        <Empty text={MODELS_COPY.noAvailable(kind)} />
      ) : (
        <Rows>
          {rows.map((row) => (
            <li key={row.name} data-testid="available-row" className="py-2">
              <Line name={row.name} facts={[PROVIDER_LABEL[row.provider], row.ownerLabel]} />
            </li>
          ))}
        </Rows>
      )}
      <p className="text-muted-foreground text-sm">{MODELS_COPY.anthropicOnly}</p>
    </div>
  );
}
