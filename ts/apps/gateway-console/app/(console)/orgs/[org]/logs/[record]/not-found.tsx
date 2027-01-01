// SPDX-License-Identifier: Apache-2.0
//
// The 404 view of a record of an organization (SMA-1163).
import type { Metadata } from 'next';

export const metadata: Metadata = { title: 'Request not found' };

export { default } from '../../../../logs/record-not-found';
