// SPDX-License-Identifier: Apache-2.0
//
// The guard-free `./iam/types` entry (SMA-630 spec § 4.5, D8; SMA-636 spec § 5.7). This file
// carries NO `import '../server-guard'` and must not gain one: an app's client code and its
// Playwright support files import this entry, and `tests/server-guard.test.ts` lists './iam/types'
// in UNGUARDED_ENTRIES and asserts that the guard is absent.
//
// An app cannot import @paigasus/proto (the eslint boundary `paigasus/boundaries/apps` bans it,
// type imports included). Without these names a screen receives `status: 2` and cannot write the
// name. It is the same trade `./errors/types` makes for ErrorReason: small frozen enum objects in a
// client bundle. ApiKeyStatus serves the gateway zone's key list and its e2e world (SMA-636).
// PrincipalKind serves the gateway zone's "Model access for people" filter and its e2e world (SMA-676).
// InvitationState and InvitationFailure serve the Invited section of the Members page (SMA-930).
// ToolGrantLevel, ToolGrantNameState and ToolGrantEnforcement serve the tool grants screens (SMA-917).
// ModelProvider and ModelState serve the Models page and its e2e world (SMA-1019).
// ModelApiSupport serves the supported OpenAI API of a model on that page and in that world (SMA-1030).
export {
  ApiKeyStatus,
  InvitationFailure,
  InvitationState,
  ModelApiSupport,
  ModelProvider,
  ModelState,
  NodeStatus,
  PrincipalKind,
  ToolGrantEnforcement,
  ToolGrantLevel,
  ToolGrantNameState,
} from '@paigasus/proto/iam';
