// SPDX-License-Identifier: Apache-2.0
//
// The two navigations of the Accept form. A module of its own, so that a jsdom test can mock it:
// `window.location` cannot be replaced there.
export const browserLocation = {
  assign(href: string): void {
    window.location.assign(href);
  },
  reload(): void {
    window.location.reload();
  },
};
