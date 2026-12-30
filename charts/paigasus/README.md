# paigasus chart

Renders the Paigasus IAM, AI Gateway and agents console zones behind one ingress origin. It deploys
the IAM backend, and optionally the agent host. See `docs/superpowers/specs/2026-09-19-sma-513-multi-zone-ingress-helm-design.md` for the
design and `docs/superpowers/plans/2026-09-19-sma-513-console-images-and-chart.md` for the plan
that built it.

## One values block, six projections

`values.yaml` holds exactly one `zones` map, plus `ingress`, `oidc`, `redis` and `postgres`. A
zone's `enabled` flag governs six things together, all derived from `zones` and from nothing
else, so a zone cannot be routable but unadvertised or advertised but unrouted:

- the route path rule for that zone: the Ingress rule (`templates/ingress.yaml`), and the
  HTTPRoute (`templates/httproute.yaml`) when `httpRoute.enabled` is true
- its entry in `PAIGASUS_ZONES` (`paigasus.zoneMapJson`, `templates/_helpers.tpl`)
- its entry in `PAIGASUS_SERVICES` (`paigasus.serviceMapJson`, `templates/_helpers.tpl`)
- `PAIGASUS_IAM_GRPC_URL` (`templates/console-env-configmap.yaml`), which every enabled zone's
  console reads regardless of which zone it is
- its console Deployment and Service (`templates/console-deployment.yaml`,
  `templates/console-service.yaml`)
- its backend Deployment and Service, when `backend.deploy` is true
  (`templates/backend-deployment.yaml`, `templates/backend-service.yaml`)

A disabled zone leaves no trace in any of the six — no path, no map entry, no Deployment, no
Service. `tests/ingress.sh` (also for the HTTPRoute) and `tests/maps.sh` assert this directly.

**Exception: `ingress.enabled: false` and `httpRoute.enabled: false` (SMA-695).** The chart then
renders no route, so the first projection is gone. The operator's own route is a projection of
`zones` that the operator keeps by hand. A route to a disabled zone points to a deleted Service.
An enabled zone with no route gives a 404 for its `PAIGASUS_ZONES` link. With
`httpRoute.enabled: true` (SMA-694) the chart renders the route again, and D6 holds.

## The refusals

`paigasus.validate` (`templates/_helpers.tpl`) runs first in every template and fails the render,
with its own message, rather than letting a bad values file produce broken Kubernetes objects:

- **No zone enabled.** A chart with no zone serves nothing, so this is refused outright rather
  than rendered as an empty, useless release.
- **The gateway zone without the iam zone.** gateway-console's `PAIGASUS_SERVICES` schema refuses
  to construct without an `iam` entry, so its pods would crash-loop on first request. Refusing at
  render time is cheaper than a crash-loop.
- **An unknown zone id.** `parseServiceMap` throws on any key outside `SERVICE_SLUGS` in every
  console, at first request. A zone id must be a member of `SERVICE_SLUGS`
  (`ts/packages/paigasus-discovery/src/core/state.ts`); `paigasus.serviceSlugs` in
  `_helpers.tpl` must be kept equal to it by hand.
- **A backend the chart does not deploy, with no `backend.url`.** See the next section.
- **Every value `values.yaml` marks REQUIRED, when it is empty.** `ingress.host`,
  `ingress.tlsSecretName` (only when `ingress.enabled` is true), `oidc.issuer`, `oidc.clientId`,
  `oidc.existingSecret`, `postgres.existingSecret` and `zones.iam.backend.apiKeysPepperSecret` each
  fail with their own named message the moment they are unset. Before SMA-513 Task 14, `paigasus.validate` refused
  only `ingress.host`; the other seven were required by comment alone, and a default
  `helm install` rendered a Deployment with an empty `secretKeyRef.name` for the pepper secret —
  a manifest the Kubernetes API server refuses. This is what stops that: every REQUIRED value is
  now refused at render time, so a values file missing one never reaches the API server at all.

- **A non-boolean `ingress.enabled`, and an `ingress.host` with a scheme, path or port
  (SMA-695).** A quoted `"false"` is a string, and a string is true in a template `if`, so the
  Ingress would stay. A host such as `https://console.example.com` renders
  `PAIGASUS_PUBLIC_ORIGIN=https://https://console.example.com`. With the Ingress on, the API server
  refuses such a host. With it off, only this refusal does.

- **A bad bootstrap admin or `extraEnv` entry (SMA-697).** `paigasus.validateIamBackend` in
  `templates/_iam-backend.tpl` refuses a bootstrap admin that IAM would refuse at boot (an empty
  subject, an issuer that is not `https`), a subject that is not a string, and an issuer that is
  not `oidc.issuer`, which IAM never matches. It refuses an `extraEnv` name that the chart sets
  itself. See `docs/ops/RUNBOOK-chart.md` § 9.

- **A bad DPoP setting (SMA-700).** `paigasus.validateIamDpop` in `templates/_iam-backend.tpl`
  refuses `zones.iam.backend.dpop.enabled` that is not a boolean, `enabled: true` with an empty
  `forwardedBaseUrls`, and an entry that IAM would refuse at boot: not `https` (or `http` on
  `localhost`, `127.x.x.x` or `[::1]`), or with a query, a fragment or user info. It also refuses a
  character outside printable ASCII, a space, `"`, `$` and `\`. It checks the entries also while DPoP is
  off.

- **A bad `grpcTls` block (SMA-972).** `paigasus.validateGrpcTls` in
  `templates/_grpc-tls.tpl` refuses values that cannot work, and an unknown key. See "TLS on the IAM
  gRPC port" below. The list is in `docs/ops/RUNBOOK-chart.md` § 2. The same rules apply to
  `agentHost.grpcTls` (R12, SMA-1064).

- **A bad `httpRoute` block (SMA-694).** `paigasus.validateHttpRoute` in
  `templates/_httproute.tpl` refuses:
  - `httpRoute` that is not a map: `httpRoute must be a map`;
  - `httpRoute.enabled` that is not a boolean: `httpRoute.enabled must be true or false`;
  - in route mode, an absent, null, empty or non-list `parentRefs`:
    `httpRoute.parentRefs is required when httpRoute.enabled is true`. An absent key counts as
    empty, so a `--reuse-values` upgrade that turns the route on without it fails;
  - a parentRef that is not a map or has no string `name`:
    `httpRoute.parentRefs[<i>] must be a map with a non-empty name`;
  - a parentRef with neither `sectionName` nor `port`:
    `httpRoute.parentRefs[<i>] must set sectionName or port`. Such a parentRef can attach to every
    compatible listener whose `allowedRoutes` admits the route, a plain HTTP one included, and the
    console then answers on `http://`;
  - an `ingress.host` with an upper-case letter: `ingress.host must be lowercase when
    httpRoute.enabled is true`. The API server refuses such an HTTPRoute hostname;
  - `httpRoute.annotations` that is not a map, or a value that is not a string:
    `httpRoute.annotations must be a map`, `httpRoute.annotations.<key> must be a string`;
  - a timeouts map (`httpRoute.timeouts` or an enabled zone's
    `zones.<id>.console.httpRouteTimeouts`) that is not a map, has a key other than `request`
    and `backendRequest`, or has a value that is not a Gateway API duration:
    `<path> must be a map`, `<path> has the unknown key <key>`, `<path>.<key> must be a
    duration`;
  - a merged `backendRequest` longer than the merged `request`, when `request` is not `0s`:
    `zones.<id>: the HTTPRoute backendRequest timeout <b> is longer than the request timeout <r>`.

  The HTTPRoute CRD and the API server refuse some of these values too (an upper-case hostname,
  a bad duration, a `backendRequest` longer than `request`, a non-string annotation), but only at
  apply time. In Argo CD that is a sync error that is easy to miss. The CRD accepts the others:
  an absent `parentRefs` gives a route that attaches to no Gateway, and a parentRef without
  `sectionName` or `port` attaches to every listener. Only the chart refuses those two.

