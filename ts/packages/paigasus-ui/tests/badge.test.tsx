// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { expectNoAxeViolations } from './axe';
import { Badge } from '../src/components/badge';

describe('Badge', () => {
  it('renders its text', () => {
    render(<Badge>Admin</Badge>);
    expect(screen.getByText('Admin')).toBeInTheDocument();
  });

  it('sets data-tone, neutral by default', () => {
    const { rerender } = render(<Badge>Admin</Badge>);
    expect(screen.getByText('Admin')).toHaveAttribute('data-tone', 'neutral');
    rerender(<Badge tone="warning">Admin</Badge>);
    expect(screen.getByText('Admin')).toHaveAttribute('data-tone', 'warning');
  });

  it('has no axe violations', async () => {
    render(<Badge tone="warning">Admin</Badge>);
    await expectNoAxeViolations();
  });
});
