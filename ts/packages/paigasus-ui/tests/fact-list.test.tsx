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
});