`tests/refusals.sh` renders each refusal case and asserts it fails with its own message, not an
incidental template error from somewhere else — otherwise the chart could refuse by accident and
a later edit would silently make it install.

## The chart cannot observe an external Secret's contents

The chart does not own `oidc.existingSecret` and cannot see when its contents rotate. `helm
template` cannot run `lookup` either, so there is no value to hash. `templates/console-deployment.yaml`
therefore does not hash the Secret's contents — it hashes `oidc.secretVersion`
(`values.yaml`), a knob with no default and no required check. Bump it to any new value whenever
the referenced Secret's contents change, so the `checksum/secret` pod annotation changes and the
console pods roll. Nothing enforces that an operator remembers to bump it.

## No rewrite annotation

`values.yaml`'s `ingress.annotations` defaults to `{}` and `templates/ingress.yaml` adds no
rewrite annotation of its own. Do not add one. Each console compiles its `basePath` in and serves
its full path already; a rewrite that strips a prefix such as `/iam` breaks every route in that
zone. This is the change an operator is most likely to add by reflex, so it is called out in both
`values.yaml` and `templates/ingress.yaml` as well as here.

## Running without an Ingress controller

Set `ingress.enabled: false` when the cluster has no Ingress controller, for example a cluster
that uses Gateway API. The chart then renders no Ingress, and `ingress.tlsSecretName` is not
required. `ingress.host` stays required, because it feeds `PAIGASUS_PUBLIC_ORIGIN` and the OIDC
redirect URIs. `ingress.className` and `ingress.annotations` then do nothing.

`templates/ingress.yaml` wraps its body in `paigasus.ingressEnabled` (`templates/_helpers.tpl`).
`tests/ingress.sh` and `tests/refusals.sh` hold the SMA-695 rows.

**Gateway API: the chart-owned HTTPRoute (SMA-694).** Set `httpRoute.enabled: true` and
`httpRoute.parentRefs`. The chart then renders one `gateway.networking.k8s.io/v1` HTTPRoute for
each enabled zone, with the same name as the zone's console Service. Each route has one rule: a
`PathPrefix` match on the zone's `basePath`, sent to the console Service on port 3000, with no
filter. Its `hostnames` is `[<ingress.host>]`. The two switches are independent: both can be on
during a cut-over. The prerequisites:

- the Gateway API CRDs, standard channel, with `HTTPRoute` served at `v1`. `timeouts` needs
  Gateway API v1.2.0 or later;
- a Gateway with an HTTPS listener that ends TLS for `ingress.host` and allows the release
  namespace in `allowedRoutes`. Each parentRef names that listener with `sectionName` or `port`;
- an HTTP-to-HTTPS `RequestRedirect` route on any plain HTTP listener of that Gateway;
- create permission for the deployer on `gateway.networking.k8s.io/httproutes`. The standard
  Gateway API install adds no aggregated rules to the `admin` and `edit` ClusterRoles;
- an Argo CD AppProject resource whitelist that allows the `HTTPRoute` kind.

`httpRoute.timeouts` sets `request` and `backendRequest` on the rule of every enabled zone.
`zones.<id>.console.httpRouteTimeouts` sets them for one zone, and a key there wins. The gateway
zone and the agents zone have the default `request: 10m`, because the chat relay and the call page
of an external agent stream for longer than the 15 s default route timeout of Envoy. `httpRoute.annotations` goes on each HTTPRoute, for example for
external-dns. `tests/ingress.sh` (rows H1-H8), `tests/refusals.sh`, `tests/names.sh` and the
third golden hold the SMA-694 rows. The chart does not check that the cluster has the CRDs: a
`.Capabilities` gate would fail `helm template` in CI and in the Argo CD repo server.

You can also keep both switches off and write the route yourself. The routing contract is in
`docs/ops/RUNBOOK-chart.md` § 11.

## A zone may supply its backend address instead of having it deployed

`zones.<id>.backend.deploy` defaults to `true`: the chart deploys the backend Deployment and
Service itself, and `paigasus.serviceMapJson` points `PAIGASUS_SERVICES` at that in-cluster
Service. When `deploy` is `false`, the chart deploys no backend for that zone at all, and
`zones.<id>.backend.url` becomes required — `paigasus.validate` refuses the render otherwise —
holding the full base URL of an existing backend elsewhere (the same shape as `postgres.existingSecret` and
`oidc.existingSecret`, which also name infrastructure this chart does not create).

**This applies to every zone except `iam`.** `zones.iam.backend.deploy=false` is refused: `PAIGASUS_IAM_GRPC_URL` is built from the chart-managed IAM Service, so an external IAM would leave every console pointing at a Service that does not exist. An external IAM needs its own values key, and that is not in this chart yet.

**And `zones.gateway.backend.deploy=true` is refused too**, in the other direction. The chart has no
values for the settings and the secrets of the gateway, so it would render a pod that cannot boot. The
`gateway` zone ships with `backend.deploy: false` for this reason. Run the gateway outside this chart.
Its link to IAM can use TLS on the gRPC port of the chart's IAM (`docs/ops/RUNBOOK-chart.md` § 13).

The `iam` zone ships with `backend.deploy: true`, because the chart has all the values that IAM needs.

## Trusting an IdP with a private CA (`oidc.caBundle`)

