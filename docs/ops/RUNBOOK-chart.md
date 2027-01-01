# Chart RUNBOOK — `charts/paigasus` (SMA-513)

Operator reference for the Paigasus Helm chart. It installs the IAM console, the AI Gateway
console, the agents console (off by default, § 12) and the IAM backend behind one ingress origin. The design is in
`docs/superpowers/specs/2026-09-19-sma-513-multi-zone-ingress-helm-design.md` and its two
addenda. `charts/paigasus/README.md` holds the developer detail.

## 1. Values reference

| Key                                                    | Required                                  | Meaning                                                                                                                                                                                                                                                                                                                                                                                               |
| ------------------------------------------------------ | ----------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `zones.<id>.enabled`                                   | —                                         | Turns a zone on or off. It controls six projections together (§ 4)                                                                                                                                                                                                                                                                                                                                    |
| `zones.<id>.basePath`                                  | —                                         | The zone's path prefix. It must start with `/`, must not end with `/`, and must be unique                                                                                                                                                                                                                                                                                                             |
| `zones.<id>.console.image.{repository,tag}`            | —                                         | The console image. `tag` is pinned to the published console version (for example `0.4.0`). An empty `tag` falls back to the chart `appVersion`. That is a released version of every image, but it can be older than the pinned tags. It is the fallback tag, not the deployed version                                                                                                                 |
| `zones.<id>.console.replicas`                          | —                                         | Console replicas (default 2)                                                                                                                                                                                                                                                                                                                                                                          |
| `zones.iam.backend.image.{repository,tag}`             | —                                         | The IAM image. `tag` is pinned to the published IAM version, like the console tags                                                                                                                                                                                                                                                                                                                    |
| `zones.iam.backend.apiKeysPepperSecret`                | yes                                       | A Secret with key `pepper`: base64 of at least 32 bytes                                                                                                                                                                                                                                                                                                                                               |
| `zones.iam.backend.apiKeysSecretVersion`               | no                                        | Change it after you rotate the pepper Secret, so the IAM pod restarts. A rotation also ends every open invite link                                                                                                                                                                                                                                                                                    |
| `zones.iam.backend.bootstrapAdmins`                    | no                                        | A list of `{issuer, subject}`. IAM grants `platform_admin` at Root to each identity after its first login. Default `[]`: no user can do anything (§ 9)                                                                                                                                                                                                                                                |
| `zones.iam.backend.extraEnv`                           | no                                        | More env entries (Kubernetes `EnvVar`) for the IAM container, for example `RUST_LOG`. Default `[]` (§ 9)                                                                                                                                                                                                                                                                                              |
| `zones.iam.backend.dpop.enabled`                       | no                                        | Default `false`. `true`: IAM checks the DPoP proof that the gateway sends (SMA-700). Turn it on in IAM first. Then set `GATEWAY_DPOP__ENABLED=true` on the gateway (§ 6)                                                                                                                                                                                                                              |
| `zones.iam.backend.dpop.forwardedBaseUrls`             | when `dpop.enabled` is true               | The public URLs at which clients reach the gateway. Add any path prefix that a proxy removes. Use `https`, or `http` on `localhost`, `127.x.x.x` or `[::1]`. No query, fragment or user info (§ 6)                                                                                                                                                                                                    |
| `zones.iam.backend.grpcTls.existingSecret`             | no                                        | A Secret with the keys `tls.crt` and `tls.key`. IAM then serves TLS on its gRPC port, and every console uses `https`. Empty: plain text. Read § 13 before you set it                                                                                                                                                                                                                                  |
| `zones.iam.backend.grpcTls.caBundle.existingConfigMap` | no                                        | A ConfigMap with the CA of that certificate, for the consoles and the agent host (§ 13). Set this or `existingSecret`, not both                                                                                                                                                                                                                                                                       |
| `zones.iam.backend.grpcTls.caBundle.existingSecret`    | no                                        | The same, from a Secret. It can be the certificate Secret, but only for a CA that does not change (§ 13)                                                                                                                                                                                                                                                                                              |
| `zones.iam.backend.grpcTls.caBundle.key`               | no                                        | The key in that ConfigMap or Secret (default `ca.crt`)                                                                                                                                                                                                                                                                                                                                                |
| `zones.iam.backend.grpcTls.caBundle.version`           | no                                        | Change it after the CA changes, so every console and the agent host restart                                                                                                                                                                                                                                                                                                                           |
| `agentHost.grpcTls.*`                                  | no                                        | The same five values for the gRPC port of the agent host (SMA-1064). The clients are gateway-console and agents-console. Read § 14 before you set them                                                                                                                                                                                                                                                |
| `zones.gateway.backend.url`                            | when `gateway` is on                      | The base URL of an existing gateway backend. The chart does not deploy it                                                                                                                                                                                                                                                                                                                             |
| `zones.gateway.backend.grpcUrl`                        | no                                        | The gRPC listener of that gateway, as `http://host:port` or `https://host:port`. The gateway console then shows the usage pages (§ 15). Empty: no usage pages                                                                                                                                                                                                                                         |
| `zones.gateway.backend.grpcTls.caBundle.*`             | no                                        | `existingConfigMap` or `existingSecret`, `key` (default `ca.crt`) and `version`: the private CA of that listener. The same meaning as for IAM (§ 15)                                                                                                                                                                                                                                                  |
| `zones.agents.*`                                       | no                                        | The agents console. Off by default. It has no backend key to set: the agent host serves it. Read § 12 before you turn it on                                                                                                                                                                                                                                                                           |
| `ingress.enabled`                                      | no                                        | Default `true`. `false`: the chart renders no Ingress. Then set `httpRoute.enabled`, or route the traffic yourself (§ 11). It must be a boolean                                                                                                                                                                                                                                                       |
| `ingress.host`                                         | yes, also when `ingress.enabled` is false | The one public host. `PAIGASUS_PUBLIC_ORIGIN` is `https://<host>`. A bare host name: no scheme, no path, no port                                                                                                                                                                                                                                                                                      |
| `ingress.className`                                    | no                                        | The IngressClass of your controller. Ignored when `ingress.enabled` is false                                                                                                                                                                                                                                                                                                                          |
| `ingress.tlsSecretName`                                | when `ingress.enabled` is true            | The TLS Secret for `ingress.host`. The ingress must end TLS                                                                                                                                                                                                                                                                                                                                           |
| `ingress.annotations`                                  | no                                        | Extra annotations. Do not add a rewrite annotation (§ 3). Ignored when `ingress.enabled` is false                                                                                                                                                                                                                                                                                                     |
| `httpRoute.enabled`                                    | no                                        | Default `false`. `true`: the chart renders one Gateway API HTTPRoute for each enabled zone (§ 11). Independent of `ingress.enabled`. It must be a boolean. `ingress.host` must then be lowercase                                                                                                                                                                                                      |
| `httpRoute.parentRefs`                                 | when `httpRoute.enabled` is true          | A non-empty list of Gateway API `ParentReference` objects, rendered as written. Each entry needs a `name`, and a `sectionName` or `port` that selects the HTTPS listener                                                                                                                                                                                                                              |
| `httpRoute.timeouts`                                   | no                                        | `request` and `backendRequest` (durations such as `30s`, `10m`, `1h`) for the rule of every enabled zone. Default `{}` (§ 11, "Route timeouts")                                                                                                                                                                                                                                                       |
| `httpRoute.annotations`                                | no                                        | Annotations on each HTTPRoute, for example for external-dns. String values only. Default `{}`                                                                                                                                                                                                                                                                                                         |
| `zones.<id>.console.httpRouteTimeouts`                 | no                                        | The same shape as `httpRoute.timeouts`, for one zone. A key here wins. The default of the gateway zone and the agents zone is `request: 10m`                                                                                                                                                                                                                                                          |
| `oidc.issuer`                                          | yes                                       | The IdP issuer URL. It must be `https`                                                                                                                                                                                                                                                                                                                                                                |
| `oidc.clientId`                                        | yes                                       | The console's OIDC client. By default IAM also uses it as the access-token audience. Then an ID token passes IAM's audience check, and the chart shows a warning (§ 6)                                                                                                                                                                                                                                |
| `oidc.audience`                                        | no                                        | The access-token audience IAM accepts. Default: `oidc.clientId`. Recommended: a dedicated API audience. Follow the migration order in § 6                                                                                                                                                                                                                                                             |
| `oidc.acknowledgeClientIdAudience`                     | no                                        | Set it to the value of `oidc.clientId` to remove the audience warning (§ 6). It does not change what IAM accepts                                                                                                                                                                                                                                                                                      |
| `oidc.idTokenMarkerClaims`                             | no                                        | Claim names that the IdP puts into its ID token and never into its access token. IAM refuses a token that carries one of them. Default `[]`: no such check. Zitadel: `["at_hash", "azp"]` (§ 6)                                                                                                                                                                                                       |
| `oidc.accessTokenRequiredClaims`                       | no                                        | Claim names that the IdP puts into every access token and into no ID token. IAM refuses a token that does not carry one of them. Default `[]`: no such check. Zitadel: `["jti"]`. The check fails closed (§ 6)                                                                                                                                                                                        |
| `oidc.assumeEmailVerified`                             | no                                        | **Deprecated (SMA-974).** Default `false`. It has no effect since IAM `0.8.0`. IAM logs one `warn` line at boot when it is `true`, and a later release removes it. It must be `true` or `false`, not a string (§ 6)                                                                                                                                                                                   |
| `oidc.scopes`                                          | no                                        | The scopes that every console requests. Empty: `openid profile email offline_access`. The list must contain `openid`, or the render fails. Keep `offline_access`, except on Keycloak when you want SSO (§ 6, "Keycloak: online tokens and session length"). Without it, Entra ID, Auth0 and Okta issue no refresh token. When set, the consoles also send it on each refresh. Entra ID needs it (§ 6) |
| `oidc.authorizationAudience`                           | no                                        | The `audience` parameter that every console sends in the authorization request. Empty: no `audience` parameter. It must equal `oidc.audience`, or the render fails. Auth0 needs it (§ 6)                                                                                                                                                                                                              |
| `oidc.existingSecret`                                  | yes                                       | A Secret with keys `oidc-client-secret` and `session-redis-url`                                                                                                                                                                                                                                                                                                                                       |
| `oidc.secretVersion`                                   | no                                        | Change it after the Secret changes, so the console pods restart                                                                                                                                                                                                                                                                                                                                       |
| `oidc.caBundle.existingConfigMap`                      | no                                        | A ConfigMap with the PEM root certificates of a private IdP CA (§ 7)                                                                                                                                                                                                                                                                                                                                  |
| `oidc.caBundle.key`                                    | no                                        | The key in that ConfigMap (default `ca.crt`)                                                                                                                                                                                                                                                                                                                                                          |
| `oidc.caBundle.version`                                | no                                        | Change it after the ConfigMap changes, so every console and IAM restart                                                                                                                                                                                                                                                                                                                               |
| `postgres.existingSecret`                              | yes                                       | A Secret with key `database-url`: the complete Postgres DSN                                                                                                                                                                                                                                                                                                                                           |
| `postgres.secretVersion`                               | no                                        | Change it after the Secret changes, so the IAM pod restarts                                                                                                                                                                                                                                                                                                                                           |
| `agentHost.*`                                          | no                                        | Deploys the agent host. It is off by default and it is not a zone. See `docs/ops/RUNBOOK-agent-host.md` section 6 and `charts/paigasus/README.md` ("The agent host")                                                                                                                                                                                                                                  |

## 2. Refused combinations

`paigasus.validate` in `templates/_helpers.tpl` stops the render with its own message. It
calls the refusals in `templates/_iam-backend.tpl`, `templates/_iam-grpc-tls.tpl` and
`templates/_agent-host.tpl`. Two more files hold refusals: the two `oidc.authorizationAudience` items
are in `templates/_audience.tpl`, and the `httpRoute` items are in `templates/_httproute.tpl` (`paigasus.validateHttpRoute`, which
`paigasus.validate` calls). `templates/console-env-configmap.yaml` calls the `_audience.tpl`
checks, and that file renders on every install. The chart refuses:

- no enabled zone;
- the `gateway` zone without the `iam` zone;
- the `agents` zone without the `iam` zone, without `agentHost.enabled`, or without
  `agentHost.grpcPort` (§ 12);
- a zone id that is not a known service slug;
- a `basePath` that is empty, has no leading `/`, ends with `/`, or is used by two zones;
- an empty value for each required key in § 1;
- `ingress.enabled` set to a value that is not a boolean (a quoted `"false"` is a string);
- `ingress.host` with a scheme, a path or a port;
- `zones.iam.backend.deploy: false` (an external IAM is not supported);
- `zones.gateway.backend.deploy: true` (the chart cannot run the gateway backend);
- `zones.<id>.backend.url` empty when the chart does not deploy that backend (not for `agents`);
- `oidc.caBundle.existingConfigMap` set with an empty `oidc.caBundle.key`;
- `oidc.scopes` set without the scope `openid` (`openidx` does not count);
- `oidc.authorizationAudience` set with leading or trailing whitespace;
- `oidc.authorizationAudience` set while `oidc.audience` is empty, or set to a value that does not
  equal `oidc.audience`;
- a `zones.iam.backend.bootstrapAdmins` value that is not a list, or an entry that is not a map;
- a bootstrap admin with an empty or missing `issuer` or `subject`, or with a value that is not a
  string (quote a subject of digits only);
- a bootstrap admin `issuer` that is not `https`, or that is not equal to `oidc.issuer` (§ 9);
- a `zones.iam.backend.extraEnv` value that is not a list, an entry without a string `name`, or
  two entries with one name;
- an `extraEnv` name that the chart sets itself, or a name that starts with such a name and `__`
  (§ 9);
- `zones.iam.backend.grpcTls` or its `caBundle` that is not a map, or that has a key other than the
  ones in § 1. This covers only the keys **inside** `grpcTls`. A misspelt block name, for example
  `grpcTLS`, is ignored: the render is then plain text, with no message (§ 13 has a check for it);
- a `grpcTls` or `caBundle` value that is not a string. Only `caBundle.version` can also be a number;
- `grpcTls.caBundle` with `existingConfigMap` and `existingSecret` both set, or with one of them set
  while `grpcTls.existingSecret` is empty;
- `grpcTls.caBundle.key` that is empty while a source is set, that is `tls.key` (every console would
  mount the private key of IAM), or that is not a valid key name of a Secret;
- the `extraEnv` names `IAM_GRPC_TLS`, `IAM_GRPC_TLS__CERT_PATH` and `IAM_GRPC_TLS__KEY_PATH`, in any
  letter case;
- an agent host whose `[iam]` section does not fit `grpcTls` (refusal R11). When `iam.grpc_addr` names
  the IAM Service of this chart: no `https://`, `https://` while `grpcTls.existingSecret` is empty,
  another port than `zones.iam.backend.grpcPort`, `mode = "loopback_insecure"`, or no `ca_cert_path`
  while `caBundle` names a source. For every address: a `ca_cert_path` under
  `/etc/paigasus/iam-grpc-ca` that is not the file that `caBundle` mounts;
