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

  it('takes the direction of the title from its text', () => {
    render(<PageHeader title="שלום" />);
    expect(screen.getByRole('heading', { level: 1 })).toHaveAttribute('dir', 'auto');
  });

  it('lets a long unbroken title shrink and break', () => {
    render(<PageHeader title="Acme" data-testid="header" />);
    const title = screen.getByRole('heading', { level: 1, name: 'Acme' });
    expect(title).toHaveClass('min-w-0', 'break-words');
    const header = screen.getByTestId('header');
    for (let element = title.parentElement; element !== null && header.contains(element); element = element.parentElement) {
      expect(element).toHaveClass('min-w-0');
    }
  });

  it('gives the text column a basis, so long meta does not push the actions down', () => {
    const { container } = render(<PageHeader title="Acme" meta="Created today" actions={<button type="button">Edit</button>} />);
    expect(screen.getByRole('heading', { level: 1 }).parentElement?.parentElement).toHaveClass('min-w-0', 'flex-1', 'basis-60');
    expect(container.querySelector('[data-slot="page-header-actions"]')).toHaveClass('shrink-0', 'max-w-full');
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