Both consumers of the issuer refuse a non-`https` URL, so an IdP with a private CA needs its root
in the pods. Set `oidc.caBundle.existingConfigMap` to a ConfigMap that holds PEM root certificates
under `oidc.caBundle.key` (default `ca.crt`). Every console pod and the IAM pod then mount that one
key read-only under `/etc/paigasus/idp-ca/`. The consoles get `NODE_EXTRA_CA_CERTS`, in the pod
env and not in the shared `console-env` ConfigMap. IAM gets `IAM_AUTHN__EXTRA_CA_BUNDLE_PATH`.

- The volume uses `items`, so a missing ConfigMap or key stops the pod at volume setup.
- `existingConfigMap` with an empty `key` is refused at render time.
- Bump `oidc.caBundle.version` after the ConfigMap changes. Node and IAM read the bundle once, at
  process start. The version feeds a `checksum/idp-ca` annotation on all three Deployments.
- The consoles trust the bundle for every TLS connection, Redis included. IAM trusts it only for
  JWKS fetches. Put only the roots the IdP needs in it.

With the value empty, the render is byte-identical to a chart without it. See
`docs/ops/RUNBOOK-chart.md` for the failure modes.

## TLS on the IAM gRPC port (`zones.iam.backend.grpcTls`)

IAM can serve TLS on its gRPC port (SMA-972). The operator steps are in `docs/ops/RUNBOOK-chart.md`
§ 13: the certificate, the needed image versions, the order of the change and the rollback.

- **Off (the default).** The chart adds nothing. The render is byte-identical to a chart without the
  value. Under `helm upgrade --reuse-values` from an older release, the block is absent, and a nil at
  any level counts as not set.
- **On (`existingSecret`).** The IAM pod mounts exactly `tls.crt` and `tls.key` of the Secret at
  `/etc/paigasus/iam-grpc-tls`, with mode `0440` and `fsGroup: 65532`. It gets
  `IAM_GRPC_TLS__CERT_PATH` and `IAM_GRPC_TLS__KEY_PATH`. `PAIGASUS_IAM_GRPC_URL` changes to `https://`,
  so every console restarts. The mount has no `subPath`: the kubelet does not update such a mount, and
  IAM would see no renewal. No annotation restarts IAM for a new certificate, because IAM reads the
  files every 60 s.
- **The CA (`caBundle`).** Every console and the agent host mount the one named key at
  `/etc/paigasus/iam-grpc-ca/<key>`, from a ConfigMap or a Secret. So a client pod never gets `tls.key`.
  The consoles get `PAIGASUS_IAM_GRPC_CA_PATH` in the pod env. The operator writes the path into
  `agentHost.configToml`. `caBundle.version` feeds `checksum/iam-grpc-ca` on these pods.
- **The CA in the certificate Secret is only for a CA that does not change.** cert-manager replaces
  `ca.crt` together with the certificate, and the running clients still trust only the old CA.

The helpers are in `templates/_iam-grpc-tls.tpl`. The rules that this block shares with
`agentHost.grpcTls`, the refusals included, are in `templates/_grpc-tls.tpl`. Rule R11 below checks the agent host.
`tests/ca-bundle.sh` holds the rows T1 to T16, and `tests/refusals.sh` one row for each refusal. Check 4
of `repo:helm-render` compares the scheme of `PAIGASUS_IAM_GRPC_URL` with the setting of the IAM
container. `tests/golden/iam-grpc-tls.yaml` pins the projection.

## The access-token audience (`oidc.audience`)

IAM accepts an access token only if its `aud` claim contains a configured audience. The chart
renders that list, with one element, into `IAM_AUTHN__ISSUERS` in
`templates/backend-deployment.yaml`.

- **Empty or absent (the default).** The audience is `oidc.clientId`. The render is byte-identical
  to a chart without the value. Under `helm upgrade --reuse-values` from an older release, the key
  is absent. The template then reads nil. The result is the same.
- **Set.** The value replaces `oidc.clientId`. It does not add to it. IAM then refuses a token
  whose `aud` holds only the client id. This includes an ID token.
- **A number** (`--set oidc.audience=12345`, or an unquoted number in a values file) renders as the
  string `"12345"`. The template applies `toString` before `%q`. Quote the value in a values file.
  A large number can change to an exponent form.
- When the value is set, one more YAML comment line renders above `IAM_AUTHN__ISSUERS`:
  `# oidc.audience is set: IAM accepts that audience, not the client id.`
- A change of the value restarts the IAM pod and no console pod.
- **The warning (SMA-691).** When the IAM audience equals `oidc.clientId`, an ID token passes
  IAM's audience check. The chart then shows a warning in two places: the release NOTES
  (`templates/NOTES.txt`) and the annotation `paigasus.io/iam-audience-warning` in the IAM backend
  Deployment's `metadata`. `oidc.acknowledgeClientIdAudience`, set to the value of
  `oidc.clientId`, removes both. It does not change what IAM accepts.
- The helpers are in `templates/_audience.tpl`. Both signals call `paigasus.iamAudienceWarns`. The
  recommended setup is a dedicated API audience in `oidc.audience`.
- **NOTES has no offline render.** `helm template` executes `NOTES.txt` but does not print it, and
  `helm install --dry-run` needs a cluster. So `tests/env.sh` wraps the bytes of `NOTES.txt` in a
  named template in a copy of the chart and renders it through a probe ConfigMap. The kind job
  checks the NOTES of the real release (`ci/kind/README.md`).

`tests/env.sh` holds the rows: `A1 unset`, `A2 reuse-values-no-key` (`--set oidc.audience=null`),
`A3 set`, `A4 number`, `A5 number-in-file` and `A6 restart-scope`. For the warning annotation it
holds `W1 default` to `W14 no-restart`. For the NOTES text it holds `N0 pin` (the bytes of
`NOTES.txt`) and `N1 default` to `N6 other-client`. Three row counters red the script when a row call
line is deleted. See `docs/ops/RUNBOOK-chart.md` § 6 for the recommended setup and the migration
order.

## The ID-token marker claims (`oidc.idTokenMarkerClaims`)

IAM can refuse a token that carries a claim which the IdP puts into its ID token only (SMA-703).
Zitadel needs this, because no audience setting separates its two tokens. The chart renders the
list into the one issuer entry of `IAM_AUTHN__ISSUERS` in `templates/backend-deployment.yaml`.

- **Empty or absent (the default).** The chart adds nothing. The render is byte-identical to a
  chart without the value. Under `helm upgrade --reuse-values` from an older release, the key is
  absent. The template then reads the default. The result is the same. If that release also gets
  `--set oidc.idTokenMarkerClaims=null`, Helm keeps a nil value, and the template counts it as
  an empty list.
- **Set.** The entry gets `,id_token_marker_claims=["at_hash","azp"]` after `audiences`. Each name
  is quoted with `%q`. One more YAML comment line renders above `IAM_AUTHN__ISSUERS`:
  `# oidc.idTokenMarkerClaims is set: IAM refuses a token that carries one of these claims.`
