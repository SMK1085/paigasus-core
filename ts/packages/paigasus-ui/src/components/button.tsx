// SPDX-License-Identifier: Apache-2.0
import type { ComponentPropsWithRef, ReactElement } from 'react';
import { cn } from '../lib/cn';

export type ButtonVariant = 'primary' | 'secondary' | 'danger';

export type ButtonProps = ComponentPropsWithRef<'button'> & {
  /** Default 'secondary'. */
  readonly variant?: ButtonVariant;
  /** The action runs: the button is disabled, has aria-busy and shows a spinner. */
  readonly pending?: boolean;
};

const BASE_CLASS =
  'rounded-pgs inline-flex items-center justify-center gap-2 self-start px-3 py-1.5 text-sm font-medium transition-colors focus-visible:ring-ring focus-visible:ring-1 focus-visible:outline-hidden disabled:opacity-50 aria-disabled:opacity-50';

const VARIANT_CLASS: Record<ButtonVariant, string> = {
  primary: 'bg-primary text-primary-foreground hover:bg-primary/90',
  secondary: 'border-input border hover:bg-muted',
  danger: 'bg-destructive text-destructive-foreground hover:bg-destructive/90',
};

/** The default type is "button": a `<button>` with no type submits its form. */
export function Button({ variant = 'secondary', pending = false, type = 'button', disabled = false, className, children, ...props }: ButtonProps): ReactElement {
  return (
    <button {...props} type={type} disabled={disabled || pending} aria-busy={pending ? true : undefined} className={cn(BASE_CLASS, VARIANT_CLASS[variant], className)}>
      {pending ? <span aria-hidden="true" className="size-3.5 animate-spin rounded-full border-2 border-current border-t-transparent motion-reduce:animate-none" /> : null}
      {children}
    </button>
  );
}
