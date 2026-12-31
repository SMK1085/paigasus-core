// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import * as ui from '../src/index';

describe('the public surface', () => {
  it.each(['Button', 'SubmitButton', 'ConfirmDialog', 'formatDateTime', 'formatDate', 'DateTime', 'ToastProvider', 'useToast', 'useToastAction', 'PRIMARY_BUTTON_CLASS', 'SECONDARY_BUTTON_CLASS'])(
    'exports %s',
    (name) => {
      expect(ui).toHaveProperty(name);
    },
  );

  it.each(['SortableTableHead', 'TableFilter', 'FILTER_MIN_ROWS', 'useTableView'])('does not export %s', (name) => {
    expect(ui).not.toHaveProperty(name);
  });
});