- **The render fails** when the value is not a list, when a name is not a string or is empty,
  when a name has a character outside printable ASCII, a space, `"` or `\`, when a name is `iss`,
  `sub`, `aud` or `exp`, and when a name occurs twice. IAM refuses an empty, padded, reserved or
  repeated name at boot, and the IAM Deployment has one replica with `maxSurge: 0`, so the chart
  refuses these first. The character rule is a chart rule only: it keeps the rendered env value
  readable for IAM. The checks
  are in `paigasus.validateClaimNameList` in `templates/_iam-backend.tpl`. They are not in
  `_helpers.tpl`, so its fixture copies do not change.
- **To remove the value,** set `[]` in a values file, or use
  `--set-json 'oidc.idTokenMarkerClaims=[]'`. With `helm upgrade --reuse-values`, deleting the key
  from a values file does not remove the old list. Do not use
  `--set oidc.idTokenMarkerClaims={}`: Helm makes it a list with one empty name, and the render
  fails.
- A change of the value restarts the IAM pod and no console pod.

`tests/env.sh` holds the rows `M1 default`, `M2 reuse-values-no-key`, `M3 set`,
`M4 empty-list-in-file`, `M5 with-audience`, `M6 restart-scope`, `M7 empty-list-set-json` and
`M8 reuse-values-nil-guard`. A sixth row counter checks them. `tests/refusals.sh` holds one row for each refusal and one valid render. See
`docs/ops/RUNBOOK-chart.md` § 6 for the IdP setup.

**The authorized party (SMA-954).** IAM returns the OAuth client of a proved access token in
`IntrospectResponse.authorized_party`. A token is proved when its `typ` is `Bearer` or `DPoP`, or
when the issuer has a marker or required claim list. The check ignores letter case. A token with
an `act` member, `null` included, gives an empty value. IAM uses `azp` if it is present. It uses
`client_id` only if `azp` is absent. A valid value is a string of 1 to 256 bytes with no control
character. If both are present, both must be valid and equal. IAM does not fall back from an
invalid `azp`. IAM never reads `aud`. Any other case gives an empty field, and the agent host then
refuses every approval. IAM does not check the vendor. Keycloak tokens have `typ` and `azp`.
Zitadel tokens have no `typ`, so a Zitadel issuer needs a defence list.

## The required access-token claims (`oidc.accessTokenRequiredClaims`)

IAM can refuse a token that does not carry a claim which the IdP puts into every access token
and into no ID token (SMA-731). It is the fail-closed partner of `oidc.idTokenMarkerClaims`. The
chart renders the list into the one issuer entry of `IAM_AUTHN__ISSUERS`, after the marker list.

- **Empty or absent (the default).** The chart adds nothing. The render is byte-identical to a
  chart without the value. A nil value from `--reuse-values` counts as an empty list.
- **Set.** The entry gets `,access_token_required_claims=["jti"]` after `audiences` and after the
  marker list. Each name is quoted with `%q`. One more YAML comment line renders above
  `IAM_AUTHN__ISSUERS`:
  `# oidc.accessTokenRequiredClaims is set: IAM refuses a token that lacks one of these claims.`
- **The render fails** for the same values as for `oidc.idTokenMarkerClaims`. The two lists use
  one template, `paigasus.validateClaimNameList` in `templates/_iam-backend.tpl`. A `dict`
  argument gives each list its own path, example and reserved-name reason in the messages. The
  render also fails when a name is in both lists (`paigasus.validateClaimListOverlap`), because
  IAM refuses that at boot: it would refuse every token of the issuer. Names compare exactly, so
  `JTI` and `jti` are two names.
- **To remove the value,** set `[]` in a values file, or use
  `--set-json 'oidc.accessTokenRequiredClaims=[]'`. Do not use
  `--set oidc.accessTokenRequiredClaims={}`: Helm makes it a list with one empty name, and the
  render fails.
- A change of the value restarts the IAM pod and no console pod.

`tests/env.sh` holds the rows `R1 default` to `R8 nil-markers-with-required`, with a row counter.
`tests/refusals.sh` holds one row for each refusal and three valid renders. See
`docs/ops/RUNBOOK-chart.md` § 6 for the IdP setup.

## Invitations and the deprecated `oidc.assumeEmailVerified`

An admin invites a person with an invite link (SMA-974). IAM stores only a hash of the link token.
The chart needs no value for this flow. The setting `oidc.assumeEmailVerified` is deprecated.
It has no effect since IAM `0.8.0`, and a later release removes it (SMA-930, SMA-974).

- **`false` (the default).** The chart adds nothing. The render is byte-identical to a chart
  without the value. A key that is absent or nil, as under `--reuse-values` from an older
  release, counts as `false` (`dig`).
- **`true`.** The issuer entry of `IAM_AUTHN__ISSUERS` still gets `,assume_email_verified=true`.
  IAM `0.8.0` ignores the key and writes one `warn` line at boot. One more YAML comment line
  renders above `IAM_AUTHN__ISSUERS`:
  `# oidc.assumeEmailVerified is set: IAM 0.8.0 and later ignore it and write one warn line at boot.`
- **The render fails** for a value that is not a boolean, such as the string `"true"`. The message
  names `oidc.assumeEmailVerified` (`paigasus.validateIamAssumeEmailVerified`).
- A change of the value restarts the IAM pod and no console pod.
- **The first login never applies an invite.** The IAM setting `accept_invitations` is also
  deprecated. The chart does not expose it.
- **Needs the IAM image `0.8.0` or later for the invite link.** Upgrade IAM before the console.
  Send no link before every IAM replica runs `0.8.0`.

`tests/env.sh` holds the rows `V1 default` to `V4 explicit-false`, with a row counter.
`tests/refusals.sh` holds one refusal row and one valid render. See `docs/ops/RUNBOOK-chart.md`
§ 6 for the invite flow and the Zitadel steps.

## DPoP on the gateway path (`zones.iam.backend.dpop`)

IAM can check a DPoP proof (RFC 9449) that the gateway forwards (SMA-700). The chart renders the
two values into `IAM_AUTHN__DPOP__ENABLED` and `IAM_AUTHN__DPOP__FORWARDED_BASE_URLS` in
`templates/backend-deployment.yaml`, only when `enabled` is true.

- **Off (the default).** The chart adds nothing. The render is byte-identical to a chart without
  the value. Under `helm upgrade --reuse-values` from an older release, the key is absent, and DPoP
  stays off.
- **On.** `forwardedBaseUrls` lists the public URLs at which clients reach the gateway, each with
  any path prefix that a proxy removes. Each URL is quoted with `%q` in the figment inline form.
  One YAML comment renders above the two entries.
- **Needs an IAM image that has the proof check.** The `0.2.1` image does not have it. With that image,
  the two variables have no effect. Use the IAM image of the first release after SMA-700. The release
  pull request moves the Cargo version and the chart tag together.
