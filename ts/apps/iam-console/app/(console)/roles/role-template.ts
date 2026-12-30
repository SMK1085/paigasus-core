// SPDX-License-Identifier: Apache-2.0
//
// The actions of a system role, from the text of its policy template (SMA-1117). This is not a Cedar
// parser. It accepts only the two forms that `template_source` of IAM makes
// (rs/crates/libs/paigasus-iam-core/src/authz/roles.rs). tests/unit/role-template.test.ts holds it to
// that function. Another text gives null, and the page then shows the text itself.
// Client-safe: no `server-only`.

export type RoleActions = { readonly kind: 'all' } | { readonly kind: 'list'; readonly actions: readonly string[] };

const ALL_TEMPLATE = 'permit(principal == ?principal, action, resource in ?resource);';
const LIST_TEMPLATE = /^permit\(principal == \?principal, action in \[([^\]]*)\], resource in \?resource\);$/;
const ACTION_REF = /^Pgs::Iam::Action::"([A-Za-z]+)"$/;

/** null for each text that is not one of the two forms of `template_source` in roles.rs. */
export function parseRoleTemplate(source: string): RoleActions | null {
  if (source === ALL_TEMPLATE) return { kind: 'all' };
  // The match is on the complete text: `$` with no `m` flag is the end of the string.
  const list = LIST_TEMPLATE.exec(source)?.[1];
  if (list === undefined) return null;
  const actions: string[] = [];
  for (const ref of list.split(', ')) {
    const name = ACTION_REF.exec(ref)?.[1];
    if (name === undefined) return null;
    actions.push(name);
  }
  return { kind: 'list', actions };
}
