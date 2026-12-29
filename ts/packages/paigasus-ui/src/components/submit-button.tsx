// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ReactElement } from 'react';
import { useFormStatus } from 'react-dom';
import { Button, type ButtonProps } from './button';

export type SubmitButtonProps = Omit<ButtonProps, 'type'>;

/** Default variant 'primary'. It is pending when the prop is set or when the action of its form runs. */
export function SubmitButton({ variant = 'primary', pending = false, ...props }: SubmitButtonProps): ReactElement {
  const status = useFormStatus();
  return <Button {...props} type="submit" variant={variant} pending={pending || status.pending} />;
}