- **The gateway is not deployed by the chart.** Set `GATEWAY_DPOP__ENABLED=true` on the gateway
  after IAM runs with DPoP on.
- **One IAM replica.** The replay store is in memory. The IAM Deployment is pinned to one replica;
  the pin comment in `templates/backend-deployment.yaml` names this reason too.
- A change of the value restarts the IAM pod and no console pod.

`tests/env.sh` holds the rows `D1 default`, `D2 on`, `D3 reuse-values-no-key`, `D4 off-with-urls`
and `D5 restart-scope`, with a row counter. Row `B6 reserved` turns DPoP on, so the
reserved env list includes the two names. `tests/refusals.sh` holds one row for each refusal and
four valid renders. `tests/golden/iam-dpop.yaml` pins the projection. See
`docs/ops/RUNBOOK-chart.md` § 6.

## Tool-policy history conditions (`zones.iam.backend.toolPolicies.historyConditions`)

IAM can evaluate the history conditions of a tool policy (SMA-753). The chart renders the value into
`IAM_TOOL_POLICIES__HISTORY_CONDITIONS` in `templates/backend-deployment.yaml`, only when it is `true`.

- **Off (the default).** The chart adds nothing. The render is byte-identical to a chart without
  the value. Under `helm upgrade --reuse-values` from an older release, the key is absent, and
  history conditions stay off. The template reads the value with `dig` and a default.
- **On.** One entry renders, `IAM_TOOL_POLICIES__HISTORY_CONDITIONS: "true"`, with one YAML comment
  above it. The comment is inside the `if`, so the default render does not change.
- **Order of change.** Turn history on in the gateway first, then in IAM. Turn it off in IAM first,
  then in the gateway. The chart does not deploy the gateway.
- **Refusals.** `paigasus.validateIamToolPolicies` refuses a `toolPolicies` that is not a map and a
  `historyConditions` that is not a boolean. `extraEnv` with the name
  `IAM_TOOL_POLICIES__HISTORY_CONDITIONS` is refused, as the name is in `paigasus.iamReservedEnv`.

`tests/env.sh` holds the rows `H1 default`, `H2 on` and `H3 reuse-values-no-key`, with a row
counter. Row `B6 reserved` turns the value on, so the reserved env list includes the name.
`tests/refusals.sh` holds one row for each refusal and two valid renders.
`tests/golden/iam-history-conditions.yaml` pins the projection.

## Role grants at one agent (`zones.iam.backend.agentGrants.enabled`)

IAM can store a grant of `agent_user` at one agent (SMA-1073). The chart renders the value into
`IAM_AUTHZ__AGENT_GRANTS_ENABLED` in `templates/backend-deployment.yaml`, only when it is `true`.

- **Off (the default).** The chart adds nothing, and IAM refuses a grant at one agent. Under
  `helm upgrade --reuse-values` from an older release, the key is absent, and the setting stays off.
- **On.** One entry renders, `IAM_AUTHZ__AGENT_GRANTS_ENABLED: "true"`, with a YAML comment above it.
- **Order of change.** Upgrade IAM first. Turn the setting on in a later change, when no old IAM pod
  runs. See `docs/ops/RUNBOOK-agent-permissions.md`.
- **Refusals.** `paigasus.validateIamAgentGrants` refuses an `agentGrants` that is not a map and an
  `enabled` that is not a boolean. `extraEnv` with the name `IAM_AUTHZ__AGENT_GRANTS_ENABLED` is
  refused.

`tests/env.sh` holds the rows `G1 default`, `G2 on` and `G3 reuse-values-no-key`, with a row counter.
Row `B6 reserved` turns the value on. `tests/golden/iam-agent-grants.yaml` pins the projection.

## The console authorization request (`oidc.scopes`, `oidc.authorizationAudience`)

Two values change what every console requests from the IdP (SMA-692). Both values are empty by
default. An empty value renders no key. The render is then byte-identical to a chart without
them.

- `oidc.scopes` renders `PAIGASUS_OIDC_SCOPES` into the `console-env` ConfigMap. When empty, the
  console uses its default scopes: `openid profile email offline_access`. On Keycloak, leave out
  `offline_access` to keep SSO, and make it an optional client scope (`docs/ops/RUNBOOK-chart.md`
  § 6). When set, the consoles also send this list as the `scope` of each refresh request. Entra
  ID needs one scope of its API.
- `oidc.authorizationAudience` renders `PAIGASUS_OIDC_AUTHORIZATION_AUDIENCE`. The consoles send
  it as the `audience` parameter of the authorization request. They do not send it on a refresh.
  Auth0 needs it.
- The helpers are `paigasus.consoleScopes` and `paigasus.consoleAuthorizationAudience` in
  `templates/_audience.tpl`. They read the values with `dig`. An absent key under
  `--reuse-values` then gives `""`. `console-env-configmap.yaml` calls them. That file renders on
  every install. Their refusals fire on every render. They are not part of `paigasus.validate`.
  Because of this, `_helpers.tpl` and its two fixture copies do not change.
- Both values are normalized before they render, on the explicit whitespace class
  `[\t\n\f\r ]` (final fix I1, not the wider `\s`). `oidc.scopes` splits on that class, drops
  empty tokens, and re-joins the rest with one space; a whitespace-only value normalizes to
  empty and renders no key, the same as an absent value. `@paigasus/auth` normalizes on the same
  class, so both sides agree.
- The render fails in four cases:
  - `oidc.scopes` is set, normalizes to a non-empty list, and that list does not hold the token
    `openid`. The token `openidx` does not count.
  - `oidc.authorizationAudience` is set with leading or trailing whitespace (final fix M3).
    `@paigasus/auth` refuses the same value at pod start, on the same rule.
  - `oidc.authorizationAudience` is set and `oidc.audience` is empty.
  - `oidc.authorizationAudience` is set and does not equal `oidc.audience`.

  The compare is exact, as strings.
- A change of either value changes the `console-env` ConfigMap. `checksum/console-env` then
  restarts every console. IAM does not restart.

`tests/env.sh` holds the rows `O1 unset`, `O2 both-set`, `O3 reuse-values-no-key`, `O4 number`,
`O5 restart-scopes`, `O6 restart-audience`, `O7 tab-scopes`, `O8 newline-scopes` and
`O9 whitespace-only-scopes`. A fourth row counter checks them.
`tests/refusals.sh` holds the five refusals and three valid renders. See
`docs/ops/RUNBOOK-chart.md` § 6 for the IdP setup.

## The model credential public key (`iam.modelCredentials`)

IAM stores the vendor key of an organization as a sealed blob. The gateway holds the private key.
IAM needs the matching public key to seal a new vendor key.

