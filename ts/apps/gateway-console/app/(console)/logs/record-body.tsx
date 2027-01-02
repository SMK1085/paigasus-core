// SPDX-License-Identifier: Apache-2.0
//
// The cards of one record (SMA-1163). SERVER component. A page AWAITS `recordContent` as a function
// (see error-tail.tsx).
import type { ReactElement, ReactNode } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import { DateTime, FactItem, FactList, SectionCard } from '@paigasus/ui';
import { Estimated } from '../usage/cells';
import { UsageUnavailable } from '../usage/frame';
import { visibleName } from '../usage/names';
import { UsageSectionError } from '../usage/usage-error';
import { LOGS_COPY } from './copy';
import type { RecordLoad } from './record-load';
import type { Fact, RecordView } from './record-view';

function Value({ fact }: { readonly fact: Fact }): ReactElement {
  let value: ReactNode = fact.value;
  if (fact.kind === 'name') value = <bdi>{visibleName(fact.value)}</bdi>;
  if (fact.kind === 'time') {
    // A person reads the shared format. A tool copies the exact text.
    value = (
      <>
        <DateTime value={fact.value} seconds /> <span className="text-muted-foreground text-xs whitespace-nowrap sm:ml-1">{fact.value}</span>
      </>
    );
  }
  return (
    <>
      {fact.href === undefined ? (
        value
      ) : (
        <ZoneLink href={fact.href} prefetch={false} className="underline">
          {value}
        </ZoneLink>
      )}
      {fact.estimated === true ? <Estimated /> : null}
    </>
  );
}

function Card({ title, facts, children }: { readonly title: string; readonly facts: readonly Fact[]; readonly children?: ReactNode }): ReactElement {
  return (
    <SectionCard title={title}>
      <FactList>
        {facts.map((fact) => (
          <FactItem key={fact.label} label={fact.label}>
            <Value fact={fact} />
          </FactItem>
        ))}
      </FactList>
      {children}
    </SectionCard>
  );
}

export function RecordBody({ record }: { readonly record: RecordView }): ReactElement {
  return (
    <>
      <Card title="Request" facts={record.request} />
      <Card title="Model" facts={record.model} />
      <Card title="Caller" facts={record.caller}>
        {record.callerNote === null ? null : <p className="text-muted-foreground mt-2 text-sm">{record.callerNote}</p>}
      </Card>
      <Card title="Tokens and cost" facts={record.cost}>
        {record.parts.length === 0 ? null : (
          <ul aria-label={LOGS_COPY.partsLabel} className="mt-4 text-sm">
            {record.parts.map((part) => (
              <li key={part}>{part}</li>
            ))}
          </ul>
        )}
        {record.notes.map((note) => (
          <p key={note} className="text-muted-foreground mt-2 text-sm">
            {note}
          </p>
        ))}
      </Card>
      <Card title="References" facts={record.references}>
        {record.referenceNote === null ? null : <p className="text-muted-foreground mt-2 text-sm">{record.referenceNote}</p>}
      </Card>
    </>
  );
}

/** The part of a record page below its head. A page error and "not found" are for the page. */
export async function recordContent(load: Exclude<RecordLoad, { kind: 'page-error' | 'not-found' }>): Promise<ReactNode> {
  if (load.kind === 'unavailable') return <UsageUnavailable />;
  if (load.kind === 'section-error') return UsageSectionError({ error: load.error, title: LOGS_COPY.recordErrorTitle, oneRecord: true });
  return <RecordBody record={load.record} />;
}
