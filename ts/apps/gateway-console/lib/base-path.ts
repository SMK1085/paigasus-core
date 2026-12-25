// SPDX-License-Identifier: Apache-2.0
//
// This image IS the gateway zone (next.config.ts's `basePath: '/gateway'`), so this app's own prefix
// is compiled in, not read from the zone map: it can never be anything else, and
// @paigasus/next-config/runtime already fails closed at first request if the deployment's zone map
// disagrees. Only a genuinely cross-zone base path (`iam`, in ./nav) needs a runtime lookup. This
// mirrors iam-console/lib/nav.ts and departs from spec § 7.1's literal wording (plan D17).
//
// No 'server-only' and no import: ./node-tabs uses it, and that module has no server secret.
export const GATEWAY_BASE_PATH = '/gateway';