- `iam.modelCredentials.recipientPublicKeySecret` is the name of an existing Secret. The Secret
  has the key `public-key`. The value is 32 raw bytes: the X25519 public key of the gateway.
- The chart mounts the Secret in the IAM pod at `/run/secrets/paigasus/model-recipient/public-key`.
  It sets `IAM_MODEL_CREDENTIALS__RECIPIENT_PUBLIC_KEY_FILE` to this path.
- The value is optional. When it is empty, the chart mounts nothing, and IAM does not offer
  `iam.models`.
- IAM reads the file again on each seal, so a new key needs no restart. The mount has no
  `subPath`, so the kubelet updates the file after an in-place change of the Secret. This
  update can take some time. To use the new key at once, change
  `iam.modelCredentials.secretVersion`. The IAM pod then restarts.

The agent host gets its models from IAM (ModelService). `agentHost.configToml` must not hold
`[[models]]`. The chart refuses it (R6b). `[gateway]` needs `[iam]` in the same file.

## The agent host (`agentHost`)

`agentHost` deploys `paigasus-agent-host`. It is not a zone. It has no console and no route, and it
is not in `PAIGASUS_ZONES`. It is off by default (`agentHost.enabled: false`). The operator view is
in `docs/ops/RUNBOOK-agent-host.md` section 6.

When it is on, the chart renders these objects. Each name is the chart fullname plus
`-agent-host`, except the ConfigMap. Its name ends in `-agent-host-config`. The release `paigasus`
of the chart `paigasus` gives `paigasus-paigasus-agent-host` and `paigasus-paigasus-agent-host-config`.

- A ConfigMap with the key `agent-host.toml`. The chart writes `agentHost.configToml` as given.
  The file always ends with one newline. This does not change the TOML. The chart does not parse it into new text. `toToml` would write `4096` as `4096.0`.
- A Deployment with the `Recreate` strategy. The pod reads `agent-host.toml` from its working
  directory, `/etc/paigasus/agent-host`. The ConfigMap checksum is in the pod annotations, so a
  change to `configToml` restarts the pod.
- A Service on port 8086, and on the port `grpc` when `agentHost.grpcPort` is set.
- A ServiceMonitor, when `agentHost.metrics.serviceMonitor.enabled` is true.
- A PrometheusRule, when `agentHost.metrics.prometheusRule.enabled` is true.

Deferred tool call approvals need no chart value for the keys. Put `[approvals]`, its `link_base_url` and
`[timers] enabled = true` in `agentHost.configToml`. The agent host refuses a bad combination at
boot, and the chart does not parse the text. Put the token keys in a Secret. Mount each key with
one `agentHost.secretFiles` entry, for example `approvals-key` and `approvals-previous-key`, and
write the mounted paths in `configToml`. Every replica mounts the same Secret, so every replica
has the same keys. The key is the whole file, so make it with no trailing newline. Rotate it in two
phases: put the new key in the previous-key entry, bump `agentHost.secretsVersion`, then swap the two
keys and bump again. The steps and the rollout order are in `docs/ops/RUNBOOK-agent-host.md`.

`[approvals]` also needs `approver_clients` (SMA-954). It lists 1 to 16 entries of `issuer` and
`client_id`. Write the gateway-console client and its issuer, byte for byte as IAM reports the
issuer. A token of another client gets 403. For example:
`approver_clients = [{ issuer = "https://idp.example.com/realms/paigasus", client_id = "paigasus-console" }]`.

Upgrade order for SMA-954:

1. IAM. A new agent host with an older IAM gets an empty `authorized_party`. Every approval is then 403.
2. The agent host, with `approver_clients` in `configToml` in the same roll.
3. The egress sidecar. It sends the marker `paigasus-agent-egress: 1` on every agent request.
4. The consoles, in any order.

Rollback of the agent host: remove `approver_clients` from `configToml` before the older binary
starts, because the section refuses an unknown key. A rollback of a console removes the marker refusal at that
console. A rollback of the sidecar stops the marking, so it reopens both the console path and the
agent host path. A rollback of IAM removes the policy write refusal and `authorized_party`;
approvals then fail closed. No rollback gives a signal.

Post-deploy check. Send `curl -H 'paigasus-agent-egress: 1'` to `<console-origin>/<base-path>/auth/login`
of each console, and to `GET <agent-host>/v1/approvals/<id>`. Expect 403. Send the same request without the header. Expect no 403. This check covers the
public endpoint path only. Before you enable sandbox egress, do the acceptance check from a
sandbox (spec 6.8, the SMA-924 acceptance row).

IAM needs no chart value for this. IAM returns `authorized_party` for a proved access token, as
the comment in `iam.toml.example` describes. IAM also refuses a marked request on the policy, tool
catalog and credential write routes. The `CHANGELOG.md` of `paigasus-iam` lists both changes.

`agentHost.grpcPort` (SMA-795) is optional and off by default. It opens the gRPC listener of the
agent host, for `ApprovalService` and the approval page of gateway-console. The chart then adds the
container port `grpc` and the Service port `grpc` (`targetPort: grpc`). It also adds
`PAIGASUS_AGENTS_GRPC_URL: http://<agent-host Service>:<port>` (`https://` with `grpcTls`) to the console env ConfigMap, but only
when `agentHost.enabled` is true. The value is server-only: the console reads it on the server and
never sends it to the browser. The chart does not set the listener address. Put `grpc_addr` in
`agentHost.configToml` with the same port, for example `grpc_addr = "0.0.0.0:9096"`. Write it above
the first table header, and add the `[iam]` section that the listener needs. R10 refuses a
different port. Without `grpcPort` the render does not change.

`agentHost.externalAgents.recipientPublicKeySecret` (SMA-1045) is optional and empty by default. It is
the name of an existing Secret with the key `public-key`: 32 raw bytes, the X25519 public key of the
gateway. The agent host seals the bearer credential of each external agent with this key.

- The chart mounts the key in the agent-host pod at
  `/etc/paigasus/agent-credential-recipient/public-key`, with mode `0440` and no `subPath`. It sets
  `AGENT_HOST_EXTERNAL_AGENTS__RECIPIENT_PUBLIC_KEY_FILE` to this path.
- The value is separate from `iam.modelCredentials.recipientPublicKeySecret`. The chart does not copy
  the IAM value. To use one key for both, give the same Secret name to both values.
- An agent host up to 0.11.0 does not start with this value, because it refuses an unknown setting.
  The chart refuses such an image tag (R14). Set `agentHost.image.tag` to a later version first.
- Change `agentHost.externalAgents.secretVersion` after an in-place rotation of the Secret. The
  agent-host pod then restarts.
- R13 refuses the value when `configToml` also sets `external_agents.recipient_public_key_file`.

