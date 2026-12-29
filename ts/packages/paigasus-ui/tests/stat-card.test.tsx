// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import type { ReactElement } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { expectNoAxeViolations } from './axe';
import { StatCard, StatGrid } from '../src/components/stat-card';
import { LinkProvider, type LinkProps } from '../src/nav/link';

describe('StatCard', () => {
  it('shows the label and the value, and no link without an href', () => {
    render(<StatCard label="Members" value="12" data-testid="stat" />);
    expect(screen.getByTestId('stat')).toHaveTextContent(/Members.*12/);
    expect(screen.getByText('Members')).toBeInTheDocument();
    expect(screen.getByText('12')).toBeInTheDocument();
    expect(screen.queryByRole('link')).toBeNull();
    expect(screen.queryByRole('heading')).toBeNull();
  });

  it('is one link over the whole card with an href', () => {
    render(<StatCard label="Teams" value="50+" href="/iam/orgs/x/teams" />);
    const link = screen.getByRole('link', { name: /Teams.*50\+/ });
    expect(link).toHaveAttribute('href', '/iam/orgs/x/teams');
    expect(link).toHaveClass('focus-visible:ring-1', 'focus-visible:ring-ring', 'hover:bg-muted/50');
    expect(screen.getAllByRole('link')).toHaveLength(1);
  });

  it('keeps the order label, value, note', () => {
    render(<StatCard label="Teams" value="3" note="in your organization" href="/x" />);
    expect(screen.getByRole('link')).toHaveTextContent(/^Teams 3 in your organization$/);
  });

  it('says "No value" and hides the dash when the value is null', () => {
    render(<StatCard label="Members" value={null} note="No access" href="/x" />);
    const link = screen.getByRole('link');
    expect(link).toHaveAccessibleName(/Members.*No value.*No access/);
    expect(screen.getByText('–')).toHaveAttribute('aria-hidden', 'true');
    expect(screen.getByText('No value')).toHaveClass('sr-only');
  });

  it('turns prefetching off on the provided Link component', () => {
    const seen = vi.fn<(prefetch: boolean | undefined) => void>();
    function StubLink({ href, className, children, prefetch }: LinkProps): ReactElement {
      seen(prefetch);
      return (
        <a href={href} className={className} data-stub="">
          {children}
        </a>
      );
    }
    render(
      <LinkProvider link={StubLink}>
        <StatCard label="Teams" value="3" href="/x" />
      </LinkProvider>,
    );
    expect(screen.getByRole('link')).toHaveAttribute('data-stub');
    expect(seen).toHaveBeenLastCalledWith(false);
  });
});

describe('StatGrid', () => {
  it('renders its children in four columns on a wide screen', () => {
    render(
      <StatGrid className="extra">
        <span>child</span>
      </StatGrid>,
    );
    const grid = screen.getByText('child').parentElement;
    expect(grid).toHaveClass('grid', 'grid-cols-1', 'gap-4', 'sm:grid-cols-2', 'lg:grid-cols-4', 'extra');
  });

  it('has no axe violations', async () => {
    render(
      <StatGrid>
        <StatCard label="Members" value="12" />
        <StatCard label="Teams" value="50+" href="/iam/orgs/x/teams" />
        <StatCard label="Roles" value={null} note="No access" href="/iam/orgs/x/roles" />
      </StatGrid>,
    );
    await expectNoAxeViolations();
  });
});
