// SPDX-License-Identifier: Apache-2.0
//
// The fixed texts of the memory editor (SMA-799 PR 3, Task 8). No text comes from the agent host.
// Each failure, each rule and each limit has its own text. The draft stays in every failure.
import { EDITOR_MAX_BYTES, type Problem } from './memory-model';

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
  leaveTitle: 'Leave without saving?',
  discard: 'Discard text',
  keepEditing: 'Keep editing',
  filterFiles: 'Filter files',
  noMatch: 'Nothing matches this filter.',
  overLimit: 'The text is too long. Remove text to save the file.',
  carriageReturn: 'This file contains CR line ends. The editor would change them, so it only shows the file.',
  tooLarge: `This file is larger than ${String(EDITOR_MAX_BYTES)} bytes. The editor only shows the file.`,
  saved: 'The file is saved.',
  savedUnopened: 'The file is saved. Open it from the list to edit it.',
  savedUnread: 'The file is saved. The page could not read it again. Load the file to see it.',
  deletedTextKept: 'The file is deleted. Your text that you typed after that is not saved. It is a new file now.',
  waitsForWrite: 'The page waits for the first request to end.',
  changedAgain: 'Your text was saved. Then the file changed again. Load the newer text to see it.',
  savedEqual: 'Your text is saved.',
  unchanged: 'When the page read the file, the file did not contain the text that you sent. The text in the editor did not change.',
  deleted: 'The file is deleted.',
  /** For an answer that comes after the user left that file. `file` is the isolated path. */
  deletedNamed: (file: string): string => `The file ${file} is deleted.`,
  deleteNotDone: 'The file was not deleted. It is still there.',
  loadNewer: 'Load the newer text',
  loadFile: 'Load the file',
  keepMine: 'Keep my text',
  useNewer: 'Use the newer text',
  compareTitle: 'The newer text',
  compareNone: 'The file does not exist.',
  compareHintBoth: 'Your text is in the editor. "Keep my text" keeps it and takes the newer version as the base. "Use the newer text" replaces your text. Neither one saves.',
  compareHintKeepOnly: 'Your text is in the editor. "Keep my text" makes it a new file. Nothing is saved yet.',
  compareHintUseOnly: 'This file cannot be edited here. "Use the newer text" shows the newer text. Nothing is saved.',
  compareHintNone: 'This file cannot be edited here, and it does not exist. Close the editor.',
  newerViewOnly: 'This text cannot be edited here. "Use the newer text" shows it as view only.',
  signIn: 'Sign in again',
  delete: 'Delete',
  deleting: 'Deleting…',
  deleteTitle: 'Delete this file?',
  deleteConfirm: 'Delete the file',
  deleteCancel: 'Cancel',
  deleteBody: 'The file is deleted for good. The agent cannot read it again.',
  deleteDirty: 'Your text that is not saved is lost.',
  deleteRunActive: 'A run of this agent is active. A delete can make it start again, and it can repeat its tool calls.',
  listFailed: 'The file list could not be read again. Load the page again to see it.',
  open: 'Open',
} as const;

export function sizeLine(used: number, limit: number): string {
  return `${String(used)} of ${String(limit)} bytes`;
}

const STILL_HERE = 'Your text is still here.';
const SIGN_IN_SAVE = 'Your session ended. Your text is still here. Sign in again in a new tab, then save.';

const RULE_TEXT: Readonly<Record<string, string>> = {
  'path-invalid': 'The path is not valid. Your text is not saved. Change the path.',
  'path-is-directory': 'Other files are under this path, so it cannot be a file. Your text is not saved. Choose another path.',
  'path-under-file': 'A part of this path is a file, so no file can be under it. Your text is not saved. Choose another path.',
  'content-nul': 'The text has a NUL character. The host does not accept it. Your text is not saved. Remove the character.',
};

const LIMIT_TEXT: Readonly<Record<string, string>> = {
  'file-bytes': 'The text is larger than the limit of the host for one file. Your text is not saved. Remove text.',
  'store-bytes': 'The memory of this agent has no space for these bytes. Your text is not saved. Make the text smaller, or delete a file.',
  'store-files': 'The memory of this agent holds the largest number of files. Your text is not saved. Delete a file, or save to a file that exists.',
};

/**
 * The fixed text of a failure. `op` and `kind` select it. The text says only what is known: a lost write
 * is never "not saved", and a refused write is never "result not known".
 */
export function problemText(problem: Problem): string {
  const del = problem.op === 'delete';
  // A read after a save says nothing about the save: the save has its own text, and it may be true or not.
  if (problem.op === 'compare' && problem.kind !== 'session-ended') return readProblemText(problem);
  switch (problem.kind) {
    case 'conflict':
      if (del) return 'The file changed or does not exist any more. The file was not deleted by this action.';
      return problem.detail === 'create' ? 'A file with this path exists now. Your text is not saved.' : 'The file changed after you opened it. Your text is not saved.';
    case 'unknown-result':
      return 'The result is not known. Load the file to see its state.';
    case 'session-ended':
      if (del) return 'Your session ended. The file was not deleted. Sign in again in a new tab, then delete the file again.';
      if (problem.op === 'open') return 'Your session ended. Sign in again in a new tab, then open the file again.';
      if (problem.op === 'compare') return 'Your session ended. Your text is still here. Sign in again in a new tab, then load the file again.';
      return SIGN_IN_SAVE;
    case 'not-found':
      if (problem.op === 'open') return 'The file does not exist any more. Look at the file list.';
      return del ? 'The file or the inbox was not found. The file was not deleted.' : `The file or the inbox was not found. Your text is not saved. ${STILL_HERE}`;
    case 'archived':
      return del ? 'This agent is archived. The file was not deleted.' : `This agent is archived. Your text is not saved. ${STILL_HERE}`;
    case 'forbidden':
      if (problem.op === 'open') return 'You may not read this file.';
      return del ? 'You may not change this file. The file was not deleted.' : `You may not change this file. Your text is not saved. ${STILL_HERE}`;
    case 'invalid':
      if (problem.op === 'open') return 'The path is not valid.';
      return (problem.detail === null ? undefined : RULE_TEXT[problem.detail]) ?? `The host does not accept this path or this text. Your text is not saved. ${STILL_HERE}`;
    case 'limit':
      return (problem.detail === null ? undefined : LIMIT_TEXT[problem.detail]) ?? `A limit of the host stopped the save. Your text is not saved. ${STILL_HERE}`;
    case 'unavailable':
      if (problem.op === 'open') return 'The file could not be opened. Try again later.';
      return del ? 'The agent host is not available. The file was not deleted.' : `The agent host is not available. Your text is not saved. ${STILL_HERE}`;
  }
}

/** The text of a refused read that follows a save, a conflict or a lost answer. */
function readProblemText(problem: Problem): string {
  switch (problem.kind) {
    case 'forbidden':
      return `You may not read this file. ${STILL_HERE}`;
    case 'not-found':
      return `The file or the inbox was not found. ${STILL_HERE}`;
    case 'unavailable':
      return `The file could not be read. The agent host is not available. ${STILL_HERE} Try again later.`;
    default:
      return `The file could not be read. ${STILL_HERE}`;
  }
}

/** The failure has a sign-in link. */
export function needsSignIn(problem: Problem | null): boolean {
  return problem !== null && problem.kind === 'session-ended';
}
