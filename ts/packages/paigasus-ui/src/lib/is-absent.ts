// SPDX-License-Identifier: Apache-2.0
import type { ReactNode } from 'react';

/**
 * True for a node that draws nothing, so a `condition && <x />` slot leaves no wrapper. It covers the
 * empty string (`name && <x />`) and the empty array (an empty mapped list). It does not look inside
 * a non-empty array.
 */
export function isAbsent(node: ReactNode): boolean {
  return node === undefined || node === null || typeof node === 'boolean' || node === '' || (Array.isArray(node) && node.length === 0);
}