`agentHost.grpcTls` (SMA-1064) is optional and off by default. It turns on TLS on that port. The
operator steps are in `docs/ops/RUNBOOK-chart.md` § 14.

- **Off (the default).** The render is byte-identical to a chart without the value. The same is true for
  an absent block and for a nil at any level, as `--reuse-values` gives.
- **On (`existingSecret`).** It needs `grpcPort`. The agent-host pod mounts exactly `tls.crt` and
  `tls.key` of the Secret at `/etc/paigasus/agent-host-grpc-tls`, with mode `0440` and no `subPath`. It
  gets `AGENT_HOST_GRPC_TLS__CERT_PATH` and `AGENT_HOST_GRPC_TLS__KEY_PATH`.
  `PAIGASUS_AGENTS_GRPC_URL` changes to `https://`, so every console restarts. No annotation restarts the
  agent host for a new certificate, because it reads the files every 60 s.
- **The CA (`caBundle`).** Only gateway-console and agents-console call the agent host. They mount the one
  named key at `/etc/paigasus/agent-host-grpc-ca/<key>` and get `PAIGASUS_AGENTS_GRPC_CA_PATH`. So a
  console pod never gets `tls.key`. `caBundle.version` feeds `checksum/agent-host-grpc-ca` on these pods.
- The probes, the ServiceMonitor and `PAIGASUS_SERVICES.agents` use the HTTP port 8086. That port has no
  TLS, and this value does not change it.

The helpers are in `templates/_agent-host-grpc-tls.tpl`. `tests/ca-bundle.sh` holds the rows H1 to H10,
and `tests/golden/agent-host-grpc-tls.yaml` pins the projection.

Rules for the templates:

- Read `agentHost` only through `paigasus.agentHostInto` in `templates/_agent-host.tpl`. A release
  that `helm upgrade --reuse-values` upgrades from before this block has no `agentHost` map.
  The one exception is the map check of R0.
- The PrometheusRule rules are the bytes of `files/agent-host.rules.yml`. The chart does not send
  the file through `tpl`, because the annotations hold Prometheus templates. The file must stay
  byte-equal to `ops/observability/prometheus/rules/agent-host.rules.yml`.
  `repo:observability-drift` checks this. A rule change edits three files: the source, the copy
  and `tests/golden/agent-host.yaml`.
- No secret goes into the ConfigMap. The database DSN comes from `agentHost.database.existingSecret`
  (key `database-url`). The gateway key and the `secretFiles` entries are mounted files.
- Row 8a of `repo:helm-render` reads the image tag through `values_path` in
  `ci/images/chains.toml`. The agent-host chain is `agent-host`. Row 8c needs the tag
  `paigasus-agent-host-v<appVersion>`. The first release was 0.4.0.

The agent-host refusals live in `paigasus.validateAgentHost`. `tests/refusals.sh` checks each one.

- R0. `agentHost` is not a map, or `enabled`, `metrics.serviceMonitor.enabled` or
  `metrics.prometheusRule.enabled` is not a boolean, or `externalAgents` is not a map. This refusal
  also applies when the block is off.
- R1. `database.existingSecret` is empty.
- R2. `configToml` is empty, is not a string, or is not valid TOML.
- R3. `configToml` sets `http_addr` or `database_url`.
- R4. A URL key in `configToml` holds user info. The keys are `nats.url`,
  `permissions.decisions.url`, `gateway.base_url`, `iam.grpc_addr` and `memory.s3.endpoint`. A
  value with no scheme is also checked.
- R5. The ServiceMonitor is on, and `configToml` sets `metrics.addr` or `metrics.enabled = false`.
- R6. `gateway.apiKeySecret` is set, and `configToml` sets `gateway.api_key_file`, or has no
  `gateway.base_url`.
- R6b. `configToml` has a `[[models]]` table. The agent host reads its models from IAM
  (ModelService) and does not boot with `[[models]]`. A comment that names `[[models]]` is not
  refused.
- R7. `terminationGracePeriodSeconds` is not larger than `outbox.send_timeout_secs` + 12. The
  default send timeout is 30 s.
- R8. A `secretFiles` entry has no `name`, `secretName` or `key`; a `name` is not a DNS-1123 label
  (at most 56 characters); or two entries have one `name`. The `name` `gateway` is reserved.
- R9. `grpcPort` is set, and it is not an integer from 1 to 65535, or it is 8086 (the http port), or it equals the port of `metrics.addr` in `configToml`.
- R10. `grpcPort` is set, and `configToml` has no string `grpc_addr` that ends in `:<grpcPort>`, or the `grpc_addr` host is a loopback address (`127.x.x.x`, `localhost` or `[::1]`). Or the `grpc_addr` host is not an IPv4 literal or a bracketed IPv6 literal, because the agent host parses it as a socket address and refuses a host name. `0.0.0.0` and `[::]` are valid.
- R11. The `[iam]` section of `configToml` does not fit `zones.iam.backend.grpcTls` (SMA-972). When the
  host of `iam.grpc_addr` is the IAM Service of this chart (the name alone, or with `.<namespace>`,
  `.<namespace>.svc` or `.<namespace>.svc.cluster.local`), the render fails for: a scheme other than
  `https://`; `https://` while `grpcTls.existingSecret` is empty; another port than
  `zones.iam.backend.grpcPort`; `mode = "loopback_insecure"`; and no `ca_cert_path` while
  `grpcTls.caBundle` names a source. For every address, it fails for an `iam.tls.ca_cert_path` under
  `/etc/paigasus/iam-grpc-ca` that is not the mounted file, or while `caBundle` names no source.
- R12. `agentHost.grpcTls` cannot work (SMA-1064): a wrong type, an unknown key, a CA source with no
  `existingSecret`, two CA sources, an empty `caBundle.key`, a key that is not a legal name or is
  `tls.key`, or `existingSecret` without `grpcPort`. The render also fails for `[grpc_tls]` in
  `configToml`, also without the value: the host would then serve TLS, and the consoles would use `http://`.
  It fails for a near name too, for example `[grpc-tls]`, `[grpcTls]` or `[grpc_tsl]`: the host ignores such
  a section and serves plain text. With `existingSecret` set, it fails for an `agentHost.image.tag` up to
  `0.10.1`, because that agent host has no TLS listener. A tag that is not a version `X.Y.Z` passes.
- R13. `externalAgents.recipientPublicKeySecret` is set, and `configToml` sets
  `external_agents.recipient_public_key_file`.

- R14. `externalAgents.recipientPublicKeySecret` is set, and `agentHost.image.tag` is `0.11.0` or
  earlier. An empty tag is the `appVersion`. A tag that is not a version `X.Y.Z` passes.

R1 to R14 apply only when `agentHost.enabled` is true.

## The agents zone (`zones.agents`)