- `httpRoute` that is not a map, or `httpRoute.enabled` that is not a boolean;
- a bad `agentHost` block (refusals R0 to R14): see `charts/paigasus/README.md` ("The agent host") and
  `docs/ops/RUNBOOK-agent-host.md` section 6;
- with `httpRoute.enabled: true`: an absent, null, empty or non-list `httpRoute.parentRefs`; a
  parentRef without a string `name`; a parentRef with neither `sectionName` nor `port`; an
  `ingress.host` with an upper-case letter;
- with `httpRoute.enabled: true`: `httpRoute.annotations` that is not a map, or a value that is
  not a string;
- with `httpRoute.enabled: true`: a timeouts map (`httpRoute.timeouts`, or the
  `httpRouteTimeouts` of an enabled zone) that is not a map, has a key other than `request` and
  `backendRequest`, or has a value that is not a duration; and a merged `backendRequest` longer
  than the merged `request` when `request` is not `0s`;
- with the `gateway` zone on, a `zones.gateway.backend.grpcUrl` that is not a string of the form
  `http://host:port` or `https://host:port` (no user, no path, no space);
- with the `gateway` zone on, a `zones.gateway.backend.grpcTls` with a key other than `caBundle`, or
  a `caBundle` with an unknown key, two sources, a source without an `https` `grpcUrl`, or a `key`
  that is `tls.key` or not a valid key name.

## 3. No rewrite annotation

Do not add a rewrite annotation to the ingress. Each console has its `basePath` compiled in and
serves its full path. A rewrite that removes `/iam` breaks every route in that zone.

## 4. One values block, six projections, and the zone-map upgrade

A zone's `enabled` flag controls six things together. These are its ingress rule, its
`PAIGASUS_ZONES` entry, its `PAIGASUS_SERVICES` entry, `PAIGASUS_IAM_GRPC_URL`, its console
Deployment and Service, and its backend Deployment and Service. So a zone cannot be routed but not
shown, or shown but not routed. This is decision D6.

**The limit of D6.** The chart cannot express "the gateway zone is shown but not routed", or the
reverse. That is on purpose.

**D6 and `ingress.enabled: false` (SMA-695).** With the Ingress off and `httpRoute.enabled: false`,
the chart renders no routing. Your own route then takes the place of the ingress rule, and you keep
it by hand. Change the route in the same change as any `zones.<id>.enabled` edit. A route to a
disabled zone points to a deleted Service. An enabled zone with no route gives a 404 for its link.

**D6 and `httpRoute.enabled: true` (SMA-694).** The chart renders one HTTPRoute for each enabled
zone, so D6 holds. Note the difference from the Ingress: the Ingress is one object, and a zone
change modifies it. A disabled zone's HTTPRoute is a whole object that the change DELETES. Without
Argo CD prune, the old route stays, and the zone stays routed while `PAIGASUS_ZONES` drops it. That
is the state D6 forbids. Enable prune, or delete the route by hand.

**Upgrade order for a zone-map change.** One `helm upgrade` changes the Ingress, the zone-map
ConfigMap and the Deployments at the same time. Helm does not order them. The consoles restart
because the `checksum/zonemap` annotation changes. During the restart:

- When you remove a zone, its ingress rule goes away at once. Old console pods of the other zones
  still show a link to it until their replacements are Ready. That link then gives the
  controller's 404.
- When you add a zone, the new zone can be Ready before the old pods of the other zones show it.

Do not test the result until no old console pod exists. `helm upgrade --wait` waits for the new
pods, not for the old pods to go. The kind job waits for both (`ci/kind/run.sh`, the settle step).

## 5. What restarts what

| You change                                                                  | Restarts                                                             | Why                                                                                                                                                                                |
| --------------------------------------------------------------------------- | -------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| a value that changes a console's zone map or env                            | the consoles                                                         | `checksum/zonemap`, `checksum/console-env`                                                                                                                                         |
| the contents of `oidc.existingSecret`                                       | nothing, until you change `oidc.secretVersion`                       | the chart cannot see the Secret                                                                                                                                                    |
| the contents of `postgres.existingSecret` or the pepper Secret              | nothing, until you change its version value                          | the same                                                                                                                                                                           |
| the contents of the CA ConfigMap                                            | nothing, until you change `oidc.caBundle.version`                    | Node and IAM read the file once, at start                                                                                                                                          |
| the contents of `zones.iam.backend.grpcTls.existingSecret`                  | nothing                                                              | IAM reads the files again every 60 s (§ 13, "Renewal")                                                                                                                             |
| `zones.iam.backend.grpcTls.existingSecret`, from empty to set or back       | the IAM pod and every console. With a `caBundle`, the agent host too | the IAM pod template and `PAIGASUS_IAM_GRPC_URL` change. IAM is not available during the restart, as for `oidc.audience`. The clients get errors until they are changed too (§ 13) |
| `zones.iam.backend.grpcTls.existingSecret`, from one Secret name to another | the IAM pod                                                          | it changes the IAM pod template. When `caBundle.existingSecret` changes too, the consoles and the agent host restart                                                               |
| the contents of the ConfigMap or Secret of `grpcTls.caBundle`               | nothing, until you change `grpcTls.caBundle.version`                 | the clients read the CA once, at start                                                                                                                                             |
| `zones.iam.backend.grpcTls.caBundle.version`                                | every console and the agent host, not IAM                            | `checksum/iam-grpc-ca` (`tests/ca-bundle.sh` rows T5 and T6). An external gateway needs a restart by hand                                                                          |
| the contents of `agentHost.grpcTls.existingSecret`                          | nothing                                                              | the agent host reads the files again every 60 s (§ 14)                                                                                                                             |
| `agentHost.grpcTls.existingSecret`, from empty to set or back               | the agent host and every console                                     | the agent-host pod template and `PAIGASUS_AGENTS_GRPC_URL` change                                                                                                                  |
| `agentHost.grpcTls.caBundle.version`                                        | gateway-console and agents-console                                   | `checksum/agent-host-grpc-ca` (`tests/ca-bundle.sh` row H5)                                                                                                                        |
| `oidc.audience`                                                             | the IAM pod, not the consoles                                        | it changes `IAM_AUTHN__ISSUERS` in the IAM pod template. IAM has one replica and `maxSurge: 0` (`templates/backend-deployment.yaml`). IAM is not available during the restart.     |
| `zones.iam.backend.bootstrapAdmins` or `zones.iam.backend.extraEnv`         | the IAM pod, not the consoles                                        | it changes the env in the IAM pod template (`tests/env.sh` rows B7a and B7b). IAM is not available during the restart, as for `oidc.audience`                                      |
| `zones.iam.backend.dpop`                                                    | the IAM pod, not the consoles                                        | it changes the env in the IAM pod template (`tests/env.sh` row D5). IAM is not available during the restart, as for `oidc.audience`. The restart also clears the DPoP replay store |
| `oidc.acknowledgeClientIdAudience`                                          | nothing                                                              | it changes only the IAM Deployment's `metadata` annotation and the NOTES, not a pod template (`tests/env.sh` row W14)                                                              |
| `oidc.idTokenMarkerClaims`                                                  | the IAM pod, not the consoles                                        | it changes `IAM_AUTHN__ISSUERS` in the IAM pod template (`tests/env.sh` row M6). IAM is not available during the restart, as for `oidc.audience`                                   |
| `oidc.accessTokenRequiredClaims`                                            | the IAM pod, not the consoles                                        | it changes `IAM_AUTHN__ISSUERS` in the IAM pod template (`tests/env.sh` row R6). IAM is not available during the restart, as for `oidc.audience`                                   |
| `oidc.assumeEmailVerified`                                                  | the IAM pod, not the consoles                                        | it changes `IAM_AUTHN__ISSUERS` in the IAM pod template. IAM is not available during the restart, as for `oidc.audience`                                                           |
| `oidc.scopes` or `oidc.authorizationAudience`                               | every console, not IAM                                               | it changes the `console-env` ConfigMap and so `checksum/console-env` (`tests/env.sh` rows O5 and O6)                                                                               |

A change of `oidc.caBundle.version` restarts every pod that mounts the bundle: every console and
IAM. That is expected, as for `oidc.secretVersion`.

## 6. The IdP contract

IAM validates the **access token** that the console sends with each gRPC call. It does not
validate the ID token. The login callback calls `authn.whoAmI` with the access token. A refused
token does NOT stop the login. The console then shows IAM as unusable. So a wrong IdP setup shows
late and unclearly. Check these four items before you install:

1. **Audience.** The access token's `aud` claim must contain the audience that IAM accepts. IAM
   accepts `oidc.audience` when it is set. It accepts `oidc.clientId` when `oidc.audience` is not
   set. The recommended setup is a dedicated API audience. See "The recommended audience setup"
   after this list. The value replaces the client id. It does not add another value next to the
   client id. Before you choose the value, decode a real access token and read its `aud` claim.
   The value helps only when the IdP issues a JWT access token for the console's scopes
   (`oidc.scopes`, default `openid profile email offline_access`; `openid profile email` on
   Keycloak with SSO). The console sends an
   `audience` parameter only when `oidc.authorizationAudience` is set. It never sends a
   `resource` parameter. This value does not work with an opaque token, or a token for a
   different API.
   A wrong or missing audience shows in the IAM log at `info`, with the issuer and the accepted
   audiences (`ci/kind/README.md`, "Where to look first"). The log does not show the token's
   `aud`.
2. **Email.** The access token must carry a valid `email` claim. IAM creates the principal on the
   first login from it. Without a valid claim, IAM refuses the call. On gRPC, IAM answers
   `PermissionDenied` with the reason `provisioning-failed`. On HTTP, IAM answers
   `403 provisioning-failed`. IAM then
   writes a `warn` line that starts with `just-in-time provisioning failed`. The line has the
   fields `defect="missing_email"`, `issuer` and `email_claim`. `email_claim` is `absent` when the
   token has no `email` claim. `email_claim` is `invalid` when the value is not an email address.
   When another user already has the email, the line has `defect="email_conflict"`. IAM does not
   link identities by email. The line does not show the email, the subject or the token. IAM writes
   at most one line for each issuer and defect in 10 seconds. The field `suppressed` gives the
   number of failures since the last line. The counter `iam_jit_provisioning_failures_total`
   counts each refused request. The alert `IamJitProvisioningFailures` fires on it.
   `RUNBOOK-observability.md` §4 gives the operator action for each `defect` value.
3. **Algorithm.** The token must be signed with RS256 or ES256, and its header must carry a `kid`.
   Since SMA-912, IAM verifies tokens with the aws-lc-rs backend of `jsonwebtoken`. This backend
   accepts an RS256 key only from 2048 to 8192 bits. IAM refuses a token from an IdP key outside
   this range with the defect `BadSignature`, the same defect as for a wrong key. Check that the
   RSA signing key of the IdP has at least 2048 bits.
4. **Discovery.** The discovery document's `issuer` must equal `oidc.issuer`, and its `jwks_uri`
   must be `https`.

**IAM refuses a token that is not an access token (SMA-686).** IAM refuses a bearer token that
has one of these markers:

- A `typ` claim of `ID` or `Logout`, in any letter case. Keycloak sets these values on its ID
  token and on its back-channel logout token. Its access token has `typ: Bearer`.
- A header `typ` of `logout+jwt`, or an `events` claim with the back-channel logout event. An IdP
  that supports OpenID Connect Back-Channel Logout sets these on its logout token.

The IAM log shows a refusal at `info`, with the issuer and the matched marker. For each issuer
and each kind of refusal, IAM writes at most one line in 10 seconds. The next line gives the
number of refusals that IAM did not log.

This adds no requirement on the IdP. No Keycloak or Dex access token measured for SMA-686 has
one of these markers. Do not add a mapper that sets `typ` on the access token.

The check does not protect an IdP whose ID token has no `typ` claim. For such an IdP, two
protections are possible. A dedicated API audience works only when the IdP can put a different
audience into the access token than into the ID token. Dex and Zitadel cannot: see "Dex" and
"Zitadel" below. The second protection is `oidc.idTokenMarkerClaims`. It works only for an IdP
whose ID token has a claim that its access token never has.

**IAM refuses a token by a claim name that you configure (SMA-703).** Set
`oidc.idTokenMarkerClaims` to a list of claim names. IAM then refuses a token that carries one of
these claims, with any value except `null`. The default is `[]`, and IAM then does no such check.

- Use a name only when the IdP puts it into its ID token and never into its access token. If the
  access token also has the claim, IAM refuses every token of the IdP. Dex puts `at_hash` and
  `nonce` into its access token. Keycloak puts `azp` into its access token.
- Before you set the value, decode one access token for each grant type in use. No access token
  can have a configured claim. Decode one ID token. It must have the claims.
- At start, IAM writes one `info` line with the issuer and the configured names. This line, and
  the refusal line below, show only when the log level includes `info`. `RUST_LOG` sets the level.
  When the level includes `info` and the line is not in the IAM log, IAM does not use the setting.
  A wrong key in a raw `iam.toml` gives no other sign. When the level hides `info`, a missing line
  proves nothing.
- The IAM log shows a refusal at `info`, with the issuer and the marker `claim <name>`, for
  example `claim at_hash`. The line does not show the claim value. The rate limit above applies.
- The chart refuses a name that is empty, a name with a character outside printable ASCII, a
  space, `"` or `\`, the names `iss`, `sub`, `aud` and `exp`, and a name that occurs two times.
- A change of the value restarts IAM (§ 5).
- To remove the setting, set it to `[]` in a values file, or use
  `--set-json 'oidc.idTokenMarkerClaims=[]'`. With `helm upgrade --reuse-values`, deleting the
  key from a values file does not remove the old list: Helm gives the old value back. Do not use
  `--set oidc.idTokenMarkerClaims={}`: Helm makes it a list with one empty name, and the chart
  refuses it.

**IAM refuses a token that does not carry a claim that you configure (SMA-731).** Set
`oidc.accessTokenRequiredClaims` to a list of claim names. IAM then refuses a token that does
not carry one of these claims, or carries it with the value `null`. The default is `[]`, and IAM
then does no such check. The marker claims above refuse a token that has an ID-token claim. This
setting refuses a token that does not have an access-token claim. Use both when your IdP has
such claims.

- Use a name only when the IdP puts it into every access token and into no ID token. Before you
  set the value, decode one access token for each grant type in use. Each access token must have
  the claim. Decode one ID token. It must not have the claim.
- The check fails closed. If the IdP stops putting the claim into its access token, for example
  after an IdP upgrade, IAM refuses every request of that issuer with a `401` and the reason
  `invalid-token`. The IAM log then has this line at `info` level:
  "refused a bearer token: it does not carry a claim that the issuer configuration requires".
  The line has the issuer and the marker `missing claim <name>`, for example
  `missing claim jti`. It does not show a claim value. What the console shows a user in this
  case is not measured.
- The rate limit above applies. Every `NotAnAccessToken` refusal of the issuer shares one
  rate-limit key. These refusals are an ID token, a logout token, a marker claim and a missing
  required claim. So one line can stand for many refusals, and a line about a marker claim can
  hide a line about a missing claim for 10 seconds. If the IAM log level hides `info`, the line
  does not show.
- To recover from a fail-closed refusal, remove the value (see the last item). Then decode the
  new tokens before you set a new name.
- At start, IAM writes one `info` line with the issuer and the configured names. When the log
  level includes `info` and the line is not in the IAM log, IAM does not use the setting.
- The chart refuses the same names as for `oidc.idTokenMarkerClaims`: an empty name, a name with
  a character outside printable ASCII, a space, `"` or `\`, the names `iss`, `sub`, `aud` and
  `exp`, and a name that occurs two times. It also refuses a name that is in both lists, because
  IAM would then refuse every token of the issuer. Names compare exactly: `jti` and `JTI` are
  two names.
