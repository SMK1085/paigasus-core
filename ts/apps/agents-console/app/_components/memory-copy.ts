// SPDX-License-Identifier: Apache-2.0
//
// The fixed texts of the memory editor (SMA-799 PR 3, Task 8). No text comes from the agent host.
// Task 9 adds the texts of each failure.
import { EDITOR_MAX_BYTES } from './memory-model';

export const MEMORY_COPY = {
  newFile: 'New file',
  pathLabel: 'Path',
  pathNote: 'An administrator can see this path. Do not put private data in it.',
  pathRules: 'The path starts with /. It has at most 8 parts and 256 bytes. Each part has at most 64 bytes of A-Z a-z 0-9 . _ - and does not start with a dot.',
  textLabel: 'Text of the file',
  save: 'Save',
  saving: 'Saving…',
  close: 'Close',
  loading: 'The file is loading.',
  runActive: 'A run of this agent is active. If it writes this file, it starts again and can repeat its tool calls.',
  archived: 'This agent is archived. You cannot change its memory.',
  leavePage: 'If you open another tab of this page, a text that is not saved is lost.',
  confirmDiscard: 'Your text is not saved. Do you want to leave it?',
  overLimit: 'The text is too long. Remove text to save the file.',
  carriageReturn: 'This file contains CR line ends. The editor would change them, so it only shows the file.',
  tooLarge: `This file is larger than ${String(EDITOR_MAX_BYTES)} bytes. The editor only shows the file.`,
  saved: 'The file is saved.',
  savedUnopened: 'The file is saved. Open it again to edit it.',
  changedAgain: 'Your text was saved. Then the file changed again. Open it again to see the newer text.',
  notSaved: 'The file was not saved, or the result is not known. Your text is still here.',
  openFailed: 'The file could not be opened. Try again later.',
  listFailed: 'The file list could not be read again. Load the page again to see it.',
  open: 'Open',
} as const;

export function sizeLine(used: number, limit: number): string {
  return `${String(used)} of ${String(limit)} bytes`;
}