The agents console shows the agents and the inboxes of the agent host (SMA-799). The zone is OFF by
default: `zones.agents.enabled` is `false`.

**Keep the zone off until the pinned `iam-console` and `gateway-console` images know the slug
`agents`.** Every console reads `PAIGASUS_SERVICES`. An older console throws at its first request
when that map holds a key that it does not know. Turn the zone on only after both images in
`values.yaml` carry a version that knows the slug. `docs/ops/RUNBOOK-chart.md` § 12 has the versions
and the order of the steps.

The zone has no backend of its own. `zones.agents.backend.deploy` is `false`, and there is no
`backend.url`. The agent host serves the zone. `PAIGASUS_SERVICES.agents` is the HTTP address of
the agent-host Service, `http://<release>-paigasus-agent-host:8086`. The port comes from
`paigasus.agentHostHttpPort`, the same helper that the Service uses. `PAIGASUS_ZONES.agents` is
`/agents`. `PAIGASUS_AGENTS_GRPC_URL` is the entry that gateway-console uses for approvals. Both
consoles read it.

The render fails when one of these three values is missing. Each message names the value:

- The iam zone (`zones.iam.enabled`).
- `agentHost.enabled`.
- `agentHost.grpcPort`.

The zone has a fourth condition. The agent host needs an IAM gRPC address with TLS in `[iam]`. The IAM of
this chart gives one when `zones.iam.backend.grpcTls` is on. R11 checks the address when it names that
IAM. The render does not check another address. See `docs/ops/RUNBOOK-chart.md` § 12 ([RUNBOOK-chart.md](../../docs/ops/RUNBOOK-chart.md)).

Add two URIs to the OIDC client of the console before you turn the zone on:

- Redirect URI: `https://<ingress.host>/agents/auth/callback`
- Logout URI: `https://<ingress.host>/agents/*`

A release from before this zone has no `zones.agents` key under `--reuse-values`. The chart reads
the zone only through the `zones` map, so it renders and the zone stays off. But
`--reuse-values --set zones.agents.enabled=true` alone then fails: the stored values have no
`basePath` and no console image. Give the whole `zones.agents` block of `values.yaml`, or upgrade
without `--reuse-values`. `--reuse-values` also keeps the old image tags of the other consoles.

The chart has no NetworkPolicy. If your cluster adds one, it must let the console pods reach the
agent host on port 8086 and on the gRPC port, and reach IAM on both of its ports. With the zone on,
all three consoles read the service map and probe the agent host on port 8086.

## The default image tags

Each `image.tag` in `values.yaml` is pinned to the published version of that image. The version
lives in the file that `ci/images/chains.toml` names for the image: a service's `Cargo.toml` or a
console's `package.json`. `repo:helm-render` row 8a fails when a tag and its version differ, so a
version bump must update the tag in the same pull request. The tags no longer default to
`appVersion`. An empty tag falls back to `.Chart.AppVersion`.
`repo:helm-render` row 8c requires `appVersion` to be a version that every image released. The git
tag `paigasus-<key>-v<appVersion>` must exist for each chain. So `appVersion` is the fallback tag,
not the deployed version. It can be older than the pinned tags, and `helm list` then shows that
older value. To move `appVersion`, use a later pull request, after every image released the new
version. A pull request that bumps the versions and `appVersion` together fails row 8c. It cannot
merge, because the release runs only after the merge. So split it into two pull requests.

## The golden files

`tests/golden/iam-only.yaml` and `tests/golden/iam-and-gateway.yaml` are a byte-exact pin of
`helm template` for the two valid zone subsets, and `tests/golden/iam-and-gateway-httproute.yaml`
pins the HTTPRoute mode (SMA-694), rendered with a fixed `--kube-version` and a
fixed set of required values (`tests/render.sh`'s `FIXED` array) so the files do not move with
the local Helm binary's default Kubernetes version. They are pinned to **Helm v4.3.2+g8346aaa**
(M2 of `docs/superpowers/specs/2026-09-19-sma-513-measurements.md` recorded v3.22.0; SMA-813
re-baselined the files to Helm 4. Helm 4 writes one more blank line before each `---`) — a Helm upgrade may change
unrelated rendering details (indentation, key order) and would need a deliberate re-baseline, not
a silent regeneration.
`tests/golden/iam-dpop.yaml` pins the DPoP projection of SMA-700 (DPoP on with two URLs).
`tests/golden/iam-history-conditions.yaml` pins the history-conditions projection of SMA-753.
`tests/golden/agent-host.yaml` pins the agent host (SMA-911). It renders the values file
`tests/agent-host/values.yaml` and the config `tests/agent-host/agent-host.toml`. The crate test of
`paigasus-agent-host` parses the same config file.
`tests/golden/agent-host-grpc.yaml` pins the gRPC port and `PAIGASUS_AGENTS_GRPC_URL` (SMA-795). It
adds `agentHost.grpcPort=9096` and the config `tests/agent-host/agent-host-grpc.toml`. Only the render
reads that config.
`tests/golden/all-zones.yaml` pins every zone on: iam, gateway and agents, with the agent host and
its gRPC port (SMA-799).
`tests/golden/iam-grpc-tls.yaml` pins TLS on the IAM gRPC port (SMA-972), with every zone and the
agent host on. It uses the config `tests/agent-host/agent-host-iam-tls.toml`. The crate test of
`paigasus-agent-host` parses that config too.
`tests/golden/agent-host-grpc-tls.yaml` pins TLS on the agent-host gRPC port (SMA-1064), with every zone
on. It uses the config `tests/agent-host/agent-host-grpc.toml`.

`tests/render.sh --update` re-baselines all the files from the current chart. This is a deliberate
act, done by a human reviewing the resulting diff, never a mechanical step to clear a red. A
golden-file change is the reviewable artifact of a chart change: read the diff before committing
it.

## Running the tests

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
export PROTO_REPORTER=text
charts/paigasus/tests/refusals.sh --set ingress.host=console.example.test
charts/paigasus/tests/maps.sh
charts/paigasus/tests/ingress.sh
charts/paigasus/tests/render.sh
charts/paigasus/tests/names.sh
charts/paigasus/tests/env.sh
charts/paigasus/tests/ca-bundle.sh
```

`refusals.sh` needs `--set ingress.host=…` from its caller, since its own valid-render rows have
no default host; it holds the other seven REQUIRED values valid by default in its own `FIXED`
array, so each refusal row can set only the one value it names to `""`. `maps.sh`, `ingress.sh`,
`render.sh`, `names.sh`, `env.sh` and `ca-bundle.sh` set every REQUIRED value themselves,
`ingress.host` included.

`repo:helm-render` runs all seven in CI, each with `--set ingress.host=console.example.test`, and
adds checks the scripts do not make. See `ci/helm-render/README.md`.
