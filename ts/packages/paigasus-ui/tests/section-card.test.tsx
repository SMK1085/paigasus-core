// SPDX-License-Identifier: Apache-2.0
import { render, screen, within } from '@testing-library/react';
import type { ReactElement } from 'react';
import { describe, expect, it } from 'vitest';
import { expectNoAxeViolations } from './axe';
import { SectionCard } from '../src/components/section-card';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../src/components/table';

function SampleTable(): ReactElement {
  return (
    <Table>
      <TableHeader>
        <TableRow>
          <TableHead>Name</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        <TableRow>
          <TableCell>Alice</TableCell>
        </TableRow>
      </TableBody>
    </Table>
  );
}

describe('SectionCard', () => {
  it('is a region named by its level 2 heading', () => {
    render(<SectionCard title="Members">Body</SectionCard>);
    const region = screen.getByRole('region', { name: 'Members' });
    expect(within(region).getByRole('heading', { level: 2, name: 'Members' })).toBeInTheDocument();
    expect(within(region).getByText('Body')).toBeInTheDocument();
  });

  it('gives each card its own title id', () => {
    render(
      <>
        <SectionCard title="Members">a</SectionCard>
        <SectionCard title="Teams">b</SectionCard>
      </>,
    );
    expect(screen.getByRole('region', { name: 'Members' })).toHaveTextContent('a');
    expect(screen.getByRole('region', { name: 'Teams' })).toHaveTextContent('b');
  });

  it('renders the description, the actions and the footer', () => {
    render(
      <SectionCard title="Members" description="People with access" actions={<button type="button">Add</button>} footer={<span>Page 1</span>}>
        Body
      </SectionCard>,
    );
    expect(screen.getByText('People with access')).toHaveClass('text-muted-foreground');
    expect(screen.getByRole('button', { name: 'Add' })).toBeInTheDocument();
    expect(screen.getByText('Page 1')).toBeInTheDocument();
  });

  it('gives the text column a basis, so a long description does not push the actions down', () => {
    const { container } = render(
      <SectionCard title="Members" description="People with access" actions={<button type="button">Add</button>}>
        Body
      </SectionCard>,
    );
    expect(screen.getByRole('heading', { level: 2 }).parentElement).toHaveClass('min-w-0', 'flex-1', 'basis-60');
    expect(container.querySelector('[data-slot="section-card-actions"]')).toHaveClass('shrink-0', 'max-w-full');
  });

  it.each([
    ['omitted', {}],
    ['false or null', { description: null, actions: false, footer: false }],
    ['an empty string or an empty array', { description: '', actions: [], footer: '' }],
  ])('renders no empty wrapper when the slots are %s', (_case, slots) => {
    const { container } = render(
      <SectionCard title="Members" {...slots}>
        Body
      </SectionCard>,
    );
    for (const slot of ['card-description', 'section-card-actions', 'card-footer']) {
      expect(container.querySelector(`[data-slot="${slot}"]`)).toBeNull();
    }
  });

  it('puts id, className and data-testid on the root', () => {
    render(
      <SectionCard title="Members" id="members" className="extra" data-testid="card">
        Body
      </SectionCard>,
    );
    const root = screen.getByTestId('card');
    expect(root).toBe(screen.getByRole('region', { name: 'Members' }));
    expect(root).toHaveAttribute('id', 'members');
    expect(root).toHaveClass('extra', 'bg-card');
  });

  it('can shrink, and leaves the horizontal scroll to the table', () => {
    render(
      <SectionCard title="Members">
        <SampleTable />
      </SectionCard>,
    );
    const table = within(screen.getByRole('region', { name: 'Members' })).getByRole('table');
    const content = table.closest('[data-slot="card-content"]');
    expect(content).toHaveClass('min-w-0');
    expect(content).not.toHaveClass('overflow-x-auto');
    expect(screen.getByRole('region', { name: 'Members' })).toHaveClass('min-w-0');
  });

  it('has no axe violations', async () => {
    render(
      <SectionCard title="Members" actions={<button type="button">Add</button>}>
        <SampleTable />
      </SectionCard>,
    );
    await expectNoAxeViolations();
  });
});
