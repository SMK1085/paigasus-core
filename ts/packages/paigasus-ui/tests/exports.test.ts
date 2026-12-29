// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import * as ui from '../src/index';

describe('the public surface', () => {
  it.each([
    'Button',
    'SubmitButton',
    'ConfirmDialog',
    'formatDateTime',
    'formatDate',
    'DateTime',
    'ToastProvider',
    'useToast',
    'useToastAction',
    'SortableTableHead',
    'TableFilter',
    'FILTER_MIN_ROWS',
    'useTableView',
    'PRIMARY_BUTTON_CLASS',
    'SECONDARY_BUTTON_CLASS',
    'BarChart',
  ])('exports %s', (name) => {
    expect(ui).toHaveProperty(name);
  });
});
