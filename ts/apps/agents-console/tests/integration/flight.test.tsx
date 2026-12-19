// SPDX-License-Identifier: Apache-2.0
//
// The helper `flightOf`: controls that it finds a secret where a page may hide it. A walk that misses a
// Map, a Set or an element in a prop proves nothing about a page.
import { useState, type ReactElement, type ReactNode } from 'react';
import { describe, expect, it } from 'vitest';
import { flightOf } from './operator-support';

const SECRET = 'SECRET-FLIGHT-4711';

// The props are for the walk to read. The element has no use for them.
function Box({ value, slot }: { readonly value?: unknown; readonly slot?: ReactElement }): ReactElement {
  return <div data-has-value={value !== undefined} data-has-slot={slot !== undefined} />;
}

describe('flightOf', () => {
  it('finds a secret in a plain prop', async () => {
    expect((await flightOf(<Box value={{ a: [SECRET] }} />)).text).toContain(SECRET);
  });

  it('finds a secret in a Map prop, as a key and as a value', async () => {
    expect((await flightOf(<Box value={new Map([['k', SECRET]])} />)).text).toContain(SECRET);
    expect((await flightOf(<Box value={new Map([[SECRET, 'v']])} />)).text).toContain(SECRET);
  });

  it('finds a secret in a Set prop and in a Map inside an object', async () => {
    expect((await flightOf(<Box value={new Set([SECRET])} />)).text).toContain(SECRET);
    expect((await flightOf(<Box value={{ labels: new Map([['p', SECRET]]) }} />)).text).toContain(SECRET);
  });

  it('walks an element that sits in a prop, not in the children', async () => {
    expect((await flightOf(<Box slot={<span>{SECRET}</span>} />)).text).toContain(SECRET);
    expect((await flightOf(<Box value={{ nested: [<b key="x">{SECRET}</b>] }} />)).text).toContain(SECRET);
  });

  it('counts a whole proto message in a Map or a Set', async () => {
    const message = { $typeName: 'paigasus.agents.v1.OperatedInbox' };
    expect((await flightOf(<Box value={new Map([['k', message]])} />)).protoMessages).toBe(1);
    expect((await flightOf(<Box value={new Set([message])} />)).protoMessages).toBe(1);
  });

  it('reads the children of a client component that uses a hook, and still records its props', async () => {
    function Client({ value }: { readonly value: string; readonly children?: ReactNode }): ReactElement {
      const [state] = useState(value);
      void state;
      return <div />;
    }
    const flight = await flightOf(
      <Client value={SECRET}>
        <i>child</i>
      </Client>,
    );
    expect(flight.text).toContain(SECRET);
    expect(flight.text).toContain('child');
  });

  it('throws an error that is not a hook error', async () => {
    function Broken(): ReactElement {
      throw new Error('a real defect');
    }
    await expect(flightOf(<Broken />)).rejects.toThrow('a real defect');
  });
});
