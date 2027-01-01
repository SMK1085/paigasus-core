// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { FactItem, FactList } from '../src';

describe('FactList', () => {
  it('is one description list with a term and a value for each item', () => {
    const { container } = render(
      <FactList>
        <FactItem label="Provider">openai</FactItem>
        <FactItem label="Endpoint">chat_completions</FactItem>
      </FactList>,
    );
    expect(container.querySelectorAll('dl')).toHaveLength(1);
    expect(screen.getAllByRole('term').map((term) => term.textContent)).toEqual(['Provider', 'Endpoint']);
    expect(screen.getAllByRole('definition').map((value) => value.textContent)).toEqual(['openai', 'chat_completions']);
  });

  it('has one fixed label column for each list, wraps a longer label and stacks in a narrow window', () => {
    render(
      <>
        <FactList>
          <FactItem label="Time">a</FactItem>
        </FactList>
        <FactList>
          <FactItem label="Cache write price, for 1 million tokens">b</FactItem>
        </FactList>
      </>,
    );
    // jsdom computes no layout, so the classes are the contract. A `max-content` column gives each list its own width.
    for (const value of screen.getAllByRole('definition')) {
      expect(value.parentElement?.className).toContain('grid-cols-1');
      expect(value.parentElement?.className).toContain('sm:grid-cols-[16rem_minmax(0,1fr)]');
    }
    for (const term of screen.getAllByRole('term')) expect(term.className).toContain('wrap-break-word');
  });
});