- A change of the value restarts IAM (§ 5).
- To remove the setting, set it to `[]` in a values file, or use
  `--set-json 'oidc.accessTokenRequiredClaims=[]'`. With `helm upgrade --reuse-values`, deleting
  the key from a values file does not remove the old list. Do not use
  `--set oidc.accessTokenRequiredClaims={}`: Helm makes it a list with one empty name, and the
  chart refuses it.

**An admin invites a person with an invite link (SMA-974).** An admin can invite a person by
email at an organization, a team or a project. A team admin or a project admin can invite at the
node of that admin. IAM makes a link token and shows it one time, in the answer of
`CreateInvitation` and `RenewInvitationLink`. The token has 43 characters.

IAM stores only an HMAC hash of the token. The hash uses the pepper of the API keys and the
prefix `invitation-link:`. The console builds the link `<console origin>/iam/invite/<token>`. The
admin sends the link on a channel of their choice. IAM sends no email. IAM makes no account at
the IdP.

**A rotation of the API-key pepper ends every open invite link.** After a rotation, each open
link returns `invitation-invalid`. The admins must use "Make new link" for each open invite.

- **A renew.** `RenewInvitationLink` sets a new expiry, 14 days from the renew. It makes a new
  token, and the old link stops working.
- **Who can accept.** Only a signed-in human user of an OIDC issuer can use `PreviewInvitation`
  and `AcceptInvitation`. A service account or an API key gets `forbidden`. IAM refuses a disabled
  user during authentication (`principal-inactive`).
- **The email rule.** IAM compares the stored invite email with the `email` claim of the access
  token, in ASCII lower case. If the token has no `email` claim, IAM uses the stored email of the
  user. A different email returns `invitation-email-mismatch`.
- **The `email_verified` claim.** A claim with the value `false`, or any value that is not `true`,
  returns `invitation-email-not-verified`. An absent claim is accepted.
- **The organization.** A person who is not a member of the organization needs an inviter with
  `AttachMembership` on that organization. If the inviter does not have it, accept returns
  `invitation-org-membership-required`. The invite stays. The person asks an org admin.

**The residual risk of the email rule.** Some IdPs allow self-registration without email
verification and send no `email_verified` claim. With such an IdP, a person who has the link can
register the invited email and accept. With no `email` claim, the stored email of the user
decides.

To close the risk, make the IdP send `email_verified`. Make the IdP verify an email at
registration. The Zitadel steps are in § 6, "Zitadel". The link is a secret until a person uses
it. Send it only to the invited person.

**The first login never applies an invite.** The IAM settings `accept_invitations` and
`assume_email_verified` still parse, but they have no effect. IAM writes one `warn` line at boot
for each one that is set. The chart value `oidc.assumeEmailVerified` also has no effect. The chart
still renders it, and IAM ignores it. A later release removes all three.

Remove the chart value from your values file when you can. An invite from IAM `0.7.0` has no
link. The admin renews it to get a link, or makes a new one.

**An issuer with JIT off.** A person with no user row cannot log in. So that person cannot
open the accept page. The accept call does not make a user. The chart configures one issuer, and
JIT is on for it.

**The ingress access log holds the token.** A request to `/iam/invite/<token>` puts the token in
the path. The login redirect does not put the token in the login URL: the proxy keeps the target in
the short `__Host-pgs_rt` cookie. A login that an older console started can still use
`/iam/auth/login?returnTo=…`, and that URL holds the token in its query. So do the "Try again" link of a
503 page of the callback and the gateway "Sign in again" link. Restrict who can read the
ingress access log. Check that the console, your proxy and your log pipeline do not log request
paths under `/invite/`.

**Do these steps in this order.**

1. Upgrade every IAM replica to `0.8.0` or later. During a rolling update an old replica can
   still apply an invite at a first login, as in `0.7.0`.
2. Upgrade the console after IAM. The console shows the invite controls and the accept page
   only when IAM reports the capability `iam.invitation.links`. An older IAM does not report it.
   Then the console hides them.
3. Send no link before every IAM replica runs `0.8.0`.

IAM always reports `iam.invitations` and `iam.invitation.links`. The first one does not depend
on an issuer.

**IAM refuses a sender-constrained token (SMA-690).** IAM refuses an access token that has one
of these markers:

- A `cnf` claim with any value except `null`. A DPoP-bound token (RFC 9449) and an mTLS-bound
  token (RFC 8705) have this claim.
- A `typ` claim of `DPoP`, in any letter case. Keycloak sets this value on a DPoP-bound access
  token.

IAM cannot check the binding of such a token. So it does not accept the token as a bearer token.

Keycloak binds an access token when the client sends a `DPoP` header to the token endpoint. The
client needs no DPoP setting for this. A bound login stays bound when the client refreshes the
token. **With DPoP off (the default),** a client that calls Paigasus must not send a `DPoP` header
to the token endpoint. A client that got a bound token must log in again without one. **With DPoP
on (SMA-700, below),** a bound token works on the protected routes of the gateway. The client
uses the `DPoP` scheme and a proof. The `Bearer` scheme still refuses a bound token. The API of
IAM never accepts the `DPoP` scheme.

With DPoP off, do not set the Keycloak client attribute `dpop.bound.access.tokens` on a client
that calls Paigasus. A Keycloak client policy can also require DPoP. With DPoP off, do not use
such a policy for this client (not measured).

The console does not send a `DPoP` header. The SDKs do not get tokens. They send the token that
you give them. With DPoP off, do not turn on DPoP in your own OIDC library. With DPoP on, make
a new proof for each attempt (see "A new proof for each attempt" below).

The IAM log shows the refusal at `info`: "it is bound to a key, and IAM cannot check the
binding". The line gives the issuer and the marker `cnf` or `typ DPoP`. The same rate limit
applies as for the refusal of a token that is not an access token.

**DPoP on the gateway path (SMA-700).** IAM and the gateway can accept a DPoP-bound token
(RFC 9449) on the protected routes of the gateway: `POST /v1/chat/completions` and
`GET /v1/service-info`. The client sends `Authorization: DPoP <token>` and one `DPoP` header with
a proof for the request. The gateway sends the proof, the method and the path to IAM. IAM checks
the proof, then the identity.

To turn it on:

1. Set `zones.iam.backend.dpop.enabled: true` and `zones.iam.backend.dpop.forwardedBaseUrls`. List
   each public URL at which clients reach the gateway. Add any path prefix that a proxy removes.
   Example: a client calls `https://api.example.com/llm/v1/chat/completions`. The proxy removes
   `/llm`. Then the entry is `https://api.example.com/llm`. TLS must end in front of the
   gateway. A wrong entry makes IAM refuse DPoP requests. It does not make IAM accept a wrong
   request.
2. Wait until the IAM pod runs with the new values. Then set `GATEWAY_DPOP__ENABLED=true` on the
   gateway. With the other order, IAM refuses the DPoP context while it is off.

The chart is stricter than IAM for these URLs. The chart refuses these:

- An `xn--` host.
- An IPv6 literal, except `[::1]`.
- A `$`.
- A port outside 1 to 65535.
- An IPv4 address with an invalid octet.
- A host with a numeric or hexadecimal last label.

Use a plain DNS name or a valid IPv4 address.

Rules for clients and operators:

- **The identity must exist.** A DPoP-only client cannot make its own identity, because the API
  of IAM refuses the `DPoP` scheme. Link the identity (ADR-0024). Or let the user log in to a
  console once with the same subject.
- **A new proof for each attempt.** Make the proof in a hook that runs for each attempt. An SDK
  retry that sends the same headers again is refused as a replay (401 `invalid-dpop-proof`).
- **The quota.** An entry lives up to 2 × `iat_window_secs` (120 s with the defaults). With the
  defaults, one key can make about 8 proofs a second, and one user about 16. A client over its
  quota gets 429 `rate-limited` with `Retry-After`. To change a quota, set its name in
  `extraEnv`. The chart has no value for these four names:

  - `IAM_AUTHN__DPOP__PER_KEY_QUOTA`
  - `IAM_AUTHN__DPOP__PER_SUBJECT_QUOTA`
  - `IAM_AUTHN__DPOP__IAT_WINDOW_SECS`
  - `IAM_AUTHN__DPOP__REPLAY_CAPACITY`

- **A full replay store.** When the store holds `replay_capacity` entries, IAM answers DPoP
  requests with `Unavailable` (gateway 503) until entries expire. The IAM log shows the `warn`
  line "the DPoP replay store is full" with the entry count. Raise
  `IAM_AUTHN__DPOP__REPLAY_CAPACITY` in `extraEnv`. The chart sets no IAM memory limit. The
  default capacity is 200 000 entries. Measured memory at that capacity:

  | Shape of the entries                                       | Bytes per entry | Memory |
  | ---------------------------------------------------------- | --------------- | ------ |
  | 1000 keys, 500 subjects                                    | 178             | 34 MiB |
  | A distinct key, 500 subjects                               | 253             | 48 MiB |
  | A distinct key and subject for each entry (the worst case) | 328             | 62 MiB |

  Use the worst case (328 bytes for each entry) to size the memory of the IAM pod.

- **Restarts.** A restart clears the store. A proof that the client used before the restart can
  be used again until it expires. With the defaults this is up to 120 s after the restart.
- **The challenge.** With gateway DPoP on, every 401 of the gateway carries one
  `WWW-Authenticate: DPoP` line. The gateway uses no server nonce.
- **The log.** IAM logs each refused proof at `info`: "refused a DPoP proof". The line gives the
  issuer and a defect name. The same rate limit applies as for the other refusal lines. The line
  never shows the proof, the token or the path.

By default the console requests the scopes `openid profile email offline_access`. Set
`oidc.scopes` to request a different list. The list must contain `openid`. Keep `offline_access`,
except on Keycloak when you want SSO (see "Keycloak: online tokens and session length" below).

Without it, Entra ID, Auth0 and Okta issue no refresh token. Every user must log in again when the
access token expires. Keycloak issues a refresh token also without it. When `oidc.scopes` is set,
the console also sends the list as the `scope` of each refresh request. When it is empty, a
refresh request has no `scope`, as before SMA-692.

**Set `oidc.scopes` only when your IdP needs it.** This applies to any IdP, not only Entra ID
(see "Entra ID moving to a new scope list" below). Keycloak with SSO also needs it (see Keycloak
example 1). RFC 6749 § 6 lets an authorization server refuse a refresh `scope` that is not a
subset of the originally granted scope. So a refresh with this list can fail on an IdP that
enforces that rule. The user is then signed out at each access-token expiry, not only at the next
login. After you set or change `oidc.scopes`, read the `oauthError` field of the
`session.refresh_failed` log line to check for this. The Keycloak list `openid profile email` is
the list that the console requested, so it is not wider than the granted scope. Keycloak 26.7
accepts it on a refresh (SMA-682 spec § 13, row M3).

**The recommended audience setup (SMA-691).** An OIDC ID token has the client id as its `aud`.
So when the IAM audience equals `oidc.clientId`, an ID token passes IAM's audience check. This is
the default.

Give the API its own audience, for example `api://paigasus`. Put it into the access token's
`aud`. Do not put it into the ID token's `aud`. Then set `oidc.audience` to it.

**Migration order.** A set `oidc.audience` replaces the client id. IAM then refuses every live
access token whose `aud` holds only the client id. IAM also restarts with a gap, because it has
one replica and `maxSurge: 0` (§ 5). Do the steps in this order:

1. In the IdP, add the API audience to the access token, next to the client id. Do not add it to
   the ID token.
2. Wait for one access-token lifetime. Then every live access token has the new audience.
3. Set `oidc.audience` to the API audience and upgrade. IAM restarts and then accepts only the
   API audience.
4. Optional: remove the client id from the access token's `aud`.

If you do step 3 before step 1, IAM refuses the token of every console session. An IdP change
that replaces `aud`, and does not add to it, has the same result.

**Migration for Auth0 and Entra ID (SMA-692).** Step 1 above adds a second audience next to the
client id. Auth0 has no equal step: an Auth0 access token has one API audience. The chart also
refuses `oidc.authorizationAudience` unless it equals `oidc.audience`, so IAM and the consoles
change in one upgrade. The real cases:

- **Auth0 with a tenant Default Audience D, moving to `oidc.authorizationAudience` = D.** The
  tokens do not change. Nothing breaks.
- **Auth0 moving from no API (or from D) to a new API A.** This is a hard cut. A session that
  logged in before the upgrade keeps a token for the old audience, and an Auth0 refresh keeps
  that audience. IAM refuses those tokens. Every user must log in again. IAM and the consoles
  restart at different times.
- **Entra ID moving to a new scope list.** The refresh of an old session can fail, because the
  refresh now sends the new `oidc.scopes`. The error code is not measured. Entra ID reports many
  conditions as `invalid_grant`, which deletes the session. It reports others as
  `invalid_scope`, which ends the session when the access token expires. In both cases the user
  must log in again. The console log line `session.refresh_failed` shows `reason: rejected` for
  `invalid_grant`, and the code in the field `oauthError` for the other codes.
- **Mixed pods.** During the rollout, old and new console pods share one session store. For a
  short time, a pod with the other scope list can refresh a session.

**The warning.** The chart shows a warning when both of these conditions are true:

- The IAM audience equals `oidc.clientId`. The IAM audience is `oidc.audience`, or
  `oidc.clientId` when `oidc.audience` is empty.
- `oidc.acknowledgeClientIdAudience` does not equal `oidc.clientId`.

The warning has two forms:

- `helm install` and `helm upgrade` print it in the release NOTES. Flux's helm-controller also
  stores the NOTES in the release. The first line is `WARNING (SMA-691): the IAM audience equals
oidc.clientId, so an ID token passes IAM's audience check.`
- The IAM backend Deployment gets the annotation `paigasus.io/iam-audience-warning` in its
  `metadata`. A tool that renders with `helm template`, for example Argo CD, does not show NOTES.
  Read the annotation there. The annotation is not on the pod template, so it does not restart a
  pod.

The warning does not stop an install or an upgrade. It does not change what IAM accepts. A GitOps
sync does not fail because of it.

**The acknowledgement.** If your IdP cannot give the API its own audience, set
`oidc.acknowledgeClientIdAudience` to the value of `oidc.clientId`. The warning then does not
show. The acknowledgement does not change what IAM accepts. IAM still accepts an ID token as a
bearer token, except a Keycloak ID token (SMA-686) or a token with a claim named in
`oidc.idTokenMarkerClaims` (SMA-703).

