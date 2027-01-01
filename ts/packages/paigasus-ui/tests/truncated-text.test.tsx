// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// A long text of one line, cut with an ellipsis (SMA-1162).
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { TruncatedText } from '../src/index';

afterEach(cleanup);

describe('TruncatedText', () => {
  it('keeps the whole text in the page and in the title, isolated from the text around it', () => {
    const text = 'a-model/'.repeat(16);
    render(<TruncatedText text={text} />);
    const element = screen.getByText(text);
    expect(element.tagName).toBe('BDI');
    expect(element).toHaveAttribute('title', text);
    expect(element).toHaveClass('truncate', 'max-w-64');
  });

  it('takes another width', () => {
    render(<TruncatedText text="Team" className="max-w-48" />);
    expect(screen.getByText('Team')).toHaveClass('max-w-48');
    expect(screen.getByText('Team')).not.toHaveClass('max-w-64');
  });
});
