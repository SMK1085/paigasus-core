// SPDX-License-Identifier: Apache-2.0
//
// The file name and the save step of the decision trace export (SMA-802 spec § 5.9). Pure helpers
// except `saveBlob`, which touches the DOM. A browser has no other way to save a Blob than an
// `<a download>`.

/** Shown for the AuthzDenied code `insufficient-permissions` only. Any other 403 shows the gateway message. */
export const FORBIDDEN_MESSAGE = 'You do not have permission to export the decision trace of this org.';

/** '2026-11-01T00:00:00Z' -> '20261101T000000Z'. A fraction of a second is dropped. */
export function utcStamp(rfc3339: string): string {
  return rfc3339.replace(/\.\d+/, '').replace(/[-:]/g, '');
}

export function traceFileName(org: string, since: string, until: string): string {
  return `decision-trace-${org}-${utcStamp(since)}-${utcStamp(until)}.trace`;
}

/** A `datetime-local` value is a UTC time here: '2026-11-01T00:00' -> '2026-11-01T00:00:00Z'. */
export function fromUtcInput(value: string): string {
  return /T\d{2}:\d{2}$/.test(value) ? `${value}:00Z` : `${value}Z`;
}

/** How long the object URL stays valid after the click. Safari can cancel a download that loses its URL at once. */
export const REVOKE_DELAY_MS = 1000;

/** Saves the Blob as a file through an `<a download>` and releases the object URL after a delay. */
export function saveBlob(blob: Blob, fileName: string): void {
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement('a');
  anchor.href = url;
  anchor.download = fileName;
  anchor.style.display = 'none';
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
  setTimeout(() => URL.revokeObjectURL(url), REVOKE_DELAY_MS);
}