- The value must equal the client id exactly, with the same letter case. `true` does not work.
- When you change `oidc.clientId`, the warning shows again.
- Quote the value in a values file. An unquoted large number can change to an exponent form
  (`1e+06`), and the warning then continues to show.

**No warning does not mean a safe setup.** Any `oidc.audience` that differs from the client id
removes the warning. If the IdP also puts that audience into the ID token, the ID token still
passes IAM's audience check, and nothing warns. Decode a real ID token. Its `aud` must not
contain the value of `oidc.audience`.

**Per IdP. Not measured.** These lines state what each IdP offers. This chart did not measure
them. The Zitadel item is measured, except where it says otherwise. The `jti` sentence of the
Keycloak item is measured.

- **Keycloak.** Add an "Audience" protocol mapper to the console client, or to a client scope of
  that client. Set "Included Custom Audience" to the API audience. Set "Add to access token" on
  and "Add to ID token" off. The mapper adds a value to `aud`. It does not replace `aud`. Keycloak
  example 2 below shows the mapper. IAM also refuses a Keycloak ID token by its `typ` claim
  (SMA-686). `oidc.accessTokenRequiredClaims: ["jti"]` does not help for Keycloak. Measured on
  Keycloak 26.4 (SMA-731): the ID token and the access token both have `jti`, for the password
  grant, the refresh grant and a DPoP-bound access token. So the `typ` check stays the Keycloak
  defence.
- **Okta.** Use a custom authorization server whose audience is the API identifier. See the Okta
  example below.
- **Auth0.** Auth0 issues an access token for an API only when the authorization request has the
  `audience` parameter, or when the tenant has a "Default Audience".
  - Create an API. Its identifier is the audience. Enable "Allow Offline Access" on the API, or
    the console gets no refresh token.
  - Set `oidc.audience` and `oidc.authorizationAudience` to that identifier. Quote both values in
    a values file.
  - IAM needs `email` in the access token (item 2). Auth0 does not put it into an API access
    token by default. Add it with a post-login Action. Not measured.
  - The console does not send `audience` on a refresh. Auth0 keeps the original audience on a
    refresh.
  - Alternative: the tenant "Default Audience". It applies to every application of the tenant.
    With it, `oidc.authorizationAudience` can stay empty.
- **Entra ID.** An access token for an API needs a scope of that API.
  - Register a SEPARATE app registration for the API. Do not expose the API on the console's own
    registration. The v2 `aud` would then be the console's client id. That setup is the one the
    warning above is about.
  - Set its `accessTokenAcceptedVersion` to 2. IAM refuses a v1.0 access token: its `iss`
    (`https://sts.windows.net/<tenant>/`) is not the v2 issuer of the discovery document. v1.0 is
    not supported.
  - Expose one scope. Give the console's registration the delegated permission. Give consent.
  - Set `oidc.scopes` to `openid profile email offline_access` plus exactly one scope of that API,
    for example `api://paigasus-api/access`. One request can hold scopes of only one resource.
  - Set `oidc.audience` to the API registration's application (client) id, a GUID. A v2 access
    token has that value as its `aud`.
  - Add `email` as an optional claim of the access token. Not measured.
  - Before the switch, decode a real access token and check its `aud`, `iss` and `email`.
- **Dex.** Dex gives the ID token and the access token the same `aud`. No audience setting helps.
  Set `oidc.acknowledgeClientIdAudience` to remove the warning. IAM still accepts a Dex ID token
  as a bearer token.
  - `oidc.idTokenMarkerClaims: ["c_hash"]` refuses a Dex ID token from the code flow only.
  - A refreshed Dex ID token has no claim that the access token does not also have.
  - So SMA-686 residual R1 stays open for Dex (SMA-686 § 2).
  - `oidc.accessTokenRequiredClaims` is not measured for Dex.
