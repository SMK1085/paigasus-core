// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { expectNoAxeViolations } from './axe';
import { PageHeader } from '../src/components/page-header';

const SLOTS = ['page-header-badge', 'page-header-meta', 'page-header-actions'];

describe('PageHeader', () => {
  it('shows the title as the one h1 in a header element', () => {
    render(<PageHeader title="Acme" data-testid="header" className="extra" />);
    expect(screen.getByRole('heading', { level: 1, name: 'Acme' })).toHaveClass('text-2xl', 'leading-tight', 'font-semibold', 'break-words');
    expect(screen.getAllByRole('heading', { level: 1 })).toHaveLength(1);
    const header = screen.getByTestId('header');
    expect(header.tagName).toBe('HEADER');
    expect(header).toHaveAttribute('data-slot', 'page-header');
    expect(header).toHaveClass('extra');
  });

  it('renders the badge, the meta line and the actions', () => {
    render(<PageHeader title="Acme" badge={<span>Active</span>} meta="Created today" actions={<button type="button">Edit</button>} />);
    expect(screen.getByText('Active')).toBeInTheDocument();
    expect(screen.getByText('Created today')).toHaveClass('text-muted-foreground', 'text-sm');
    expect(screen.getByRole('button', { name: 'Edit' })).toBeInTheDocument();
  });

  it.each([
    ['omitted', {}],
    ['false or null', { badge: false, meta: null, actions: false }],
    ['an empty string or an empty array', { badge: '', meta: '', actions: [] }],
  ])('renders no empty wrapper when the slots are %s', (_case, slots) => {
    const { container } = render(<PageHeader title="Acme" {...slots} />);
    for (const slot of SLOTS) expect(container.querySelector(`[data-slot="${slot}"]`)).toBeNull();
  });

  it('has no axe violations', async () => {
    render(<PageHeader title="Acme" badge={<span>Active</span>} meta="Created today" actions={<button type="button">Edit</button>} />);
    await expectNoAxeViolations();
  });
});