- **Zitadel. Measured, Zitadel v4.15.3 with Login v1, 2026-10-02 (SMA-703). The Docker measurement
  used a public PKCE web app. One decoded session from the reference install, a confidential web
  app (HTTP Basic client authentication, Login v2), showed the same split: `at_hash` and `azp` on
  the ID token, neither on the access token (SMA-703 issue, 2026-09-26).**
  - In the human flow, the ID token and the access token have the same `aud`. In the machine flow
    (client credentials), the ID token `aud` contains the access token `aud`. Both tokens have
    `client_id`. No `urn:zitadel:iam:org:project:id:<id>:aud` scope puts an audience into the
    access token only. So `oidc.audience` alone does not refuse a Zitadel ID token.
  - Set the access token type to JWT on the app, and on each machine user. IAM cannot validate
    an opaque access token. An app that you make without a token type gets the opaque type
    (inferred, not measured).
  - IAM needs `email` in the access token (item 2). Zitadel v4.15 does not put it there, also with
    the scope `email`. Add it with a Zitadel Action. Never send the ID token instead. Used on the
    reference install (SMA-703 issue, 2026-09-26):
    - Make a v1 Action with the name `addEmailClaim`. Zitadel calls the function whose name is
      equal to the Action name.
    - Bind it to the flow "Complement Token" and the trigger "Pre access token creation". Set the
      timeout to 10 s. Set "allowed to fail" to off.
    - Use this script:

      ```js
      function addEmailClaim(ctx, api) {
        var user = ctx.v1.getUser();
        if (user.human === undefined || !user.human.email) {
          return;
        }
        // human.email is the Go type domain.EmailAddress. goja gives a named Go type
        // to JavaScript as an object, not as a primitive string, so convert it.
        api.v1.claims.setClaim("email", String(user.human.email));
      }
      ```

    - The call to `String(...)` is necessary for the reason in the comment.
    - A machine user has no `email`. The Action adds nothing to a machine token.
    - **For the invite link (SMA-974): send `email_verified` too.** Add one more `setClaim` call
      to the Action, with the verified state of the user email. Then IAM refuses a token with
      `email_verified` set to `false`. Without the claim, IAM accepts the token (see "The residual
      risk of the email rule" above). This is a change of the Zitadel instance, not of the chart.
    - **Set `EMAIL_VERIFICATION=true` in Zitadel Login V2.** Then a person cannot register with an
      email that the person has not verified.
  - Set `oidc.idTokenMarkerClaims: ["at_hash", "azp"]`. Every measured Zitadel ID token has both
    claims. No measured Zitadel access token has one of them.
  - Also set `oidc.accessTokenRequiredClaims: ["jti"]`. Measured with Login v1: code flow, refresh
    grant, client-credentials grant (SMA-731). Every measured Zitadel access token has `jti`, and
    no measured Zitadel ID token has it. The two settings work together. The marker claims refuse
    a token that has an ID-token claim. The required claim refuses a token that does not have an
    access-token claim. If a future Zitadel version drops `at_hash` and `azp` from its ID token,
    the required claim still refuses the ID token. If it drops `jti` from its access token, the
    Zitadel login still completes, but IAM refuses every access token of this issuer with a 401,
    and the IAM log shows `missing claim jti`. Then remove the value, and check the new token
    shapes before you set a new name.
  - The audience. Option 1, for an install with machine clients: set `oidc.audience` to the
    project id. Each machine client must request the scope
    `urn:zitadel:iam:org:project:id:<project id>:aud`. Without this scope, a machine token has
    only its own client id as `aud` (measured with scope `openid` only), and IAM refuses it with the
    reason `AudienceMismatch`. Option 2, for an
    install with the console only: keep the client id as the audience, and set
    `oidc.acknowledgeClientIdAudience`.
  - Before the switch: decode one access token for each grant type in use (authorization code,
    refresh token, client credentials, and the JWT-profile grant). The JWT-profile grant is a
    usual Zitadel machine flow, and it is not measured. No access token can have `at_hash` or
    `azp`, and each access token must have `jti`. Decode one ID token. It must have `at_hash` and
    `azp`, and it must not have `jti`. This check stays required. The paigasus console is
    a confidential client. The reference install gave one confidential sample only. One sample is
    not proof for every install.
  - After the switch: send an ID token to IAM. Expect a `401` and the IAM log line with
    `claim at_hash`.
  - A change of the value restarts IAM (§ 5).
  - After each Zitadel upgrade, decode the tokens again. If a new version puts `azp` or `at_hash`
    into the access token, IAM refuses every token, and the log line names the claim. If a new
    version removes both claims from the ID token, `oidc.accessTokenRequiredClaims: ["jti"]` still
    refuses the ID token while the ID token has no `jti`. The protection stops, and nothing warns,
    only when the ID token has neither `at_hash` nor `azp` and also has `jti`. Without
    `oidc.accessTokenRequiredClaims`, the protection stops when the two marker claims are gone.

**Keycloak example 1: the kind job's setup. This setup shows the warning.** Keycloak does not put
the client id into the access token's `aud` by default. The kind job adds an audience mapper to
the client. The mapper adds the client id, so the IAM audience equals `oidc.clientId`:

```json
{
  "name": "paigasus-console-audience",
  "protocol": "openid-connect",
  "protocolMapper": "oidc-audience-mapper",
  "config": {
    "included.custom.audience": "paigasus-console",
    "id.token.claim": "false",
    "access.token.claim": "true"
  }
}
```

Put `basic`, `profile` and `email` in the client's default client scopes, and `offline_access` in
the optional client scopes. Set `oidc.scopes=openid profile email`. Keycloak then issues an online
refresh token and keeps the SSO session after the console login. In Keycloak 25 and later the
`sub` claim comes from the `basic` scope. Give each user an email address. This setup does not use
the `offline_access` role. The kind job's user keeps the role (SMA-682 D4). The kind job's realm,
`ci/kind/realm/paigasus-realm.json`, with `ci/kind/values/a.yaml`, is an example of this scope
setup. It keeps the Keycloak default SSO timeouts.

**Keycloak: online tokens and session length (SMA-682).** Read these facts before you select the
scopes for Keycloak:

1. With the setup of example 1, each console refresh needs a live Keycloak SSO session. So the
   console session ends when the SSO session ends.
2. The Keycloak defaults are `SSO Session Idle` 30 min and `SSO Session Max` 10 h. The console
   session is 8 h idle and 24 h absolute. The chart does not expose the two console values, so
   you cannot change them with the chart.
3. So on the Keycloak defaults, the setup of example 1 makes console sessions shorter. Keycloak
   signs out an idle user after 30 min, and every user after 10 h. The setup gives SSO to the
   other applications of the realm, and nothing more. It does not remove the password prompt when
   the console session ends, because the SSO session has already ended at that time.
4. `SSO Session Idle` and `SSO Session Max` apply to all clients of the realm. If you increase
   them to 8 h and 24 h, the SSO session of every application in the realm becomes longer.
   A stolen `KEYCLOAK_IDENTITY` cookie and an unattended SSO session then also stay valid for a
   longer time.
5. `Client Session Idle` and `Client Session Max` (at the realm or the client level) can make the
   console session shorter than the SSO session. Do not set them, or set them to values that are
   not lower than the SSO values.
6. Online sessions stay after a Keycloak restart only with persistent user sessions. This is the
   default since Keycloak 26, and you can turn it off. Without persistent user sessions, a restart
   signs out every console user at the next refresh.
7. A logout in another application of the realm, or an administrator "sign out" of the user, ends
   the console session at the next refresh. With offline tokens, these events do not end the
   console session.

You can use one of these three setups:

- **(i) Example 1 on the Keycloak default timeouts.** Other applications of the realm get SSO.
  Console sessions end after 30 min idle and after 10 h.
- **(ii) Example 1, and increase `SSO Session Idle` to 8 h and `SSO Session Max` to 24 h for the
  realm.** Console sessions are as long as with offline tokens, and all applications get SSO.
  Every application of the realm then has a longer SSO session (item 4). This is a security
  trade-off.
- **(iii) Keep `offline_access`.** Keep the default scopes, and keep `offline_access` as a default
  client scope. Console sessions last 8 h idle and 24 h absolute, and the SSO timeouts have no
  effect on them. Keycloak keeps no SSO session after a console login, so other applications get
  no SSO from it. An SSO session that another application of the realm started before in the same
  browser stays (SMA-682 spec § 13, row M10).

**Recommendation.** If no other application of the realm needs SSO, use (iii). If another
application needs SSO, use (i) or (ii). Use (ii) only when you accept item 4.

**Keycloak example 2: a dedicated API audience. Not tested in the kind job.** Add this mapper to
the console client (step 1 of the migration order). Keep the mapper of example 1 until step 4:

```json
{
  "name": "paigasus-api-audience",
  "protocol": "openid-connect",
  "protocolMapper": "oidc-audience-mapper",
  "config": {
    "included.custom.audience": "api://paigasus",
    "id.token.claim": "false",
    "access.token.claim": "true"
  }
}
```

Then set `oidc.audience=api://paigasus` (step 3). Quote the value in a values file.

**Okta example. Not tested against a live Okta tenant.** An Okta authorization server puts its own
audience into the access token's `aud`, not the client id. The default authorization server uses
`api://default`.

1. Set `oidc.issuer` to the authorization-server issuer (`https://<org>.okta.com/oauth2/default`,
   or your custom server). Do not use the org authorization server (`https://<org>.okta.com`).
   Other parties must not validate its access tokens.
2. Set `oidc.audience=api://default`, or the audience of your custom server. Quote the value in a
   values file.
3. Add an access policy to that authorization server, with a rule for the console client. Okta
   issues no token without one. The `default` server of an Integrator Free Plan org has no
   access policy. The rule must allow the authorization code and refresh token grants. It
   must allow the scopes `openid`, `profile`, `email` and `offline_access`. See the Okta
   guide "Create access policies".
4. Add an `email` claim (value `user.email`, included in the access token) to that authorization
   server. IAM needs `email` (item 2).

**Warning.** In Okta's default configuration, the access token's `sub` can be the user's login, not
the fixed user id. IAM keys the identity on the access token's `(iss, sub)`. If that is true for
your tenant, a login rename makes a new identity. Check `sub` in a real access token before
production use. This chart did not verify Okta's `sub` behavior.

## 7. An IdP with a private CA (`oidc.caBundle`)

The consoles and IAM refuse an issuer that is not `https`. If the IdP certificate chain ends at a
private CA, put the CA's PEM root certificates into a ConfigMap and set
`oidc.caBundle.existingConfigMap`. A CA certificate is public, so it is a ConfigMap, not a Secret.

```bash
kubectl -n <namespace> create configmap paigasus-idp-ca --from-file=ca.crt=<your-root-ca.pem>
helm upgrade <release> charts/paigasus --reuse-values \
  --set oidc.caBundle.existingConfigMap=paigasus-idp-ca
```

The chart then mounts the key read-only under `/etc/paigasus/idp-ca/` in every console pod and in
the IAM pod. The consoles get `NODE_EXTRA_CA_CERTS`. IAM gets `IAM_AUTHN__EXTRA_CA_BUNDLE_PATH`.

**Failure modes.**

- **A missing ConfigMap or a missing key.** Every pod that mounts it stops at volume setup, with a
  `FailedMount` event. The pod does not start. Read `kubectl describe pod`.
- **A file with no PEM certificate.** IAM does not start. Its log names the bundle path.
- **A key whose content is not a valid PEM certificate, for the consoles.** This case fails OPEN.
  Node prints a warning and starts. The failure shows only at login, as a TLS error against the
  IdP in the console log. After a change, read the console log for a `NODE_EXTRA_CA_CERTS` warning.
- **Scope.** The consoles trust the bundle for EVERY TLS connection, Redis included. The connection to
  IAM is the exception when `grpcTls.caBundle` is set (§ 13). IAM trusts it only for JWKS fetches. Put only the roots the IdP needs in the bundle.
- **Rotation.** After you change the ConfigMap, change `oidc.caBundle.version`. Node and IAM read
  the bundle only at start.

## 8. The kind job

`.github/workflows/chart.yml` installs this chart into kind and runs the Playwright specs in
`ts/apps/iam-console/tests/cluster/`. It is not a required check. It uses **Traefik** as the
ingress controller, because the Kubernetes project retired ingress-nginx (announced on 2025-11-11;
the repository was archived on 2026-03-24). The chart renders a plain `networking.k8s.io/v1`
Ingress with no controller annotation, so it works with any controller that serves that API.
Set `ingress.className` to your controller's class. Gateway API through `httpRoute.enabled` is the
other supported path (§ 11). The kind job does not test it: the proof for it is a manual check on
the target cluster (SMA-694 spec § 5.4).

To run the job by hand on a branch: `gh workflow run chart.yml --ref <branch>`. To run it locally,
see `ci/kind/README.md`. The job maps the two host names with a CoreDNS `hosts` block. That is a
kind-only device: a real cluster needs real DNS for the IdP host.

The job runs the steps in this order: `up`, `images`, `install a`, `specs a`, `stub up`,
`specs journeys`, `upgrade b`, `specs b`, `upgrade c`, `specs c`. `stub up` starts a static gateway
stub, so the gateway zone is `available` for the journeys (SMA-514). `stub up` and `specs journeys` run
when `install a` succeeded, even if `specs a` failed. Phase B runs only when every step before it
passed. Phases A and B run with TLS on the IAM gRPC port. Phase C turns off only TLS (SMA-972).

To re-run one journey on a local kind cluster after `stub up`:

    STATE="${PAIGASUS_KIND_STATE:-${TMPDIR:-/tmp}/paigasus-kind}"
    PAIGASUS_KIND_USERNAME=paigasus-kind PAIGASUS_KIND_PASSWORD="$(cat "$STATE/user-password")" \
      PAIGASUS_KIND_OUTPUT_DIR="$STATE/diagnose/playwright/journeys" \
      pnpm --dir ts/apps/iam-console exec playwright test \
        --config tests/cluster/playwright.config.ts --project journeys journeys/auth-roundtrip.spec.ts

Give the path of another file in `tests/cluster/journeys/` for another one. This direct run skips the job's guards (the skip scan, the exactly-3 count and the report check). Only `run.sh specs journeys` applies them. In CI there is no per-journey re-run: re-run the failed job with `gh run rerun <run-id> --failed`.

## 9. The first platform admin and extra IAM env (SMA-697)

**Without a bootstrap admin, no user can do anything.** IAM denies every action by default. The
IAM log shows `default-deny (no matching permit)`. Only a `platform_admin` can grant a role, and
only `zones.iam.backend.bootstrapAdmins` makes the first one. At boot with an empty list, IAM
logs the warning `no authz.bootstrap_admins configured`.

```yaml
zones:
  iam:
    backend:
      bootstrapAdmins:
        - issuer: https://idp.example.com # must equal oidc.issuer
          subject: "392488538992280259" # the IdP "sub" claim; quote it
      extraEnv:
        - name: RUST_LOG
          value: "paigasus_iam=debug,paigasus_tls=info,info"
```

The chart renders the list into `IAM_AUTHZ__BOOTSTRAP_ADMINS`, in the same figment inline form as
`IAM_AUTHN__ISSUERS`. After the user logs in and IAM provisions the user, IAM grants
`platform_admin` at Root scope. IAM does this on each login until the grant exists, so a failed
grant heals at the next login.

- **The issuer must equal `oidc.issuer`.** IAM compares the `(issuer, subject)` pair as exact
  strings with the issuer of the validated token. That is always the configured issuer. An entry
  with another issuer never gets the grant, and IAM gives no signal. IAM itself does not refuse
  such an entry, so the chart refuses it.
- **Find the subject.** It is the `sub` claim of the user's access token. For Zitadel, it is the
  user ID, which is digits only. Quote it. YAML reads digits as a number, and a number with 18
  digits loses precision. The chart refuses a number. With `--set`, use `--set-string`.
- **The user must provision first.** IAM grants the role only after JIT provisioning succeeds.
  Provisioning needs a valid `email` claim in the access token. Without it, IAM refuses the
  call with `provisioning-failed` (`PermissionDenied` on gRPC, `403` on HTTP). IAM grants
  nothing. IAM also writes the `warn` line that § 6 item 2
  describes. Look for `just-in-time provisioning failed` in the IAM log.
- **Removing an entry does not revoke the grant.** Revoke `platform_admin` through the IAM API.

**`RUST_LOG` and the certificate lines.** The lines `loaded a new gRPC certificate` and `the gRPC
certificate was not replaced` have the target `paigasus_tls::listener` in images later than IAM 0.12.0.
Before, the target was in `paigasus_iam`. A filter with no level for other targets, for example
`paigasus_iam=info`, hides these lines. Add `paigasus_tls=info`. The same is true for the agent host.

**`extraEnv`.** The chart appends these entries after its own entries, as written. Use it for
`RUST_LOG`, which IAM reads at start (`paigasus_logging::env_filter`). The chart refuses a name
that it sets itself: `IAM_HTTP_ADDR`, `IAM_GRPC_ADDR`, `IAM_MIGRATION__LOCK_WAIT_SECS`,
`IAM_DATABASE_URL`, `IAM_AUTHN__ISSUERS`, `IAM_API_KEYS__PEPPER`,
`IAM_AUTHN__EXTRA_CA_BUNDLE_PATH`, `IAM_AUTHZ__BOOTSTRAP_ADMINS`, `IAM_AUTHN__DPOP__ENABLED`,
`IAM_AUTHN__DPOP__FORWARDED_BASE_URLS`, `IAM_TOOL_POLICIES__HISTORY_CONDITIONS`,
`IAM_AUTHZ__AGENT_GRANTS_ENABLED`, `IAM_GRPC_TLS__CERT_PATH` and `IAM_GRPC_TLS__KEY_PATH`. It refuses `IAM_GRPC_TLS` too. It also refuses a name that starts with one of these
names and `__`. Set those values through their chart values. The other `IAM_AUTHN__DPOP__*`
names stay settable through `extraEnv`. The list is `paigasus.iamReservedEnv` in
`templates/_iam-backend.tpl`, and `tests/env.sh` row B6 keeps it equal to the rendered names. `extraEnv` can set other `IAM_*` keys, for example
`IAM_AUTHZ__ENFORCE_TENANCY`. The chart does not check those values; IAM checks them at boot.

## 10. Console pods stay NotReady (SMA-705)

A console pod is ready only after its auth runtime is built and one OIDC discovery succeeded. Its
readiness probe is `<basePath>/readyz`. So when a console cannot reach the IdP, or cannot build
its runtime, the pod stays `0/1 Ready` and `helm install --wait` does not finish. The probe body
does not say why. Read the pod log:

- `oidc.discovery_failed` with `"stage":"readiness"`: discovery failed. The `reason` field names
  the class of the fault. `ts/packages/paigasus-auth/README.md` has the table of reasons. A `tls`
  reason usually means a missing or wrong `oidc.caBundle` (§ 7). A `dns` reason means that the pod
  cannot resolve the issuer host.
- `readiness.runtime_failed`: the runtime build failed. The `error` field holds only the error's
  name. Check the console env (`PAIGASUS_*`), and check `PAIGASUS_SESSION_REDIS_URL` for a
  malformed URL. A cross-field rule logs `AuthConfigError`. With `"error":"Error"`, one of the
  variables is not valid, and this line does not name it. § 13 ("A bad `PAIGASUS_IAM_GRPC_CA_PATH`")
  shows how to get its name, for every variable.

A pod that was ready one time stays ready for the life of the process. An IdP outage after that
does not make it not ready. Readiness does not check Redis (SMA-705 D1).

## 11. Running without an Ingress controller (`ingress.enabled: false`)

Use this when the cluster has no Ingress controller, for example a K3s cluster with Cilium
Gateway API. Without a controller, the Ingress never gets a load-balancer status, and Argo CD
reports the Application as Progressing forever.

**The chart-owned HTTPRoute (SMA-694).** Set `httpRoute.enabled: true` and give
`httpRoute.parentRefs`, for example
`[{name: cilium-gateway, namespace: kube-system, sectionName: https}]`. The chart renders one
HTTPRoute for each enabled zone, with the same name as that zone's console Service, and meets the
routing contract below. Before you turn it on, make sure that:

1. the Gateway API CRDs are installed, standard channel, with `HTTPRoute` served at `v1`
   (v1.2.0 or later for `timeouts`);
2. the listener that each parentRef names is HTTPS and ends TLS for `ingress.host`;
3. the listener allows the release namespace in `allowedRoutes`. The chart cannot see this;
4. each plain HTTP listener of the Gateway has an HTTP-to-HTTPS `RequestRedirect` route;
5. the deployer can create `gateway.networking.k8s.io/httproutes`, and the Argo CD AppProject
   allows the `HTTPRoute` kind.

Verify each route after the sync. First, this command must show `Accepted=True` and
`ResolvedRefs=True` for each route:

```bash
kubectl -n <ns> get httproute -o jsonpath='{range .items[*]}{.metadata.name}{" "}{range .status.parents[*].conditions[*]}{.type}={.status}{" "}{end}{"\n"}{end}'
```

Then send a request through the Gateway address:

```bash
curl -sS -o /dev/null -w '%{http_code}\n' --resolve <host>:443:<gateway-ip> https://<host>/iam/
```

A status alone does not prove that the route carries traffic.

**Route timeouts.** Envoy, which Cilium's Gateway API uses, ends a request after 15 s by default.
The gateway console relays chat as `text/event-stream`, and a chat stream can take longer. So the
gateway zone's rule has `request: 10m` by default (`zones.gateway.console.httpRouteTimeouts`). The
agents zone has the same default, because the call page of an external agent streams its answer
(SMA-1069). The iam zone has no default. `httpRoute.timeouts` sets `request` and `backendRequest` for every zone.
A non-empty key in a zone's `httpRouteTimeouts` wins over the same key, key by key. `0s` means "no
timeout". Do not use it: a hung upstream connection then stays open with no limit. The chart
refuses a `backendRequest` longer than `request`, unless `request` is `0s`. `timeouts` is an
"Extended" Gateway API feature. An implementation that does not support it can refuse the route
(`Accepted: False`). Nobody measured the Cilium version on the target cluster for this. After you
turn on the route, send a gateway console chat that streams for more than 15 seconds, and make sure
that it completes.

**Annotations.** `httpRoute.annotations` goes on each HTTPRoute. The chart does not check the
text. A value that names a zone id is your own text, and it can name a disabled zone.

**Argo CD health of an HTTPRoute (residual).** The Argo CD version on the target cluster is not
known. Some Argo CD versions have no health check for HTTPRoute. Argo CD then shows each HTTPRoute
as Healthy at once, and a route that the Gateway refuses does not show as Degraded. Versions with a
check can show a route that no Gateway reports on (for example, a wrong parentRef) as Progressing
forever. In both cases, check `status.parents` by hand, as above.

**The routing contract.** Your route must:

1. Send each enabled zone's `basePath` prefix on `ingress.host` to that zone's console Service,
   port name `http` (port 3000). Take the Service name from the rendered manifest
   (`helm template` or `kubectl get svc`). The chart shortens the base of a long release name, so
   `<release>-paigasus-<zone>-console` is not always the name.
2. Not rewrite the path. Each console serves its full `basePath` (§ 3).
3. Forward the `Host` header (or `X-Forwarded-Host`) unchanged. Next's Server Action origin check
   fails otherwise. An HTTPRoute `URLRewrite` hostname filter breaks it.
4. End TLS for `ingress.host` at the Gateway or proxy in front of the chart's Services.
5. Send traffic only to the console Services. Never expose a `*-backend` Service.
6. Change together with `zones.<id>.enabled` (§ 4).

**Cut-over on a release that has a live Ingress.**

1. Set `httpRoute.enabled: true` (and `httpRoute.parentRefs`), sync, and verify the route with
   `status.parents` and a `curl --resolve` request through the Gateway address (see above). If the Ingress gets its certificate from a cert-manager
   annotation in `ingress.annotations` (for example `cert-manager.io/cluster-issuer`),
   cert-manager owns that `Certificate` through the Ingress. Step 3 deletes the Ingress, and
   the `Certificate` goes with it. By default the Secret stays, so TLS works at first, but
   nothing renews the certificate. If the cert-manager controller runs with
   `--enable-certificate-owner-ref`, the Secret goes too, and TLS stops at once. So before
   step 3, create a standalone `Certificate` (or a Gateway-annotated one) for `ingress.host`,
   wait until it is `Ready`, and make sure that the Gateway uses its Secret.
2. Set `ingress.enabled: false` and sync.
3. Remove the old Ingress. `helm upgrade` deletes it. Argo CD marks it "requires pruning" and
   keeps it, unless the sync prunes. Sync with prune, or delete the Ingress by hand. A kept Ingress
   can keep the Application Progressing.

**Migration from a hand-written route to the chart route.**

1. Look for a hand-written HTTPRoute with the name of a console Service
   (`kubectl -n <ns> get httproute`). The chart route uses that name. Otherwise `helm upgrade`
   fails with "invalid ownership metadata". Kubernetes cannot rename an object. If a route with
   that name exists, do not delete it yet: that stops the traffic for the zone. First apply a
   copy of it under a different name (for example `<name>-handover`), and wait until the copy
   shows `Accepted` and `ResolvedRefs` in `status.parents`. Then delete the route with the
   console Service name. The copy is now the oldest route with its host and `PathPrefix`, so it
   carries the traffic. Verify that with a `curl --resolve` request through the Gateway address.
2. Set `httpRoute.enabled: true` and `httpRoute.parentRefs`, and sync.
3. Delete the remaining hand-written routes (the copy from step 1 included). Gateway API
   first compares the match specificity of the rules: the hostname, the path, the method, the
   headers and the query parameters. Creation time decides only between rules with equal
   specificity, and then the OLDEST route gets the request. For a copy with the same host and
   the same `PathPrefix` as the chart route, the chart route shows `Accepted` but carries no
   traffic while the copy exists. If a hand-written route has more-specific matches (for
   example a header or a method match), it keeps the requests that match it, and the chart
   route gets the remaining requests, until you delete that route.
4. Verify with a request through the Gateway address (`curl --resolve`), not only with
   `status.parents`.

## 12. Turn on the agents zone (`zones.agents`, SMA-799)

The agents console shows the agents of an organization and their inboxes. Its path is `/agents`. The
zone is off by default. `charts/paigasus/README.md` ("The agents zone") describes what the chart
renders and what it refuses.

**Versions.** Three images must be new enough before you turn the zone on:

| Image                      | Needed version                                                                                                                                                                                                                                                                                                                                                                                                                                                         | With an older version                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| -------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `paigasus-agent-host`      | `0.6.0` or later for the agent pages, for the inbox pages (capability `agents.operations`) and for the Memory tab (capability `agents.memory`). `0.8.0` or later for the Timers tab (capability `agents.timers`) and for the options of a new agent (capability `agents.authoring`). Later than `0.10.1` for the external agents (capability `agents.external`). Later than `0.11.1` for the credential of an external agent (capability `agents.external.credential`) | Before `0.6.0` the agent pages show "Agents are not available", because the host does not report the capability `agents.registry`. A host without `agents.memory`, or with `s3` memory, shows the inbox pages with no Memory tab. A host without `agents.timers` shows no Timers tab. Without `agents.authoring`, the console hides **Create agent**, and **Bind inbox** still works. A host without `agents.external` shows no external agents. Without `agents.external.credential`, the console shows no credential field |
| `paigasus-iam-console`     | `0.8.0` or later                                                                                                                                                                                                                                                                                                                                                                                                                                                       | The console throws at its first request, because it does not know the service `agents`                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `paigasus-gateway-console` | `0.5.0` or later                                                                                                                                                                                                                                                                                                                                                                                                                                                       | The same as for `paigasus-iam-console`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |

**The agent host needs an IAM gRPC address with TLS.** `grpc_addr` needs the `[iam]` section, and the
agent host refuses a plain-text IAM. Turn on TLS for the IAM of this chart (§ 13), or use an IAM
address with TLS in front of it. See `docs/ops/RUNBOOK-agent-host.md` section 6 ("What the worker
needs"). The rule applies to `[iam]` also when the worker is off.

Do the steps in this order:

1. Release `paigasus-agent-host` (`docs/ops/RUNBOOK-containers.md`, "Release a service image").
2. Release `paigasus-iam-console` and `paigasus-gateway-console` (the same runbook, "Release a
   console image").
3. Release `paigasus-agents-console`. Its first release has more steps (the same runbook, "First
   release of a new chain").
4. Upgrade the release to these image versions, with the zone still off. In the same upgrade, set up
   the agent host: `agentHost.enabled: true`, `agentHost.grpcPort`, and `grpc_addr` and `[iam]` in
   `agentHost.configToml` (`docs/ops/RUNBOOK-agent-host.md` section 6). When `[iam]` uses the IAM of
   this chart, turn on its TLS first or in the same upgrade (§ 13). Wait until no old console pod
   exists. An old pod that restarts after step 6 reads the new service map and throws.
5. Add two URIs to the OIDC client of the console in the identity provider:
   - the redirect URI `https://<ingress.host>/agents/auth/callback`;
   - the post-logout redirect URI `https://<ingress.host>/agents/*`. If the provider accepts no
     wildcard, add `https://<ingress.host>/agents/`. That is the address that the console sends.
6. Set `zones.agents.enabled: true` and upgrade. If you keep your own route (§ 11), add the rule for
   `/agents` in the same change. Every console restarts, because the zone map changes (§ 4).

**`--reuse-values` does not work for step 6 on an older release.** A release from before this zone
has no `zones.agents` block in its stored values. With only `--set zones.agents.enabled=true`, the
render fails with `zones.agents.basePath is %!q(<nil>)`. `--reuse-values` also keeps the old image
tags. Upgrade with your values file and without `--reuse-values`, or use
`--reset-then-reuse-values`. To keep `--reuse-values`, give the whole `zones.agents` block of
`values.yaml`, and the new image tags.

**Check the result.**

1. Log in at `https://<ingress.host>/agents/overview`. The page must show "The agent host is
   available."
2. Open an organization from that page. Then select "Agents" in the side menu. The page must show
   the agents, or "This organization has no agents."
3. Open the console switcher in the IAM console. It must show "Agents".

**If a check fails.**

- "The agent host is not available": the console cannot use `/v1/service-info` of the agent host. The
  page shows the reason. If you use your own NetworkPolicy, read the last paragraph of "The agents
  zone" in `charts/paigasus/README.md`.
- "Agents are not available": the agent host does not report `agents.registry`, or it is not
  available. See `docs/ops/RUNBOOK-agent-host.md` section 6 ("The agents console").
- A 403 on the Agents page: the user has no permission to read the agents of the organization. The IAM roles
  `agent_admin` and `org_admin` hold the action `ReadAgents`. An unknown agent id gives the same
  403 page, so the page does not tell a user that an agent exists.
- A login that stops at the identity provider: the redirect URI of step 5 is absent.
- The agents console pods stay NotReady: see § 10.

**The call page of an external agent (SMA-1069).** The page calls the gateway from the console pod.
The chart does not require the gateway zone for it.

- With `zones.gateway.enabled: false`, `PAIGASUS_SERVICES` has no `gateway` entry. The page then says
  "The gateway is not configured", and all other pages work.
- With the gateway zone on, the console pod must reach `zones.gateway.backend.url`.
- The gateway needs its route for external agents: a release later than 0.11.0, with `enabled = true` in
  `[agents]` (`docs/ops/RUNBOOK-external-agents.md`). Gateway 0.11.0 has the group `[agents]`, but not the
  route. Without the route, a call gives the text "The gateway has no route for external agents."
- The person needs the role `agent_user` on the organization or on the agent.
- The gateway sends a keep-alive comment while the agent is silent, so the console keeps a quiet answer open. The
  answer ends at a limit of the gateway (`docs/ops/RUNBOOK-external-agents.md`) or at the timeout of the route
  for `/agents` (`zones.agents.console.httpRouteTimeouts.request`, 10 minutes). The tool can run to its end.
- If you keep your own route (§ 11), its timeout for `/agents` must be longer than an answer of an agent.

**Turn it off.** Set `zones.agents.enabled: false` and upgrade. Do this before you roll back the IAM
console or the gateway console to a version that does not know the zone.

## 13. TLS for the IAM gRPC port (`zones.iam.backend.grpcTls`, SMA-972)

The gRPC port of IAM carries access tokens and API keys. Without `grpcTls` it is plain text. With
`grpcTls.existingSecret` set, IAM serves only TLS on this port, and the chart changes the address in
the consoles to `https://`. The agent host refuses an `http://` address that is not a loopback
address. A gateway later than `0.8.0` also refuses `http://`. The one exception is the mode
`loopback_insecure` with a loopback address. So both services need this setting, or a proxy with TLS in
front of IAM.

Only the gRPC port changes. The HTTP port of IAM and the links from the consoles to the agent host
stay plain text. IAM uses TLS 1.3 only, and it asks for no client certificate.

**There is an interruption.** One port serves either plain text or TLS. IAM has one replica, and the
old pod stops before the new pod starts. A client that is not changed yet gets errors. A client never
goes back to the other mode by itself. Do the change in a maintenance window.

**The names in this section.** Read the name of the IAM Service first. The chart shortens it for a
long release name, so do not guess it:

```bash
helm template <release> charts/paigasus --namespace <namespace> -f <your-values.yaml> \
  -s templates/console-env-configmap.yaml | grep PAIGASUS_IAM_GRPC_URL
```

The host in the answer is the Service name, normally `<release>-paigasus-iam-backend`. The IAM
Deployment has the same name. The commands below use these shell variables. Set them first:

```bash
NS='<namespace>'
IAM='<IAM Service name>'
SECRET='paigasus-iam-grpc-tls'
```

### Needed versions

The images must be **later than** these versions:

| Image                      | Later than |
| -------------------------- | ---------- |
| `paigasus-iam`             | `0.10.0`   |
| `paigasus-iam-console`     | `0.11.2`   |
| `paigasus-gateway-console` | `0.7.1`    |
| `paigasus-agents-console`  | `0.8.2`    |

An older IAM ignores the setting and serves plain text, and the consoles then cannot connect. An older
console ignores `caBundle`. The agent host and the gateway need no new version for this. But a gateway
later than `0.8.0` needs an `https://` address, so read step 1 before you upgrade it.
`helm upgrade --reuse-values` keeps the old image tags. So use your values file without
`--reuse-values`, or set the new tags too.

### The check function

The steps below use this shell function (bash or zsh). Paste it one time in each terminal. It reads the
private key from its standard input, compares only public keys, and prints no key:

```bash
check_iam_pair() {
  [ "$#" -ge 3 ] || { echo 'usage: check_iam_pair <tls.crt> <ca.crt> <DNS name>... < <tls.key>'; return 1; }
  crt="$1"; ca="$2"; shift 2; bad=0
  openssl x509 -in "$crt" -noout -subject -issuer -dates || bad=1
  SSL_CERT_DIR=/nonexistent openssl verify -CAfile "$ca" -purpose sslserver -untrusted "$crt" "$crt" \
    || { echo 'BAD: the CA does not verify the certificate, or its dates are not valid now'; bad=1; }
  text="$(openssl x509 -in "$crt" -noout -text)"
  case "$text" in *CA:TRUE*) echo 'BAD: this is a CA certificate'; bad=1 ;; esac
  for name in "$@"; do
    printf '%s\n' "$text" | grep -A1 'Subject Alternative Name' | tr ',' '\n' | sed 's/^ *//' | grep -Fx "DNS:$name" \
      || { echo "BAD: the certificate has no DNS name $name"; bad=1; }
  done
  cert_pub="$(openssl x509 -in "$crt" -noout -pubkey)"
  key_pub="$(openssl pkey -passin pass: -pubout)"
  if [ -z "$cert_pub" ] || [ "$cert_pub" != "$key_pub" ]; then echo 'BAD: the key does not match'; bad=1; fi
  if [ "$bad" = 0 ]; then echo 'ALL CHECKS ARE GOOD'; else echo 'STOP: DO NOT USE THIS CERTIFICATE'; fi
  return "$bad"
}
```

Keep the prefix `SSL_CERT_DIR=/nonexistent` before each `openssl verify` in this section: without it,
OpenSSL also trusts the CAs that are installed on your machine, and says OK for a CA file that does not
hold the correct CA.

Give **each** DNS name that a client uses. The function looks for the exact name, so it does not accept a
wildcard. "The key does not match" has three usual causes: another key, a `tls.crt` that does not start
with the certificate of IAM, or a key with a password.

### The certificate

The Secret needs the keys `tls.crt` and `tls.key`:

- `tls.crt` is PEM: the certificate of IAM **first**, then the intermediate certificates.
- `tls.key` is a PEM key with no password.
- The certificate has a DNS name for **each** address that a client uses. The consoles use the Service
  name alone. Add `<IAM Service name>.<namespace>.svc` for a client in another namespace, for example
  the gateway. A client that uses `.svc.cluster.local` needs that name too. The common name (CN) does
  not count.
- It is not a CA certificate (`CA:FALSE`). The gateway and the agent host refuse a CA certificate as a
  server certificate, so a certificate from a plain `openssl req -x509` does not work.

A public CA does not sign such names. So the normal case is a private CA, and the clients need it in
`grpcTls.caBundle`.

An example for cert-manager. The Issuer must exist, and it must sign with your private CA:

```yaml
apiVersion: cert-manager.io/v1
kind: Certificate
metadata:
  name: paigasus-iam-grpc-tls
  namespace: <namespace>
spec:
  secretName: paigasus-iam-grpc-tls
  duration: 2160h # 90 days
  renewBefore: 720h # 30 days
  privateKey:
    algorithm: ECDSA
    size: 256
    rotationPolicy: Always
  usages:
    - digital signature
    - server auth
  dnsNames:
    - <IAM Service name>
    - <IAM Service name>.<namespace>.svc
  issuerRef:
    name: <your-issuer>
    kind: Issuer
```

With files from another source, make the Secret by hand:

```bash
kubectl -n "$NS" create secret tls "$SECRET" --cert=<chain.pem> --key=<key.pem>
```

To put new files into this Secret later, do not use this command. See "Renew by hand" below.

### The CA for the clients (`grpcTls.caBundle`)

`caBundle` names one ConfigMap or one Secret, and one key in it (default `ca.crt`). The chart mounts
only this key, at `/etc/paigasus/iam-grpc-ca/<key>`, in every console pod and in the agent-host pod.
The CA **replaces** the default roots for the connection to IAM, and it applies to no other connection.

- **A separate ConfigMap (recommended).** You own it, so you can change the CA in a safe order (see
  "Change the CA" below).

  ```bash
  kubectl -n "$NS" create configmap paigasus-iam-grpc-ca --from-file=ca.crt=<your-ca.pem>
  ```

- **The same Secret as the certificate. Only for a CA that does not change.** cert-manager can write
  `ca.crt` into the certificate Secret, so `caBundle.existingSecret` can name that Secret. But
  cert-manager replaces `ca.crt` together with the certificate. After a change of the CA, IAM serves
  the new certificate, and the running clients trust only the old CA. Every IAM call then fails until
  the clients restart.
- **No `caBundle`.** The consoles then trust the default roots of Node.js and `oidc.caBundle` (§ 7). When one
  private CA signs for the IdP and for IAM, the consoles need no `caBundle` here. The agent host does
  not read `oidc.caBundle`. It needs a `ca_cert_path`, so with an agent host set `caBundle` too.

### Turn it on

**Step 1. Upgrade the images, with TLS off.** Do this as its own upgrade. Then a rollback of step 3
does not change an image of the chart or a database.

If your gateway uses an `http://` address of IAM in the mode `tls` (the default), do not upgrade its image
here. A gateway later than `0.8.0` does not start with that address. Upgrade it in step 3, together with
its new address.

Check that IAM knows the setting:

```bash
kubectl -n "$NS" logs "deployment/$IAM" | grep 'listeners bound'
```

The line must have `"grpc_tls":false`. A line without the field `grpc_tls` means that the image is too
old. No line at all means that the log is cut or that the log level hides `info`.

**Step 2. Make the certificate Secret and the CA source, and check them.** Do not skip the check. With
a wrong pair IAM does not start, and the old IAM pod is gone by then. The HTTP API of IAM is then down
too.

Get the certificate and the CA. Both are public:

```bash
kubectl -n "$NS" get secret "$SECRET" -o jsonpath='{.data.tls\.crt}' | base64 -d > iam-tls.crt
kubectl -n "$NS" get configmap paigasus-iam-grpc-ca -o jsonpath='{.data.ca\.crt}' > iam-ca.crt
```

If `caBundle` names the certificate Secret, get the CA with this command and not with the second one:

```bash
kubectl -n "$NS" get secret "$SECRET" -o jsonpath='{.data.ca\.crt}' | base64 -d > iam-ca.crt
```

Without a `caBundle`, get the CA from the ConfigMap of `oidc.caBundle`, and save it as `iam-ca.crt` too.

Then check the pair. The key goes through a pipe and not into a file. Remove the second name if no client
uses it, and add each other name that a client uses:

```bash
kubectl -n "$NS" get secret "$SECRET" -o jsonpath='{.data.tls\.key}' | base64 -d \
  | check_iam_pair iam-tls.crt iam-ca.crt "$IAM" "$IAM.$NS.svc"
```

Go on only when the last line is `ALL CHECKS ARE GOOD`.

**Step 3. Turn TLS on, in one change.** Change these three things together:

1. The values of the chart:

   ```yaml
   zones:
     iam:
       backend:
         grpcTls:
           existingSecret: paigasus-iam-grpc-tls
           caBundle:
             existingConfigMap: paigasus-iam-grpc-ca
   ```

2. When the agent host is on: the `[iam]` section in `agentHost.configToml`. Keep the other keys of
   the section. The file name is the value of `caBundle.key`. The port `9090` here and below is
   `zones.iam.backend.grpcPort`. If you changed that value, use your port:

   ```toml
   [iam]
   grpc_addr = "https://<IAM Service name>:9090"
   tls = { mode = "tls", ca_cert_path = "/etc/paigasus/iam-grpc-ca/ca.crt" }
   ```

3. When you run a gateway: its IAM address, which now names the IAM Service. Give the gateway the CA
   as a file. The chart does not deploy the gateway, so it does not mount this file:

   ```toml
   [iam]
   grpc_addr = "https://<IAM Service name>.<namespace>.svc:9090"

   [iam.tls]
   mode = "tls"
   ca_cert_path = "<path of the CA file in the gateway>"
   ```

   The address must start with `https://`. A gateway later than `0.8.0` does not start with another
   address in the mode `tls`. Version `0.8.0` and older versions accept `http://` and send their
   credentials in plain text. If you did not upgrade the gateway image in step 1, upgrade it here, in the
   same change. A NetworkPolicy must let the gateway reach IAM on this port. If the gateway is a separate
   release, prepare its change now, and apply it directly after IAM serves TLS (see below). Its requests
   fail in between.

Render first. A refusal (§ 2) stops here and changes nothing in the cluster. The two `grep` commands are
necessary: a misspelt block name such as `grpcTLS` gives a plain-text render with no message.

```bash
if helm template <release> charts/paigasus --namespace "$NS" -f <your-values.yaml> > iam-tls-render.yaml \
  && grep 'PAIGASUS_IAM_GRPC_URL: "https://' iam-tls-render.yaml \
  && grep 'name: IAM_GRPC_TLS__CERT_PATH' iam-tls-render.yaml
then echo 'THE RENDER HAS TLS'; else echo 'STOP: DO NOT UPGRADE'; fi
```

Go on only when the last line is `THE RENDER HAS TLS`. Before you start the upgrade, start this command in
a second terminal (set the shell variables there too). It ends when IAM serves TLS:

```bash
until kubectl -n "$NS" logs "deployment/$IAM" 2>/dev/null | grep '"grpc_tls":true'; do sleep 2; done
```

Then upgrade:

```bash
helm upgrade <release> charts/paigasus --namespace "$NS" -f <your-values.yaml> --wait --timeout 10m
```

**Change the gateway when the second terminal shows the line `"grpc_tls":true`. Do not wait for `helm`.**
With `--wait`, `helm` returns only when every workload is Ready, and that can take the full 10 minutes. The
gateway has no IAM in that time. If the line does not come in a few minutes, look at the IAM pod
(`kubectl -n "$NS" get pods`) and at "If a check fails" below.

**Do not remove a proxy in front of IAM in this step.** After step 3 the proxy does not work, because it
sends plain text to IAM. But the rollback needs it.

During the upgrade the consoles and IAM restart in no fixed order. A console does not check IAM for
its readiness, so a new console can be Ready and show errors until IAM is up.

**Step 4. Check each client.** Wait until no old console pod exists (§ 4). Then:

1. The IAM line `listeners bound` (the command of step 1) has `"grpc_tls":true`.
2. Look at the certificate that IAM gives. Run the first command in one terminal and the second one in
   another terminal:

   ```bash
   kubectl -n "$NS" port-forward "service/$IAM" 9090:9090
   ```

   ```bash
   openssl s_client -connect 127.0.0.1:9090 -servername "$IAM" -alpn h2 -tls1_3 -CAfile iam-ca.crt </dev/null 2>/dev/null \
     | grep -E 'ALPN|Verify return code'
   ```

   You must see **both** `ALPN protocol: h2` and `Verify return code: 0 (ok)`. The second line alone
   proves nothing: `openssl` prints it for a plain-text port too. This command does not check the DNS
   name. Step 2 did. The second `9090` of `port-forward` is `grpcPort`. Without a `caBundle`, give the
   CA that the clients trust as `-CAfile`.

3. Log in to the IAM console. It must show "Your organizations". Open the overview of the gateway
   console. In the agents console, open the **Agents** page of an organization. Do this when these
   zones are on.
4. The agent host reports `agents.registry`, and the **Agents** page shows the agents of the organization
   or "This organization has no agents." (`docs/ops/RUNBOOK-agent-host.md` section 6). An answer of
   `/v1/service-info` with `agents.registry` proves the HTTP route of the agent host and its link to
   IAM, because the host asks IAM about the token first. It does not prove the gRPC port of the host.
   The page does.
5. `GET /readyz` of the gateway answers 200. The gateway asks IAM for its health on this path.

If your gateway used an `http://` address of IAM on another host before, it sent secrets in plain text.
These are API keys, user tokens and its service credential. After the checks are good, replace the
service credential (`iam.service_credential_file`). Then revoke the old credential. The gateway reads
the file again, so it needs no restart. See `docs/ops/RUNBOOK-tool-policies.md` section 3. Decide if you
must replace the API keys.

**Step 5. Remove the proxy.** Do this only after every check of step 4 is good. To roll back
after this step, first put the proxy back.

### Roll back

Undo step 3 as one change:

1. Set `grpcTls.existingSecret` to `""`, and set the CA source in `grpcTls.caBundle` to `""`. The chart
   refuses a CA without a certificate Secret. With `--reuse-values` you must give both empty strings:
   Helm keeps the old values when you only delete the lines.
2. Put back the old `[iam]` section of the agent host. The chart refuses the `https://` address of its
   own IAM without TLS, and a path under `/etc/paigasus/iam-grpc-ca/` without a `caBundle`. An agent
   host that had no working IAM address before step 3 must go off (`agentHost.enabled: false`), and the
   agents zone with it.
3. Upgrade the release. When IAM logs `"grpc_tls":false`, set the gateway back to the address of the proxy
   and to the CA of the proxy, and restart it. Do not wait for the end of `helm upgrade --wait`.
   Some gateways had no TLS proxy before step 3 and used an `http://` address of IAM on another host. A
   version later than `0.8.0` does not start with that old address. Put a TLS proxy in front of IAM, and
   use its `https://` address. Give the gateway the CA of this proxy, not the CA of IAM. The other way is
   version `0.8.0` with the old address. That version sends the credentials in plain text.

`helm rollback` does items 1 and 2 when step 3 was an upgrade of its own. Find the revision from before
step 3 first:

```bash
helm history <release> --namespace "$NS"
helm rollback <release> <revision> --namespace "$NS"
```

Then do item 3 for the gateway. IAM must log `"grpc_tls":false`.

### If a check fails

| What you see                                                                                                                               | Cause                                                                                                                                                                                                                               | What to do                                                                                                                                                                                                                                                                                                                             |
| ------------------------------------------------------------------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| The IAM pod stays in `ContainerCreating`, with a `FailedMount` event                                                                       | The Secret, or its key `tls.crt` or `tls.key`, does not exist                                                                                                                                                                       | Make the Secret, or roll back                                                                                                                                                                                                                                                                                                          |
| IAM exits at start with `cannot use the certificate of grpc_tls`                                                                           | The lines after it name the file and the cause: the file cannot be read; no certificate or no key in it; the PEM is not valid; a certificate cannot be parsed; the key cannot be used; the key does not match the first certificate | Repair the Secret (made by hand: "Renew by hand" below) and delete the IAM pod, or roll back. IAM is down until then, its HTTP API too. The log never shows key content                                                                                                                                                                |
| IAM logs `the gRPC certificate is not valid now; clients will refuse it`                                                                   | The certificate is expired, or its start date is in the future. IAM starts anyway                                                                                                                                                   | Renew it. IAM loads it without a restart. For a start date in the future no alert fires. This is the only line in the IAM log. The clients fail, and `iam_grpc_tls_handshake_failures_total` can rise                                                                                                                                  |
| `listeners bound` has no field `grpc_tls`                                                                                                  | The IAM image is too old                                                                                                                                                                                                            | Upgrade the image, or roll back                                                                                                                                                                                                                                                                                                        |
| `listeners bound` has `"grpc_tls":false`                                                                                                   | IAM did not get the setting. With the chart: `grpcTls.existingSecret` is empty, or a name above it is misspelt, for example `grpcTLS`. The chart ignores such a block. Without the chart: see "Without the chart" below             | Correct the values, and do the render check of step 3                                                                                                                                                                                                                                                                                  |
| A console shows "Something went wrong", and its log has `iam.call_failed` with `"code":"Internal"`                                         | The console does not trust the certificate: a wrong CA, a missing DNS name, or an expired certificate. The console does **not** say "IAM is not available", because the SDK reports a certificate failure as `Internal`             | Do the checks of step 2 again, with the CA that the pod mounts. `iam_grpc_tls_handshake_failures_total{reason="failed"}` can rise too                                                                                                                                                                                                  |
| A console pod stays in `ContainerCreating`, with a `FailedMount` event                                                                     | The ConfigMap or Secret of `caBundle`, or its key, does not exist. With the certificate Secret as the source: the issuer wrote no `ca.crt`                                                                                          | Make the source, or name the correct key                                                                                                                                                                                                                                                                                               |
| A console pod stays NotReady                                                                                                               | Its CA file is not acceptable                                                                                                                                                                                                       | See the next part                                                                                                                                                                                                                                                                                                                      |
| The agent host exits at start and names `iam.tls ca_cert_path`                                                                             | The file does not exist in the pod                                                                                                                                                                                                  | Set `ca_cert_path` to `/etc/paigasus/iam-grpc-ca/<caBundle.key>`                                                                                                                                                                                                                                                                       |
| The gateway exits at start with `iam.tls mode = "tls" requires iam.grpc_addr to start with https://`                                       | Its version is later than `0.8.0`, and its address is not `https://`                                                                                                                                                                | When IAM serves TLS or has a TLS proxy, use the `https://` address. When IAM is on the same host, use a loopback address and the mode `loopback_insecure`. In all other cases, turn on TLS in IAM first (step 3). Until IAM serves TLS, the previous gateway image starts with the old address. It sends the credentials in plain text |
| The gateway or the agent host runs, and each request gives 503. For the agent host, the agents console can show "Agents are not available" | It does not trust the certificate, or it still uses the old address                                                                                                                                                                 | Check `iam.grpc_addr` and `ca_cert_path`, and restart it. Both read the CA once, at start. For the agent host, these keys are in its `[iam]` section, and its log can show nothing about this fault                                                                                                                                    |

**A bad `PAIGASUS_IAM_GRPC_CA_PATH`.** The chart sets this variable in the consoles from `caBundle`. A
console that cannot accept the file stays NotReady. Its log has only `readiness.runtime_failed` with
`"error":"Error"`. To see which variable is wrong, call `healthz` of that pod one time, and read the log
again:

```bash
kubectl -n "$NS" port-forward pod/<console pod> 3000:3000
```

```bash
curl -sS -o /dev/null -w '%{http_code}\n' http://127.0.0.1:3000/iam/healthz
kubectl -n "$NS" logs <console pod> | grep 'Invalid runtime configuration'
```

Use the `basePath` of the zone (`/iam`, `/gateway` or `/agents`). The answer is 500, and the log line
names `PAIGASUS_IAM_GRPC_CA_PATH: custom`. The log does not give the cause. These are the causes:

- the value is empty, or it is not an absolute path;
- the file does not exist, or the console cannot read it;
- the file has no certificate;
- one certificate in the file is damaged or cut. One bad block refuses the whole file;
- the file has a PEM block other than `CERTIFICATE`, for example `TRUSTED CERTIFICATE`;
- the file has the text `PRIVATE KEY`, also in a comment.

After a repair of the ConfigMap or the Secret, change `caBundle.version`, so the pods restart.

### Renewal

No action is necessary for a new certificate from the **same** CA. The kubelet updates the mounted files
after a delay, normally one to two minutes. IAM reads the files every 60 s and writes
`loaded a new gRPC certificate` with the new expiry time. No pod restarts. cert-manager renews the Secret
by itself. A Secret that you made by hand needs new files before the expiry ("Renew by hand" below).

- An open connection keeps the old certificate until it closes. That is normal. A new connection gets
  the new certificate.
- IAM keeps the old certificate when it cannot use the new one. It then writes the error
  `the gRPC certificate was not replaced` with the cause, and tries again after 60 s. Repair the Secret.
  Do not restart IAM: with a pair that it cannot use, it does not start.
- The alerts `IamGrpcCertificateReloadFailing` and `IamGrpcCertificateExpiringSoon` watch this
  (`docs/ops/RUNBOOK-observability.md` section 4). **The chart does not install them.** It has no IAM
  alert rules and no IAM ServiceMonitor. Load `ops/observability/prometheus/rules/iam.rules.yml` by
  hand. The limit of the expiry alert is fixed at 24 hours, so a certificate that lives 24 hours or
  less fires it all the time.

### Renew by hand

Use this for a Secret that you made by hand, for a renewal or a repair. Do not use it on a Secret that
cert-manager owns. **IAM does not protect you here.** It refuses a key that does not match and dates that
are not valid now. It does **not** refuse a certificate with a missing DNS name or from another CA. It
serves that certificate, and every new connection then fails.

1. Get the CA that the clients use now, `iam-ca.crt`, from the cluster (step 2 of "Turn it on"). Without a
   `caBundle`, get it from the source in step 1 of "Change the CA", and save it as `iam-ca.crt`.
2. Check the new **local** files. Go on only when the last line is `ALL CHECKS ARE GOOD`:

   ```bash
   check_iam_pair <chain.pem> iam-ca.crt "$IAM" "$IAM.$NS.svc" < <key.pem>
   ```

   Add each other DNS name that a client uses, for example `"$IAM.$NS.svc.cluster.local"`. The command
   checks only the names that you give. If the new certificate comes from another CA, stop. Do "Change
   the CA" below.

3. Keep the old pair. The directory is only for your user, because it holds a private key. Do not put it
   into a backup, a repository or a shared folder:

   ```bash
   mkdir -m 700 iam-tls-old \
     && kubectl -n "$NS" get secret "$SECRET" -o jsonpath='{.data.tls\.crt}' | base64 -d > iam-tls-old/tls.crt \
     && test -s iam-tls-old/tls.crt \
     && kubectl -n "$NS" get secret "$SECRET" -o jsonpath='{.data.tls\.key}' | base64 -d > iam-tls-old/tls.key \
     && test -s iam-tls-old/tls.key \
     && echo 'THE COPY HAS BOTH FILES' \
     && check_iam_pair iam-tls-old/tls.crt iam-ca.crt "$IAM" "$IAM.$NS.svc" < iam-tls-old/tls.key
   ```

   **If you do not see `THE COPY HAS BOTH FILES`, stop. Do not replace the Secret.** There is no copy of
   the pair that is in use now:

   - `mkdir` failed: nothing is written. The directory of an earlier renewal is still there. It can
     hold the only copy of a good pair, so move it to another private place, and do this item again.
   - `kubectl` gave an error, or a file is empty: find the cause (the names, the access rights, the
     cluster). Delete the incomplete `iam-tls-old`, and do this item again. Only when
     `kubectl describe` (item 4) shows 0 bytes for `tls.crt` or `tls.key` in the Secret itself, there is
     no pair to keep, and you can go on.

   If you see that line and the check of the old pair then says `STOP`, the copy is complete, but the old
   pair is not good to go back to. That is normal when you repair a bad or an expired certificate.

4. See which keys the Secret has. This command prints names and sizes, and no content:

   ```bash
   kubectl -n "$NS" describe secret "$SECRET"
   ```

5. Replace the files. `replace` writes the whole Secret: it removes each other key, label and annotation.
   When the Secret has only `tls.crt` and `tls.key`:

   ```bash
   kubectl -n "$NS" create secret tls "$SECRET" --cert=<chain.pem> --key=<key.pem> \
     --dry-run=client -o yaml | kubectl replace -f -
   ```

   When it also has `ca.crt`, keep that key. If `caBundle.existingSecret` uses it and it is gone, each new
   client pod stops with `FailedMount`:

   ```bash
   kubectl -n "$NS" create secret generic "$SECRET" --type=kubernetes.io/tls \
     --from-file=tls.crt=<chain.pem> --from-file=tls.key=<key.pem> --from-file=ca.crt=iam-ca.crt \
     --dry-run=client -o yaml | kubectl replace -f -
   ```

6. Wait for the IAM line `loaded a new gRPC certificate`. Then do the checks 2 to 5 of step 4 of "Turn it
   on" at once. Open connections still use the old certificate, so a fault can stay hidden until a client
   connects again.

**The way back.** Do step 5 again with `iam-tls-old/tls.crt` and `iam-tls-old/tls.key`. IAM loads the old
pair without a restart, if it is still valid.

**Delete the old key** when the checks of item 6 are good: `rm -r iam-tls-old`. Protect or delete the local
`<key.pem>` too.

### Change the CA

Every client reads the CA **once**, at start. So a client must trust the new CA before IAM uses a
certificate from it. This needs a CA source that you own. If `caBundle` names the certificate Secret,
move to a separate ConfigMap in step 1. If cert-manager also renews your CA, find the date of that
renewal and do this work before it.

1. Give the clients the old CA **and** the new CA.

   Get the CA and the certificate that are in use **now** from the cluster. Do not use files from an earlier
   day: they can be of another CA.

   ```bash
   kubectl -n "$NS" get configmap paigasus-iam-grpc-ca -o jsonpath='{.data.ca\.crt}' > iam-ca-now.crt
   kubectl -n "$NS" get secret "$SECRET" -o jsonpath='{.data.tls\.crt}' | base64 -d > iam-tls-now.crt
   ```

   The first command is for a `caBundle` from this ConfigMap. If your name or your key is not
   `paigasus-iam-grpc-ca` and `ca.crt`, use yours in every command of this part. For another source, use one of these commands
   for `iam-ca-now.crt`:

   - `caBundle.existingSecret` names the certificate Secret:

     ```bash
     kubectl -n "$NS" get secret "$SECRET" -o jsonpath='{.data.ca\.crt}' | base64 -d > iam-ca-now.crt
     ```

   - There is no `caBundle`, and the consoles trust IAM through `oidc.caBundle` (§ 7). Use the names from
     your values. Do not change `oidc.caBundle` itself: the IdP still needs it.

     ```bash
     kubectl -n "$NS" get configmap <oidc.caBundle.existingConfigMap> -o jsonpath='{.data.ca\.crt}' > iam-ca-now.crt
     ```

   Make the combined file. The check must say `iam-tls-now.crt: OK`, and the count is normally 2:

   ```bash
   { cat iam-ca-now.crt; echo; cat <new-ca.pem>; } > iam-ca-both.crt
   grep -c -- '^-----BEGIN CERTIFICATE-----' iam-ca-both.crt
   SSL_CERT_DIR=/nonexistent openssl verify -CAfile iam-ca-both.crt -purpose sslserver -untrusted iam-tls-now.crt iam-tls-now.crt \
     && echo 'THE BUNDLE HAS THE CURRENT CA' || echo 'STOP: DO NOT REPLACE THE CA'
   ```

   **If it says `STOP`, do not replace anything.** A client that restarts with this file loses IAM. Read
   the error of `openssl`:

   - "unable to get local issuer certificate": `iam-ca-now.crt` is not the CA of the current certificate.
     Read its issuer (`openssl x509 -in iam-tls-now.crt -noout -issuer`), and get that CA from the owner of
     the CA. cert-manager can have it as `ca.crt` in the certificate Secret. Put it into `iam-ca-now.crt`,
     and make the combined file again.
   - "certificate has expired" or "not yet valid": the certificate of IAM is the fault. Renew it first.

   Also look for the IAM error `the gRPC certificate was not replaced`. With it, IAM serves an older
   certificate than the one in the Secret. Repair that first.

   When the check is good, replace the ConfigMap. This removes other keys from it:

   ```bash
   kubectl -n "$NS" create configmap paigasus-iam-grpc-ca --from-file=ca.crt=iam-ca-both.crt \
     --dry-run=client -o yaml | kubectl replace -f -
   ```

   If the ConfigMap does not exist yet, make it with this command:

   ```bash
   kubectl -n "$NS" create configmap paigasus-iam-grpc-ca --from-file=ca.crt=iam-ca-both.crt
   ```

   Then set `caBundle.existingConfigMap` to its name and `caBundle.existingSecret` to `""`. The chart
   refuses two sources.

   Change `caBundle.version` to a new string, and upgrade the release. The consoles and the agent host
   restart. IAM does not. Put the same two CAs into the CA file of the gateway, and restart the gateway.

2. Wait until every client runs with both CAs: no old console pod exists, and the agent host and the
   gateway are Ready.
3. Issue the certificate of IAM from the new CA.
   - **With cert-manager:** change the Issuer, and renew the `Certificate`
     (`cmctl renew -n <namespace> paigasus-iam-grpc-tls`).
   - **With a Secret that you made by hand:** do "Renew by hand" above with the new certificate and key. In
     its items 1 to 3, use `iam-ca-both.crt` in place of `iam-ca.crt`, because the clients trust this file
     now. If the Secret has a `ca.crt`, give `iam-ca-both.crt` for it too. Keep `iam-tls-old` until step 4
     below is complete. Until then the way back works, because the clients still trust the old CA.

   Wait for the IAM line `loaded a new gRPC certificate`. Do the checks 2 to 5 of step 4 of "Turn it on",
   with `<new-ca.pem>` as the `-CAfile`.

4. Take the old CA out. Do this last: until IAM serves the new certificate, the clients need the old CA.
   First check that the new CA alone verifies the current certificate:

   ```bash
   kubectl -n "$NS" get secret "$SECRET" -o jsonpath='{.data.tls\.crt}' | base64 -d > iam-tls-now.crt
   SSL_CERT_DIR=/nonexistent openssl verify -CAfile <new-ca.pem> -purpose sslserver -untrusted iam-tls-now.crt iam-tls-now.crt \
     && echo 'THE NEW CA IS IN USE' || echo 'STOP: KEEP BOTH CAS'
   ```

   Then replace the ConfigMap as in step 1, with `--from-file=ca.crt=<new-ca.pem>`. Change
   `caBundle.version` again, and upgrade the release. Do the same for the gateway. After this step the old
   pair does not work any more: delete `iam-tls-old`.

**Repair, when the CA changed without this order.** The signs are "Something went wrong" in every
console, directly after a renewal. The clients must read the new CA:

1. Make sure that the source of `caBundle` holds the CA of the certificate that IAM serves now
   (the `openssl verify` command of step 4 above, with the CA from the cluster as the `-CAfile`). With the
   certificate Secret as the source, cert-manager has done this already. A separate ConfigMap needs the
   new CA.
2. Change `caBundle.version` to a new string, and upgrade the release. The consoles and the agent host
   restart and read the new CA.
3. Give the gateway the new CA file, and restart it.

IAM needs no restart for this.

### Without the chart

For an IAM that you deploy yourself, set both variables. The files must be absolute paths:

```text
IAM_GRPC_TLS__CERT_PATH=/etc/paigasus/iam-grpc-tls/tls.crt
IAM_GRPC_TLS__KEY_PATH=/etc/paigasus/iam-grpc-tls/tls.key
```

- **A wrong section name means plain text.** After `GRPC_TLS` there are **two** underscores. IAM ignores
  a misspelt section, for example `[grpc-tls]`, and it ignores `IAM_GRPC_TLS_CERT_PATH`. It gives no
  error and serves plain text. A wrong or missing key inside the correct section stops IAM.
- So always read the line `listeners bound` after the start. The field `grpc_tls` tells which mode runs.
  A client with an `https:` address fails against a plain-text IAM. It never goes back to plain text.
- Do not mount the files with `subPath` in Kubernetes. Such a mount never changes, and IAM then sees no
  renewal.
- For a console, set `PAIGASUS_IAM_GRPC_URL` to the `https:` address, and `PAIGASUS_IAM_GRPC_CA_PATH` to
  the CA file. **With a CA path and an `http:` address the console starts and is Ready, but every IAM
  call fails.** The chart cannot render this pair.

## 14. TLS for the agent-host gRPC port (`agentHost.grpcTls`, SMA-1064)

The agent host can serve TLS on its gRPC port. The default is plain text. The listener code is the same as
the one of IAM, so § 13 also explains the certificate, the check function, the renewal and the change of
the CA. This section holds only the differences.

### What changes

|                             | IAM (§ 13)                                | Agent host                                          |
| --------------------------- | ----------------------------------------- | --------------------------------------------------- |
| Values                      | `zones.iam.backend.grpcTls`               | `agentHost.grpcTls` (it needs `agentHost.grpcPort`) |
| DNS name in the certificate | `<release>-paigasus-iam-backend`          | `<release>-paigasus-agent-host`                     |
| Clients in the chart        | every console and the agent host          | gateway-console and agents-console                  |
| CA variable of a console    | `PAIGASUS_IAM_GRPC_CA_PATH`               | `PAIGASUS_AGENTS_GRPC_CA_PATH`                      |
| Start line with `grpc_tls`  | `paigasus-iam listeners bound; migrating` | `paigasus-agent-host gRPC listener started`         |
| Metrics                     | `iam_grpc_tls_*`                          | `agent_host_grpc_tls_*`                             |

The operator writes nothing into `agentHost.configToml` for this. The chart refuses `[grpc_tls]` there, and
near names such as `[grpc-tls]`, which the agent host does not read.

### Needed versions

You need images **later** than agent host `0.10.1`, gateway-console `0.8.0` and agents-console `0.9.0`. An
older agent host ignores the setting and serves plain text. The consoles then use `https://` and cannot
connect. So the chart refuses `agentHost.grpcTls.existingSecret` with an `agentHost.image.tag` up to
`0.10.1`. It does not know the version of another tag, for example `dev` or a digest, and lets it pass. The
chart does not check the console images. An older console ignores `PAIGASUS_AGENTS_GRPC_CA_PATH` and does not trust a private CA. Upgrade
the images first, and turn TLS on in a second change.

### Turn it on

1. Make the certificate Secret with `tls.crt` and `tls.key`, as in § 13. Check it with the check function
   and the name of the agent-host Service.
2. Set the values in one change, and upgrade the release:

   ```yaml
   agentHost:
     grpcPort: 9096
     grpcTls:
       existingSecret: paigasus-agent-host-grpc-tls
       caBundle:
         existingConfigMap: paigasus-agent-host-grpc-ca
   ```

   Leave `caBundle` out when a public CA signed the certificate. The agent host and all consoles restart in
   no fixed order. Until both sides are new, the agent pages and the approval page show an error. A client
   outside the chart must change to `https://` at the same time.

3. Check the log of the agent host. The start line must have `"grpc_tls":true`.
4. In the agents console, open the **Agents** page of an organization. It must show the agents, or
   "This organization has no agents.". The answer of `/v1/service-info` proves nothing here, because it uses the HTTP port.

### Roll back

Set `agentHost.grpcTls.existingSecret` to `""` and the CA source to `""`, and upgrade the release. The chart
refuses a CA source without a certificate. Change each client outside the chart back to `http://` at the same
time: a client that uses `https://` cannot connect to the plain-text port.

### If a check fails

| What you see                                                                | Cause                                                                                                                              | What to do                                                                                               |
| --------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------- |
| The agent-host pod stays in `ContainerCreating`, with a `FailedMount` event | The Secret, or its key `tls.crt` or `tls.key`, does not exist                                                                      | Make the Secret, or roll back                                                                            |
| The agent host exits at start with `cannot use the certificate of grpc_tls` | The next lines name the file and the cause                                                                                         | Repair the Secret, or roll back                                                                          |
| The start line has no field `grpc_tls`                                      | The agent-host image is too old                                                                                                    | Upgrade the image, or roll back                                                                          |
| A console logs `agents.call_failed` on every call                           | It does not trust the certificate: a wrong CA, a missing DNS name or an expired certificate. Or one side still has the old setting | Check the CA and the name as in § 13. Compare `PAIGASUS_AGENTS_GRPC_URL` with the start line of the host |
| A console pod stays NotReady                                                | Its CA file is not acceptable. `healthz` makes the log name `PAIGASUS_AGENTS_GRPC_CA_PATH`                                         | See "A bad `PAIGASUS_IAM_GRPC_CA_PATH`" in § 13. The causes are the same                                 |

The alerts `AgentHostGrpcCertificateReloadFailing` and `AgentHostGrpcCertificateExpiringSoon` watch the
certificate. The chart installs them with `agentHost.metrics.prometheusRule.enabled`. Unlike the IAM alerts,
they need no manual step.

## 15. The gateway gRPC listener for the usage pages (`zones.gateway.backend.grpcUrl`, SMA-1159)

The usage and spend pages of the gateway console read the gateway over gRPC. The chart does not run
the gateway. So you give the console only the address, and the CA when the certificate comes from a
private CA.

1. Configure the gateway: `grpc_addr`, `[grpc_tls]` (`gateway.toml.example`) and `[usage]`. See
   `docs/ops/RUNBOOK-gateway-usage.md`.
2. Set `zones.gateway.backend.grpcUrl`, for example `https://gateway.internal:8089`. Use the name that
   the certificate holds.
3. For a private CA, put the CA certificate in a ConfigMap. Set
   `zones.gateway.backend.grpcTls.caBundle.existingConfigMap` to its name.

The chart sets `PAIGASUS_GATEWAY_GRPC_URL` and `PAIGASUS_GATEWAY_GRPC_CA_PATH` in the pod of
gateway-console only. No other pod gets them. Without a chart, set these two variables on the
gateway console yourself.

The console reads the CA once, at start. After the CA changes, change
`zones.gateway.backend.grpcTls.caBundle.version`, so that the pod restarts.

The usage pages show only when the gateway also advertises `gateway.usage`.
