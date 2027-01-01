#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Spec § 7.7. Four values combinations, two valid and two refused. A refused one must fail with
# ITS OWN message, not with an incidental template error from somewhere else — otherwise the
# chart is refusing by accident and a later edit silently makes it install.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CHART="$(cd "$HERE/.." && pwd)"
KUBE_VERSION="1.31.0"
ec=0

# The "${X[@]+...}" guards below are load-bearing, not noise. MEASURED: bash 3.2.57
# treats "${A[@]}" on an EMPTY array as an unbound variable under `set -u`, so a
# no-argument run would abort before the first row. bash 5.x does not. Some gates in
# this repo run under 3.2.
BASE=("$@")

# Every other REQUIRED value, held valid by default, so each expect_fail row below can set only
# its own value to "" without being refused by a different check for the wrong reason (the same
# trap the "unknown zone id" row above carries). ingress.host is deliberately NOT here: it stays
# supplied by the caller via BASE, matching this script's existing calling convention.
FIXED=(
  --set ingress.tlsSecretName=console-tls
  --set oidc.issuer=https://idp.example.test/realms/paigasus
  --set oidc.clientId=paigasus-console
  --set oidc.existingSecret=paigasus-console-secret
  --set postgres.existingSecret=paigasus-postgres-secret
  --set zones.iam.backend.apiKeysPepperSecret=paigasus-iam-pepper
)

# RELEASE is the release name. A row can set it for its own call: RELEASE=x expect_fail ...
RELEASE=t
render() { helm template "$RELEASE" "$CHART" --kube-version "$KUBE_VERSION" "${FIXED[@]+"${FIXED[@]}"}" "${BASE[@]+"${BASE[@]}"}" "$@" 2>&1; }

expect_fail() {
  local label="$1" needle="$2"; shift 2
  local out
  out="$(render "$@")" && { echo "FAIL [$label]: rendered, expected a refusal"; ec=1; return; }
  if grep -qF -- "$needle" < <(printf '%s' "$out"); then
    echo "  ok [$label]: refused with its own message"
  else
    echo "FAIL [$label]: refused, but not with \"$needle\""; printf '%s\n' "$out"; ec=1
  fi
}

expect_render() {
  local label="$1"; shift
  local out
  # Capture once. The earlier shape re-ran `render "$@"` bare inside the else branch to print the
  # error, and under `set -e` that non-zero return ABORTED the whole script — so one failing row
  # silently cancelled every row after it. A battery that stops early hides findings, which is the
  # opposite of what it is for.
  if out="$(render "$@")"; then
    echo "  ok [$label]: renders"
  else
    echo "FAIL [$label]: expected a successful render"; printf '%s\n' "$out"; ec=1
  fi
}

expect_fail "no zone enabled" "at least one zone must be enabled" \
  --set zones.iam.enabled=false --set zones.gateway.enabled=false
expect_fail "gateway without iam" "the gateway zone requires the iam zone" \
  --set zones.iam.enabled=false --set zones.gateway.enabled=true
expect_fail "unknown zone id" "is not a known service slug" \
  --set zones.frobnicate.enabled=true --set zones.frobnicate.basePath=/frobnicate
expect_fail "external backend without url" "backend.url is required" \
  --set zones.gateway.enabled=true --set zones.gateway.backend.deploy=false \
  --set zones.gateway.backend.url=""
# ingress.host is supplied by the CALLER via BASE, so without this row nothing ever exercised its
# refusal — the one required value whose check was written first and tested last. A row-level
# --set comes after BASE and wins.
expect_fail "ingress.host empty" "ingress.host is required" \
  --set ingress.host=""
expect_fail "ingress.tlsSecretName empty" "ingress.tlsSecretName is required" \
  --set ingress.tlsSecretName=""
# SMA-695. With ingress.enabled=false the chart renders no Ingress, so it needs no TLS Secret. The
# host stays required: it feeds PAIGASUS_PUBLIC_ORIGIN (spec D1).
expect_render "ingress disabled, tlsSecretName empty" \
  --set ingress.enabled=false --set ingress.tlsSecretName=""
expect_fail "ingress disabled, host empty" "ingress.host is required" \
  --set ingress.enabled=false --set ingress.host=""
# A quoted "false" is a string, and a non-empty string is true in a template `if`. Without this
# refusal the Ingress stays, which is the SMA-695 bug.
expect_fail "ingress.enabled a string" "ingress.enabled must be true or false" \
  --set-string ingress.enabled=false
# The kind check must run before the TLS check. With an empty TLS Secret, a string "false" must
# still get the kind message.
expect_fail "ingress.enabled a string, tlsSecretName empty" "ingress.enabled must be true or false" \
  --set-string ingress.enabled=false --set ingress.tlsSecretName=""
# --set ingress.enabled=null deletes the key. The TLS refusal must then still fire, which catches a
# validator that reads .Values.ingress.enabled without paigasus.ingressEnabled.
expect_fail "ingress.enabled key absent, tlsSecretName empty" "ingress.tlsSecretName is required" \
  --set ingress.enabled=null --set ingress.tlsSecretName=""
# With the Ingress on, the API server refuses such a host. With it off, nothing else does, and
# https://https://… passes the console's https-URL parse.
expect_fail "ingress.host with a scheme" "must be a bare host name" \
  --set ingress.host=https://console.example.test
expect_fail "ingress.host with a port, ingress disabled" "must be a bare host name" \
  --set ingress.enabled=false --set ingress.host=console.example.test:8443
expect_fail "ingress.host with a path" "must be a bare host name" \
  --set ingress.host=console.example.test/iam
expect_fail "oidc.issuer empty" "oidc.issuer is required" \
  --set oidc.issuer=""
expect_fail "oidc.clientId empty" "oidc.clientId is required" \
  --set oidc.clientId=""
expect_fail "oidc.existingSecret empty" "oidc.existingSecret is required" \
  --set oidc.existingSecret=""
expect_fail "postgres.existingSecret empty" "postgres.existingSecret is required" \
  --set postgres.existingSecret=""
expect_fail "apiKeysPepperSecret empty" "apiKeysPepperSecret is required" \
  --set zones.iam.backend.apiKeysPepperSecret=""
expect_fail "iam backend.deploy false" "an external IAM is not supported yet" \
  --set zones.iam.backend.deploy=false
# The needle is a phrase unique to THIS message. An earlier row matched on the values path
# "zones.gateway.backend.deploy", which is also a substring of the generic backend.url refusal —
# so the row passed without the check existing. Only the mutation battery found that.
expect_fail "gateway backend.deploy true" "this chart cannot run the gateway backend" \
  --set zones.gateway.enabled=true --set zones.gateway.backend.deploy=true \
  --set zones.gateway.backend.url=http://gw.example.test:8088
# SMA-972. The IAM link can use TLS now, so the message must give the reason that is left.
expect_fail "gateway backend.deploy true, the reason" "no values for the settings and the secrets of the gateway" \
  --set zones.gateway.enabled=true --set zones.gateway.backend.deploy=true \
  --set zones.gateway.backend.url=http://gw.example.test:8088
# A basePath that is empty, unrooted, trailing-slashed or DUPLICATED renders an Ingress the API
# server rejects — or worse, two rules claiming one prefix, which makes a console unreachable and
# makes zoneMapFromJson throw in EVERY console at first request.
expect_fail "basePath without leading slash" "it must be a path beginning with" \
  --set zones.iam.basePath=iam
expect_fail "basePath with trailing slash" "it must not end in" \
  --set zones.iam.basePath=/iam/
expect_fail "duplicate basePath" "is already used by zone" \
  --set zones.gateway.enabled=true --set zones.gateway.backend.url=http://gw.example.test:8088 \
  --set zones.gateway.basePath=/iam
# oidc.caBundle (SMA-513 PR 3, spec § 5.2). The pods mount ONE key of the ConfigMap through
# `items`, so an empty key would render a volume item with no key, which the API server refuses at
# apply time, long after `helm template` said yes. Refuse it at render time instead.
expect_fail "oidc.caBundle key empty" "oidc.caBundle.key is empty while oidc.caBundle.existingConfigMap is set" \
  --set oidc.caBundle.existingConfigMap=paigasus-idp-ca --set oidc.caBundle.key=""

# SMA-692 D7. The console must not ask for a token that IAM refuses. The chart fails when
# oidc.authorizationAudience is set and oidc.audience is empty (IAM then accepts only the client
# id, and Auth0 refuses a client id as an API audience), or when the two values differ.
expect_fail "authorizationAudience with oidc.audience empty" "while oidc.audience is empty" \
  --set oidc.authorizationAudience=paigasus-console
expect_fail "authorizationAudience differs from oidc.audience" "does not equal oidc.audience" \
  --set oidc.audience=api://paigasus --set oidc.authorizationAudience=api://other
# Final fix M3. @paigasus/auth refuses the same value at pod start on the same rule; the chart
# must refuse it too, at render time, or an install can succeed while the console pod cannot.
expect_fail "authorizationAudience with surrounding whitespace" "has leading or trailing whitespace" \
  --set oidc.audience=api://paigasus --set "oidc.authorizationAudience= api://paigasus"
# SMA-692 D9. The scope list must hold the token openid. openidx does not count.
expect_fail "scopes without openid" "oidc.scopes must contain the scope openid" \
  --set "oidc.scopes=profile email offline_access"
expect_fail "scopes with openidx" "oidc.scopes must contain the scope openid" \
  --set "oidc.scopes=openidx profile email"
expect_render "authorizationAudience equal to oidc.audience" \
  --set oidc.audience=api://paigasus --set oidc.authorizationAudience=api://paigasus
expect_render "scopes with openid not first" \
  --set "oidc.scopes=profile email openid offline_access"
# Final fix I1. A whitespace-only oidc.scopes normalizes to empty, which renders no key — not a
# refusal, the same as an absent value.
expect_render "scopes whitespace-only" \
  --set "oidc.scopes=   "

# zones.iam.backend.bootstrapAdmins and extraEnv (SMA-697). A bad bootstrap admin is either a
# boot failure (IamConfig::validate) or an entry that IAM never matches. Both are refused here.
ADMIN=zones.iam.backend.bootstrapAdmins[0]
OK_ISSUER=https://idp.example.test/realms/paigasus
expect_fail "bootstrapAdmins not a list" "zones.iam.backend.bootstrapAdmins must be a list" \
  --set zones.iam.backend.bootstrapAdmins=admin
expect_fail "bootstrap admin not a map" "bootstrapAdmins[0] must be a map" \
  --set "zones.iam.backend.bootstrapAdmins={admin}"
expect_fail "bootstrap admin subject is a number" "issuer and subject must both be strings" \
  --set "$ADMIN.issuer=$OK_ISSUER" --set "$ADMIN.subject=392488538992280259"
expect_fail "bootstrap admin issuer missing" "bootstrapAdmins[0].issuer is empty or missing" \
  --set "$ADMIN.subject=admin-sub"
expect_fail "bootstrap admin issuer blank" "bootstrapAdmins[0].issuer is empty or missing" \
  --set-string "$ADMIN.issuer= " --set "$ADMIN.subject=admin-sub"
expect_fail "bootstrap admin subject missing" "bootstrapAdmins[0].subject is empty or missing" \
  --set "$ADMIN.issuer=$OK_ISSUER"
expect_fail "bootstrap admin issuer not https" "it must be an https URL" \
  --set "$ADMIN.issuer=http://idp.example.test/realms/paigasus" --set "$ADMIN.subject=admin-sub"
expect_fail "bootstrap admin issuer not oidc.issuer" "it must equal oidc.issuer" \
  --set "$ADMIN.issuer=https://other.example.test" --set "$ADMIN.subject=admin-sub"
expect_fail "bootstrap admin second entry checked" "bootstrapAdmins[1].subject is empty" \
  --set "$ADMIN.issuer=$OK_ISSUER" --set "$ADMIN.subject=admin-sub" \
  --set "zones.iam.backend.bootstrapAdmins[1].issuer=$OK_ISSUER" \
  --set-string "zones.iam.backend.bootstrapAdmins[1].subject= "
expect_fail "extraEnv not a list" "zones.iam.backend.extraEnv must be a list" \
  --set zones.iam.backend.extraEnv=RUST_LOG
expect_fail "extraEnv entry without a name" "extraEnv[0] must be a map with a non-empty string name" \
  --set "zones.iam.backend.extraEnv[0].value=debug"
expect_fail "extraEnv repeats a chart name" "the chart sets IAM_DATABASE_URL itself" \
  --set "zones.iam.backend.extraEnv[0].name=IAM_DATABASE_URL" \
  --set "zones.iam.backend.extraEnv[0].value=postgres://x"
expect_fail "extraEnv nests under a chart name" "the chart sets IAM_AUTHZ__BOOTSTRAP_ADMINS itself" \
  --set "zones.iam.backend.extraEnv[0].name=IAM_AUTHZ__BOOTSTRAP_ADMINS__0__SUBJECT" \
  --set "zones.iam.backend.extraEnv[0].value=admin-sub"
expect_fail "extraEnv duplicate name" "is already used by extraEnv[0]" \
  --set "zones.iam.backend.extraEnv[0].name=RUST_LOG" --set "zones.iam.backend.extraEnv[0].value=info" \
  --set "zones.iam.backend.extraEnv[1].name=RUST_LOG" --set "zones.iam.backend.extraEnv[1].value=debug"
expect_render "bootstrap admin and extraEnv" \
  --set "$ADMIN.issuer=$OK_ISSUER" --set-string "$ADMIN.subject=392488538992280259" \
  --set "zones.iam.backend.extraEnv[0].name=RUST_LOG" --set "zones.iam.backend.extraEnv[0].value=info"

# SMA-694 (spec § 4.4). The HTTPRoute block. ROUTE is a valid route-mode flag set, so a row
# below fails only for the value it names. Each needle carries its key path, so it cannot match
# another refusal.
ROUTE=(--set httpRoute.enabled=true --set 'httpRoute.parentRefs[0].name=gw'
  --set 'httpRoute.parentRefs[0].sectionName=https')
# R1. A quoted "false" is a string, and a non-empty string is true in a template `if`.
expect_fail "httpRoute.enabled a string" "httpRoute.enabled must be true or false" \
  --set-string httpRoute.enabled=false
# R2, R2b, R2c. An absent, null or non-list parentRefs attaches the route to nothing. R2b is the
# `helm upgrade --reuse-values` shape of a release made before the value (AC5). For R2c, helm
# 3.22.0 keeps the map over the default list with a coalesce warning (measured 2026-09-28).
expect_fail "httpRoute without parentRefs" "httpRoute.parentRefs is required" \
  --set httpRoute.enabled=true
expect_fail "httpRoute parentRefs null" "httpRoute.parentRefs is required" \
  --set httpRoute.enabled=true --set httpRoute.parentRefs=null
expect_fail "httpRoute parentRefs a map" "httpRoute.parentRefs is required" \
  --set httpRoute.enabled=true --set httpRoute.parentRefs.name=gw
# R3, R4. Each entry names a parent and selects one listener (D11).
expect_fail "httpRoute parentRef without name" "httpRoute.parentRefs[0] must be a map with a non-empty name" \
  --set httpRoute.enabled=true --set 'httpRoute.parentRefs[0].sectionName=https'
expect_fail "httpRoute parentRef without listener" "httpRoute.parentRefs[0] must set sectionName or port" \
  --set httpRoute.enabled=true --set 'httpRoute.parentRefs[0].name=gw'
# R5. `dig` needs a map.
expect_fail "httpRoute not a map" "httpRoute must be a map" \
  --set httpRoute=true
# R6. The API server refuses an HTTPRoute hostname with an upper-case letter.
expect_fail "httpRoute host not lowercase" "ingress.host must be lowercase when httpRoute.enabled" \
  "${ROUTE[@]}" --set ingress.host=Console.Example.test
# Review Focus 4. The lowercase rule is for route mode only. The Ingress path is unchanged.
expect_render "upper-case host, httpRoute off" \
  --set ingress.host=Console.Example.test
# R7. A port selects the listener too.
expect_render "httpRoute parentRef with port" \
  --set httpRoute.enabled=true --set 'httpRoute.parentRefs[0].name=gw' \
  --set 'httpRoute.parentRefs[0].port=443'
# R8, R9 (D14). The API server needs string annotation values; --set gives a boolean for "true".
expect_fail "httpRoute annotations not a map" "httpRoute.annotations must be a map" \
  "${ROUTE[@]}" --set httpRoute.annotations=x
expect_fail "httpRoute annotation not a string" "httpRoute.annotations.owner must be a string" \
  "${ROUTE[@]}" --set httpRoute.annotations.owner=true
# R10-R16 (D13). The chart refuses what the HTTPRoute v1 CRD refuses, before Argo CD sync time.
GW=(--set zones.gateway.enabled=true --set zones.gateway.backend.url=http://gw.example.test:8088)
expect_fail "httpRoute timeouts not a map" "httpRoute.timeouts must be a map" \
  "${ROUTE[@]}" --set httpRoute.timeouts=10s
expect_fail "httpRoute timeouts unknown key" "httpRoute.timeouts has the unknown key requestTimeout" \
  "${ROUTE[@]}" --set httpRoute.timeouts.requestTimeout=10s
expect_fail "httpRoute timeout bad form" "httpRoute.timeouts.request must be a duration" \
  "${ROUTE[@]}" --set-string httpRoute.timeouts.request=10
expect_fail "httpRoute timeout a number" "httpRoute.timeouts.request must be a duration" \
  "${ROUTE[@]}" --set httpRoute.timeouts.request=10
expect_fail "zone timeout bad form" "zones.gateway.console.httpRouteTimeouts.request must be a duration" \
  "${ROUTE[@]}" "${GW[@]}" --set zones.gateway.console.httpRouteTimeouts.request=ten
expect_fail "httpRoute backendRequest longer than request" "zones.iam: the HTTPRoute backendRequest timeout 1m" \
  "${ROUTE[@]}" --set httpRoute.timeouts.request=10s --set httpRoute.timeouts.backendRequest=1m
expect_render "httpRoute request 0s with backendRequest" \
  "${ROUTE[@]}" --set httpRoute.timeouts.request=0s --set httpRoute.timeouts.backendRequest=1m
expect_render "zone timeout on a disabled zone is not checked" \
  "${ROUTE[@]}" --set zones.gateway.enabled=false --set zones.gateway.console.httpRouteTimeouts.request=ten
# Review Focus 1. "ms" is not "m": 1s is longer than 900ms, and 59s999ms is shorter than 1m.
expect_fail "httpRoute backendRequest 1s over request 900ms" "zones.iam: the HTTPRoute backendRequest timeout 1s" \
  "${ROUTE[@]}" --set httpRoute.timeouts.request=900ms --set httpRoute.timeouts.backendRequest=1s
expect_render "httpRoute backendRequest 59s999ms under request 1m" \
  "${ROUTE[@]}" --set httpRoute.timeouts.request=1m --set httpRoute.timeouts.backendRequest=59s999ms
# Review Focus 2. The gateway zone's 10m default is its merged request, so a chart-wide
# backendRequest of 20m is refused for that zone only.
expect_fail "chart backendRequest over the zone default" "zones.gateway: the HTTPRoute backendRequest timeout 20m" \
  "${ROUTE[@]}" "${GW[@]}" --set httpRoute.timeouts.backendRequest=20m

# SMA-703 (spec D5). oidc.idTokenMarkerClaims copies the IamConfig::validate rules, because a boot
# failure stops the one IAM replica. Each needle carries the key path and the index.
MARKERS=oidc.idTokenMarkerClaims
expect_fail "markers not a list" "oidc.idTokenMarkerClaims must be a list" \
  --set "$MARKERS=at_hash"
expect_fail "markers item a number" "oidc.idTokenMarkerClaims[0] must be a string" \
  --set "$MARKERS={123}"
# Review Focus 1. `--set x={}` does not clear a list: helm 3.22.0 makes it [""].
expect_fail "markers set to {}" "oidc.idTokenMarkerClaims[0] is empty" \
  --set "$MARKERS={}"
# A space after the comma in --set gives the item " azp".
expect_fail "markers item with a space" "oidc.idTokenMarkerClaims[1] is \" azp\"" \
  --set "$MARKERS={at_hash, azp}"
expect_fail "markers item with a tab" "oidc.idTokenMarkerClaims[0] is \"at_hash\\t\"" \
  --set-string "$MARKERS[0]=$(printf 'at_hash\t')"
# A control character: Go's %q writes \x01, which figment cannot read.
expect_fail "markers item with a control character" "oidc.idTokenMarkerClaims[0] is \"a\\x01b\"" \
  --set-string "$MARKERS[0]=$(printf 'a\001b')"
expect_fail "markers item with a quote" "oidc.idTokenMarkerClaims[0] is \"a\\\"b\"" \
  --set-string "$MARKERS[0]=a\"b"
# A name that is not ASCII. The source of this script stays ASCII, so the needle is a prefix.
expect_fail "markers item not ASCII" "oidc.idTokenMarkerClaims[0] is \"azp" \
  --set-string "$MARKERS[0]=$(printf 'azp\303\251')"
# A backslash. --set-string cannot carry one (Helm reads it as an escape), so a values file does.
# The file holds a YAML single-quoted string with one backslash. Go's %q doubles it in the message.
MARKERS_BS="$(mktemp)"
printf 'oidc:\n  idTokenMarkerClaims: ['"'"'a\\b'"'"']\n' >"$MARKERS_BS"
expect_fail "markers item with a backslash" "oidc.idTokenMarkerClaims[0] is \"a\\\\b\"" \
  -f "$MARKERS_BS"
rm -f "$MARKERS_BS"
# One row for each reserved name. The name goes at index 1, after a valid name.
for reserved in iss sub aud exp; do
  expect_fail "markers reserved name $reserved" "oidc.idTokenMarkerClaims[1] is \"$reserved\": every access token carries" \
    --set "$MARKERS={azp,$reserved}"
done
expect_fail "markers duplicate" "oidc.idTokenMarkerClaims[2] \"at_hash\" is already in oidc.idTokenMarkerClaims[0]" \
  --set "$MARKERS={at_hash,azp,at_hash}"
expect_render "markers Zitadel recipe" \
  --set "$MARKERS={at_hash,azp}"

# SMA-731 (spec D5). oidc.accessTokenRequiredClaims goes through the same template as
# oidc.idTokenMarkerClaims (paigasus.validateClaimNameList), with its own path, example and
# reserved-name reason. One more rule: a name must not be in both lists. Each needle carries the
# key path and the index.
REQUIRED=oidc.accessTokenRequiredClaims
expect_fail "required not a list" "oidc.accessTokenRequiredClaims must be a list of claim names, for example [\"jti\"]" \
  --set "$REQUIRED=jti"
expect_fail "required item a number" "oidc.accessTokenRequiredClaims[0] must be a string" \
  --set "$REQUIRED={123}"
# `--set x={}` does not clear a list: helm 3.22.0 makes it [""].
expect_fail "required set to {}" "oidc.accessTokenRequiredClaims[0] is empty. IamConfig::validate refuses an empty name, and IAM does not boot. To remove the value, use [] in a values file or --set-json 'oidc.accessTokenRequiredClaims=[]'" \
  --set "$REQUIRED={}"
expect_fail "required item with a space" "oidc.accessTokenRequiredClaims[1] is \" nbf\"" \
  --set "$REQUIRED={jti, nbf}"
expect_fail "required item with a control character" "oidc.accessTokenRequiredClaims[0] is \"a\\x01b\"" \
  --set-string "$REQUIRED[0]=$(printf 'a\001b')"
expect_fail "required item with a quote" "oidc.accessTokenRequiredClaims[0] is \"a\\\"b\"" \
  --set-string "$REQUIRED[0]=a\"b"
expect_fail "required item not ASCII" "oidc.accessTokenRequiredClaims[0] is \"jti" \
  --set-string "$REQUIRED[0]=$(printf 'jti\303\251')"
REQUIRED_BS="$(mktemp)"
printf 'oidc:\n  accessTokenRequiredClaims: ['"'"'a\\b'"'"']\n' >"$REQUIRED_BS"
expect_fail "required item with a backslash" "oidc.accessTokenRequiredClaims[0] is \"a\\\\b\"" \
  -f "$REQUIRED_BS"
rm -f "$REQUIRED_BS"
for reserved in iss sub aud exp; do
  expect_fail "required reserved name $reserved" "oidc.accessTokenRequiredClaims[1] is \"$reserved\": every token that IAM accepts carries this claim, so the name has no effect" \
    --set "$REQUIRED={jti,$reserved}"
done
expect_fail "required duplicate" "oidc.accessTokenRequiredClaims[2] \"jti\" is already in oidc.accessTokenRequiredClaims[0]" \
  --set "$REQUIRED={jti,nbf,jti}"
expect_fail "required name also a marker" "oidc.accessTokenRequiredClaims[1] \"azp\" is also in oidc.idTokenMarkerClaims[1]" \
  --set "$MARKERS={at_hash,azp}" --set "$REQUIRED={jti,azp}"
expect_render "required Zitadel recipe" \
  --set "$REQUIRED={jti}"
expect_render "required and markers, Zitadel recipe" \
  --set "$MARKERS={at_hash,azp}" --set "$REQUIRED={jti}"
# Review Focus 2. Names compare exactly, as in IAM: JTI and jti are two names.
expect_render "required JTI and marker jti" \
  --set "$MARKERS={jti}" --set "$REQUIRED={JTI}"

# SMA-700 (spec § 4.11). zones.iam.backend.dpop copies the IamConfig::validate rules for the URL
# list, because a refused boot stops the one IAM replica. Each needle carries the key path.
DPOP=zones.iam.backend.dpop
expect_fail "dpop on with no URL" "zones.iam.backend.dpop.enabled is true and zones.iam.backend.dpop.forwardedBaseUrls is empty" \
  --set "$DPOP.enabled=true"
expect_fail "dpop enabled not a bool" "zones.iam.backend.dpop.enabled must be true or false" \
  --set-string "$DPOP.enabled=yes"
expect_fail "dpop URLs not a list" "zones.iam.backend.dpop.forwardedBaseUrls must be a list of URLs" \
  --set "$DPOP.forwardedBaseUrls=https://gw.example.test"
expect_fail "dpop URL http not loopback" "zones.iam.backend.dpop.forwardedBaseUrls[0] is \"http://gw.example.test\": use https" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=http://gw.example.test"
expect_fail "dpop URL ftp" "zones.iam.backend.dpop.forwardedBaseUrls[0] is \"ftp://gw.example.test\": use https" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=ftp://gw.example.test"
expect_fail "dpop URL with no scheme" "zones.iam.backend.dpop.forwardedBaseUrls[0] is \"gw.example.test\": use https" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=gw.example.test"
expect_fail "dpop URL with user info" "zones.iam.backend.dpop.forwardedBaseUrls[0] is \"https://user@gw.example.test\": it must have no query, fragment or user info" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=https://user@gw.example.test"
expect_fail "dpop URL with a fragment" "zones.iam.backend.dpop.forwardedBaseUrls[0] is \"https://gw.example.test/#x\": it must have no query, fragment or user info" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=https://gw.example.test/#x"
# A query holds `=`, which --set reads as a second key. A values file carries it as written.
DPOP_QUERY="$(mktemp)"
printf 'zones:\n  iam:\n    backend:\n      dpop:\n        enabled: true\n        forwardedBaseUrls: ["https://gw.example.test/?a=1"]\n' >"$DPOP_QUERY"
expect_fail "dpop URL with a query" "zones.iam.backend.dpop.forwardedBaseUrls[0] is \"https://gw.example.test/?a=1\": it must have no query, fragment or user info" \
  -f "$DPOP_QUERY"
rm -f "$DPOP_QUERY"
expect_fail "dpop URL with a space" "zones.iam.backend.dpop.forwardedBaseUrls[0] is \"https://gw.example.test/a b\": use printable ASCII only" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=https://gw.example.test/a b"
# Go's url.Parse is lenient where IAM's url::Url::parse is strict. The chart is stricter.
expect_fail "dpop URL port above 65535" "forwardedBaseUrls[0] is \"https://gw.example.test:99999\": its port must be from 1 to 65535" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=https://gw.example.test:99999"
expect_fail "dpop URL loopback octet above 255" "forwardedBaseUrls[0] is \"http://127.0.0.256\"" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=http://127.0.0.256"
expect_fail "dpop URL IPv4 octet above 255" "forwardedBaseUrls[0] is \"https://999.1.1.1\": its IPv4 host has an octet above 255" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=https://999.1.1.1"
expect_fail "dpop URL host with a numeric last label" "forwardedBaseUrls[0] is \"https://gw.1\": its host ends in a number" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=https://gw.1"
expect_fail "dpop URL host with a hex last label" "forwardedBaseUrls[0] is \"https://gw.0x1\": its host ends in a number" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=https://gw.0x1"
expect_fail "dpop URL host with an empty hex last label" "forwardedBaseUrls[0] is \"https://gw.0X\": its host ends in a number" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=https://gw.0X"
expect_fail "dpop URL host with a forbidden code point" "forwardedBaseUrls[0] is \"https://a<b.example\"" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=https://a<b.example"
expect_fail "dpop URL with a dollar sign" "forwardedBaseUrls[0] is \"https://gw.example.test/\$(X)\": use printable ASCII only" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=https://gw.example.test/\$(X)"
# Decision P8: a bad entry is refused also while DPoP is off.
expect_fail "dpop off with a bad URL" "zones.iam.backend.dpop.forwardedBaseUrls[0] is \"http://gw.example.test\": use https" \
  --set "$DPOP.forwardedBaseUrls[0]=http://gw.example.test"
expect_fail "extraEnv sets the DPoP switch" "the chart sets IAM_AUTHN__DPOP__ENABLED itself" \
  --set 'zones.iam.backend.extraEnv[0].name=IAM_AUTHN__DPOP__ENABLED' --set 'zones.iam.backend.extraEnv[0].value=true'
expect_render "dpop https with a prefix" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=https://gw.example.test" --set "$DPOP.forwardedBaseUrls[1]=https://edge.example.test/api/"
expect_render "dpop loopback http" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=http://localhost:8088" --set "$DPOP.forwardedBaseUrls[1]=http://127.0.0.1:8088"
# Review Focus 5.
expect_render "dpop IPv6 loopback http" \
  --set "$DPOP.enabled=true" --set "$DPOP.forwardedBaseUrls[0]=http://[::1]:8088"
expect_render "dpop reuse-values-no-key" --set "$DPOP=null"

# SMA-753 (spec P13). zones.iam.backend.toolPolicies.historyConditions.
TP=zones.iam.backend.toolPolicies
expect_fail "extraEnv sets the history switch" "the chart sets IAM_TOOL_POLICIES__HISTORY_CONDITIONS itself" \
  --set 'zones.iam.backend.extraEnv[0].name=IAM_TOOL_POLICIES__HISTORY_CONDITIONS' --set 'zones.iam.backend.extraEnv[0].value=x'
expect_fail "toolPolicies not a map" "zones.iam.backend.toolPolicies must be a map with the key historyConditions" \
  --set-string "$TP=x"
expect_fail "historyConditions not a bool" "zones.iam.backend.toolPolicies.historyConditions must be true or false" \
  --set-string "$TP.historyConditions=yes"
expect_render "history conditions on" --set "$TP.historyConditions=true"
expect_render "history conditions reuse-values-no-key" --set "$TP=null"

# SMA-1073. zones.iam.backend.agentGrants.enabled.
AG=zones.iam.backend.agentGrants
expect_fail "extraEnv sets the agent-grants switch" "the chart sets IAM_AUTHZ__AGENT_GRANTS_ENABLED itself" \
  --set 'zones.iam.backend.extraEnv[0].name=IAM_AUTHZ__AGENT_GRANTS_ENABLED' --set 'zones.iam.backend.extraEnv[0].value=x'
expect_fail "agentGrants not a map" "zones.iam.backend.agentGrants must be a map with the key enabled" \
  --set-string "$AG=x"
expect_fail "agentGrants.enabled not a bool" "zones.iam.backend.agentGrants.enabled must be true or false" \
  --set-string "$AG.enabled=yes"
expect_render "agent grants on" --set "$AG.enabled=true"
expect_render "agent grants reuse-values-no-key" --set "$AG=null"

# SMA-911. agentHost (spec 5.5). AH holds a minimal valid enabled block. The golden config goes in
# with --set-json, NOT --set-file: MEASURED, a --set-file value wins over every later --set or
# --set-json, so each row that overrides configToml would render the golden file and test nothing.
# Two --set-json flags keep their order, so a row's own --set-json after "${AH[@]}" wins.
AHT="$HERE/agent-host/agent-host.toml"
AH=(--set agentHost.enabled=true --set agentHost.database.existingSecret=ah-db
  --set-json "agentHost.configToml=$(python3 -c 'import json,sys;print(json.dumps(open(sys.argv[1]).read()))' "$AHT")")
expect_render "agentHost off by default"
expect_render "agentHost null renders" --set agentHost=null
expect_render "agentHost minimal enabled" "${AH[@]}"
expect_fail "agentHost a string" "agentHost must be a map" --set-string agentHost=x
expect_fail "agentHost.enabled a string" "agentHost.enabled must be true or false" --set-string agentHost.enabled=false
expect_fail "serviceMonitor.enabled a string" "agentHost.metrics.serviceMonitor.enabled must be true or false" --set-string agentHost.metrics.serviceMonitor.enabled=false
expect_fail "prometheusRule.enabled a string" "agentHost.metrics.prometheusRule.enabled must be true or false" --set-string agentHost.metrics.prometheusRule.enabled=false
expect_fail "R1 no database secret" "agentHost.database.existingSecret is required" "${AH[@]}" --set agentHost.database.existingSecret=
expect_fail "R2 configToml empty" "agentHost.configToml is required" "${AH[@]}" --set agentHost.configToml=
expect_fail "R2 configToml not a string" "agentHost.configToml must be a string" "${AH[@]}" --set agentHost.configToml=1
expect_fail "R2 configToml not TOML" "agentHost.configToml is not valid TOML" "${AH[@]}" --set-json 'agentHost.configToml="a = = 1"'
expect_fail "R3 http_addr" "agentHost.configToml sets http_addr" "${AH[@]}" --set-json 'agentHost.configToml="http_addr = \"0.0.0.0:9000\"\n"'
expect_fail "R3 database_url" "agentHost.configToml sets database_url" "${AH[@]}" --set-json 'agentHost.configToml="database_url = \"postgres://u:p@h/d\"\n"'
expect_fail "R4 gateway.base_url user info" "agentHost.configToml: gateway.base_url holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[gateway]\nbase_url = \"https://u:p@gw.example.test\"\n"'
expect_fail "R4 nats.url user info" "agentHost.configToml: nats.url holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[nats]\nurl = \"nats://u:p@nats.example.test:4222\"\n"'
expect_fail "R4 permissions.decisions.url user info" "agentHost.configToml: permissions.decisions.url holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[permissions.decisions]\nurl = \"nats://tok@nats.example.test\"\n"'
expect_fail "R4 iam.grpc_addr user info" "agentHost.configToml: iam.grpc_addr holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[iam]\ngrpc_addr = \"https://u@iam.example.test:9090\"\n"'
expect_fail "R4 memory.s3.endpoint user info" "agentHost.configToml: memory.s3.endpoint holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[memory.s3]\nendpoint = \"https://k:s@s3.example.test\"\n"'
expect_fail "R4 nats.url user info with no scheme" "agentHost.configToml: nats.url holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[nats]\nurl = \"u:p@nats.example.test:4222\"\n"'
expect_fail "R4 nats.url user info after leading whitespace" "agentHost.configToml: nats.url holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[nats]\nurl = \" nats://alice:pw@nats.example.test:4222\"\n"'
expect_fail "R4 gateway.base_url user info after one slash" "agentHost.configToml: gateway.base_url holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[gateway]\nbase_url = \"https:/u:p@gw.example.test\"\n"'
expect_fail "R4 gateway.base_url user info after no slash" "agentHost.configToml: gateway.base_url holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[gateway]\nbase_url = \"https:u:p@gw.example.test\"\n"'
expect_fail "R4 gateway.base_url user info after a slash and backslashes" "agentHost.configToml: gateway.base_url holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[gateway]\nbase_url = '"'"'https:/\\\\u:p@gw.example.test'"'"'\n"'
expect_fail "R4 nats.url user info with a backslash in the password" "agentHost.configToml: nats.url holds a user name or a password" "${AH[@]}" --set-json 'agentHost.configToml="[nats]\nurl = '"'"'nats://u:p\\w@nats.example.test:4222'"'"'\n"'
expect_render "R4 nats.url with no scheme and no user info" "${AH[@]}" --set-json 'agentHost.configToml="[nats]\nurl = \"nats.example.test:4222\"\n"'
expect_render "R4 an at sign in the path is not user info" "${AH[@]}" --set-json 'agentHost.configToml="[gateway]\nbase_url = \"https://gw.example.test/a@b\"\n"'
expect_render "R4 an at sign in the query is not user info" "${AH[@]}" --set-json 'agentHost.configToml="[gateway]\nbase_url = \"https://gw.example.test?a=b@c\"\n"'
expect_render "R4 an at sign in the fragment is not user info" "${AH[@]}" --set-json 'agentHost.configToml="[gateway]\nbase_url = \"https://gw.example.test#a@b\"\n"'
expect_fail "R5 metrics.addr with ServiceMonitor" "agentHost.metrics.serviceMonitor.enabled is true, and agentHost.configToml sets metrics.addr" "${AH[@]}" --set agentHost.metrics.serviceMonitor.enabled=true --set-json 'agentHost.configToml="[metrics]\naddr = \"0.0.0.0:9100\"\n"'
expect_fail "R5 metrics off with ServiceMonitor" "agentHost.metrics.serviceMonitor.enabled is true, and agentHost.configToml sets metrics.enabled = false" "${AH[@]}" --set agentHost.metrics.serviceMonitor.enabled=true --set-json 'agentHost.configToml="[metrics]\nenabled = false\n"'
expect_render "R5 metrics.addr without ServiceMonitor" "${AH[@]}" --set-json 'agentHost.configToml="[metrics]\naddr = \"0.0.0.0:9100\"\n"'
expect_fail "R6 api_key_file with apiKeySecret" "also sets gateway.api_key_file" "${AH[@]}" --set agentHost.gateway.apiKeySecret=k --set-json 'agentHost.configToml="[gateway]\nbase_url = \"https://gw.example.test\"\napi_key_file = \"/k\"\n"'
expect_fail "R6 apiKeySecret without base_url" "has no gateway.base_url" "${AH[@]}" --set agentHost.gateway.apiKeySecret=k --set-json 'agentHost.configToml="log_level = \"info\"\n"'
expect_fail "R6b configToml with [[models]]" "agentHost.configToml has [[models]]" "${AH[@]}" --set-json 'agentHost.configToml="[gateway]\nbase_url = \"https://gw.example.test\"\n[[models]]\nname = \"c\"\n"'
expect_render "R6b a comment that names [[models]] is not refused" "${AH[@]}" --set-json 'agentHost.configToml="# [[models]] moved to IAM\n[gateway]\nbase_url = \"https://gw.example.test\"\n"'
expect_fail "R6b [[models]] without apiKeySecret" "agentHost.configToml has [[models]]" "${AH[@]}" --set-json 'agentHost.configToml="[[models]]\nname = \"c\"\n"'
# SMA-986: iam.modelCredentials.recipientPublicKeySecret mounts the key and sets the env var. Process
# substitution, not a pipe into grep -q (check 13).
MC_OUT="$(render --set iam.modelCredentials.recipientPublicKeySecret=k --set iam.modelCredentials.secretVersion=v1)" || { echo "FAIL [model recipient key]: expected a successful render"; printf '%s\n' "$MC_OUT"; ec=1; MC_OUT=""; }
for want in "IAM_MODEL_CREDENTIALS__RECIPIENT_PUBLIC_KEY_FILE" "/run/secrets/paigasus/model-recipient/public-key" "mountPath: /run/secrets/paigasus/model-recipient" "secretName: \"k\"" "checksum/model-recipient-secret"; do
  if grep -qF -- "$want" < <(printf '%s' "$MC_OUT"); then echo "  ok [model recipient key]: renders $want"; else echo "FAIL [model recipient key]: no $want"; ec=1; fi
done
MC_OFF="$(render)" || { echo "FAIL [model recipient key off]: expected a successful default render"; printf '%s\n' "$MC_OFF"; ec=1; MC_OFF=""; }
if grep -qF -- "model-recipient" < <(printf '%s' "$MC_OFF"); then echo "FAIL [model recipient key off]: the default render holds model-recipient"; ec=1; else echo "  ok [model recipient key off]: the default render has no mount"; fi
# SMA-1045: agentHost.externalAgents.recipientPublicKeySecret mounts the public key into the agent
# host. The checksum is that of secretVersion, so a new version rolls the pod.
# R14 refuses the value with a tag up to 0.11.1, so these rows name a later tag.
AC=("${AH[@]}" --set agentHost.externalAgents.recipientPublicKeySecret=k --set-string agentHost.image.tag=0.12.0)
AC_OUT="$(render "${AC[@]}" --set agentHost.externalAgents.secretVersion=v1)" || { echo "FAIL [agent credential key]: expected a successful render"; printf '%s\n' "$AC_OUT"; ec=1; AC_OUT=""; }
AC_SUM="$(python3 -c 'import hashlib;print(hashlib.sha256(b"v1").hexdigest())')"
for want in "AGENT_HOST_EXTERNAL_AGENTS__RECIPIENT_PUBLIC_KEY_FILE" "/etc/paigasus/agent-credential-recipient/public-key" "mountPath: /etc/paigasus/agent-credential-recipient" "secretName: \"k\"" "checksum/agent-credential-recipient-secret: $AC_SUM"; do
  if grep -qF -- "$want" < <(printf '%s' "$AC_OUT"); then echo "  ok [agent credential key]: renders $want"; else echo "FAIL [agent credential key]: no $want"; ec=1; fi
done
# Only a YAML line counts: a comment can contain the word.
if grep -qE -- '^[^#]*subPath:' < <(printf '%s' "$AC_OUT"); then echo "FAIL [agent credential key]: the render holds subPath, so the kubelet does not update the key"; ec=1; else echo "  ok [agent credential key]: no subPath"; fi
AC_OFF="$(render "${AH[@]}")" || { echo "FAIL [agent credential key off]: expected a successful render"; printf '%s\n' "$AC_OFF"; ec=1; AC_OFF=""; }
if grep -qF -- "agent-credential-recipient" < <(printf '%s' "$AC_OFF"); then echo "FAIL [agent credential key off]: the render holds agent-credential-recipient"; ec=1; else echo "  ok [agent credential key off]: no mount"; fi
# The value of IAM does not set the value of the agent host: an older agent host refuses the setting.
AC_IAM="$(render "${AH[@]}" --set iam.modelCredentials.recipientPublicKeySecret=k)" || { echo "FAIL [agent credential key, IAM key set]: expected a successful render"; printf '%s\n' "$AC_IAM"; ec=1; AC_IAM=""; }
if grep -qF -- "agent-credential-recipient" < <(printf '%s' "$AC_IAM"); then echo "FAIL [agent credential key, IAM key set]: the render holds agent-credential-recipient"; ec=1; else echo "  ok [agent credential key, IAM key set]: no mount"; fi
AC_NULL="$(render "${AH[@]}" --set agentHost.externalAgents=null)" || { echo "FAIL [agentHost.externalAgents null (reuse-values)]: expected a successful render"; printf '%s\n' "$AC_NULL"; ec=1; AC_NULL=""; }
if grep -qF -- "agent-credential-recipient" < <(printf '%s' "$AC_NULL"); then echo "FAIL [agentHost.externalAgents null (reuse-values)]: the render holds agent-credential-recipient"; ec=1; else echo "  ok [agentHost.externalAgents null (reuse-values)]: no mount"; fi
expect_fail "externalAgents a string" "agentHost.externalAgents must be a map" --set-string agentHost.externalAgents=x
AC_TOML='agentHost.configToml="[external_agents]\nrecipient_public_key_file = \"/k\"\n"'
expect_fail "R13 the key file also in configToml" "also sets external_agents.recipient_public_key_file" "${AC[@]}" --set-json "$AC_TOML"
expect_render "R13 the key file only in configToml" "${AH[@]}" --set-json "$AC_TOML"
# R14: an agent host up to 0.11.1 refuses the unknown setting and does not start.
AC_OLD="does not know the setting"
AC_KEY=(--set agentHost.externalAgents.recipientPublicKeySecret=k)
for tag in 0.11.1 v0.11.1 0.11.1-rc.1 0.11.0 v0.11.0 0.10.1 0.11.0-rc.1 0.0.0; do
  expect_fail "agentHost R14 tag $tag" "agentHost.externalAgents.recipientPublicKeySecret is set, and the agent host image tag $tag $AC_OLD" \
    "${AC[@]}" --set-string "agentHost.image.tag=$tag"
done
# An empty tag is the appVersion. The row uses a copy of the chart with a fixed appVersion, so it does not
# change when Chart.yaml moves to a version later than 0.11.1.
AC_TMP="$(mktemp -d)"
cp -R "$CHART" "$AC_TMP/chart"
sed 's/^appVersion:.*$/appVersion: "0.11.1"/' "$CHART/Chart.yaml" >"$AC_TMP/chart/Chart.yaml"
CHART="$AC_TMP/chart" expect_fail "agentHost R14 an empty tag is the appVersion" "the agent host image tag 0.11.1 $AC_OLD" \
  "${AC[@]}" --set-string agentHost.image.tag=
rm -rf "$AC_TMP"
for tag in 0.11.2 v0.12.0 0.11.10 1.0.0 0.12.0-rc.1 dev 0.11 latest sha-0a1b2c3 0.11.0@sha256:0123; do
  expect_render "agentHost R14 tag $tag" "${AC[@]}" --set-string "agentHost.image.tag=$tag"
done
expect_render "agentHost R14 the default tag without the key" "${AH[@]}" --set agentHost.externalAgents.recipientPublicKeySecret=
expect_render "agentHost R14 does not run when disabled" "${AC_KEY[@]}"
expect_render "R6 apiKeySecret with the golden config" "${AH[@]}" --set agentHost.gateway.apiKeySecret=k
expect_fail "R7 grace equal to the floor" "agentHost.terminationGracePeriodSeconds is 42: it must be more than outbox.send_timeout_secs + 12 (42 s)" "${AH[@]}" --set agentHost.terminationGracePeriodSeconds=42
expect_render "R7 grace one over the floor" "${AH[@]}" --set agentHost.terminationGracePeriodSeconds=43
expect_fail "R7 a longer send timeout" "it must be more than outbox.send_timeout_secs + 12 (102 s)" "${AH[@]}" --set-json 'agentHost.configToml="[outbox]\nsend_timeout_secs = 90\n"'
expect_fail "R8 secretFiles not a list" "agentHost.secretFiles must be a list" "${AH[@]}" --set-string agentHost.secretFiles=x
expect_fail "R8 entry without key" "agentHost.secretFiles[0] needs name, secretName and key" "${AH[@]}" --set 'agentHost.secretFiles[0].name=a' --set 'agentHost.secretFiles[0].secretName=s'
expect_fail "R8 name not a DNS label" "agentHost.secretFiles[0].name \"Bad_Name\" is not a DNS-1123 label" "${AH[@]}" --set 'agentHost.secretFiles[0].name=Bad_Name' --set 'agentHost.secretFiles[0].secretName=s' --set 'agentHost.secretFiles[0].key=k'
expect_fail "R8 duplicate name" "agentHost.secretFiles[1].name \"a\" is already used by agentHost.secretFiles[0]" "${AH[@]}" --set 'agentHost.secretFiles[0].name=a' --set 'agentHost.secretFiles[0].secretName=s' --set 'agentHost.secretFiles[0].key=k' --set 'agentHost.secretFiles[1].name=a' --set 'agentHost.secretFiles[1].secretName=t' --set 'agentHost.secretFiles[1].key=k'
expect_fail "R8 reserved name gateway" "agentHost.secretFiles[0].name \"gateway\" is reserved" "${AH[@]}" --set 'agentHost.secretFiles[0].name=gateway' --set 'agentHost.secretFiles[0].secretName=s' --set 'agentHost.secretFiles[0].key=k'
expect_render "R1 to R8 do not run when disabled" --set agentHost.enabled=false --set-json 'agentHost.configToml="http_addr = \"x\"\n"'
expect_render "ServiceMonitor and PrometheusRule on" "${AH[@]}" --set agentHost.metrics.serviceMonitor.enabled=true --set agentHost.metrics.prometheusRule.enabled=true
expect_render "PrometheusRule on, agent host off" --set agentHost.metrics.prometheusRule.enabled=true
# SMA-911 R0 maps. A switch typed one level too high must refuse, not render nothing.
expect_fail "metrics a string" "agentHost.metrics must be a map, got string" --set-string agentHost.metrics=x
expect_fail "serviceMonitor a bool" "agentHost.metrics.serviceMonitor must be a map, got bool \"true\"; to switch it on, set agentHost.metrics.serviceMonitor.enabled" --set agentHost.metrics.serviceMonitor=true
expect_fail "prometheusRule a bool" "agentHost.metrics.prometheusRule must be a map, got bool \"true\"; to switch it on, set agentHost.metrics.prometheusRule.enabled" --set agentHost.metrics.prometheusRule=true
expect_fail "serviceMonitor.additionalLabels a string" "agentHost.metrics.serviceMonitor.additionalLabels must be a map, got string" --set-string agentHost.metrics.serviceMonitor.additionalLabels=x
expect_fail "prometheusRule.additionalLabels a string" "agentHost.metrics.prometheusRule.additionalLabels must be a map, got string" --set-string agentHost.metrics.prometheusRule.additionalLabels=x
# SMA-795. agentHost.grpcPort. "agentHost R9" and "agentHost R10" use the agent-host numbering, not
# the HTTPRoute rows above. AHG holds a configToml with grpc_addr on port 9096 and [iam]. A second
# --set-json after "${AH[@]}" wins.
AHG=(--set-json 'agentHost.configToml="grpc_addr = \"0.0.0.0:9096\"\n[iam]\ngrpc_addr = \"https://iam.example.test:9090\"\n"')
R9='agentHost.grpcPort must be an integer from 1 to 65535 and not 8086'
R10='agentHost.configToml has no grpc_addr with that port'
R10L='is a loopback address, so the console cannot reach it'
R10S='must be an IPv4 literal or a bracketed IPv6 literal with a port'
expect_fail "agentHost R9 a string" "$R9" "${AH[@]}" "${AHG[@]}" --set-string agentHost.grpcPort=abc
expect_fail "agentHost R9 not integral" "$R9" "${AH[@]}" "${AHG[@]}" --set agentHost.grpcPort=9096.5
expect_fail "agentHost R9 zero" "$R9" "${AH[@]}" "${AHG[@]}" --set agentHost.grpcPort=0
expect_fail "agentHost R9 above 65535" "$R9" "${AH[@]}" "${AHG[@]}" --set agentHost.grpcPort=65536
expect_fail "agentHost R9 the http port" "$R9" "${AH[@]}" "${AHG[@]}" --set agentHost.grpcPort=8086
expect_fail "agentHost R9 the metrics port" "$R9" "${AH[@]}" --set-json 'agentHost.configToml="grpc_addr = \"0.0.0.0:9096\"\nmetrics.addr = \"0.0.0.0:9096\"\n[iam]\ngrpc_addr = \"https://iam.example.test:9090\"\n"' --set agentHost.grpcPort=9096
expect_render "agentHost grpcPort next to another metrics port" "${AH[@]}" --set-json 'agentHost.configToml="grpc_addr = \"0.0.0.0:9096\"\nmetrics.addr = \"0.0.0.0:9097\"\n[iam]\ngrpc_addr = \"https://iam.example.test:9090\"\n"' --set agentHost.grpcPort=9096
expect_fail "agentHost R10 no grpc_addr" "$R10" "${AH[@]}" --set agentHost.grpcPort=9096
expect_fail "agentHost R10 another port" "$R10" "${AH[@]}" "${AHG[@]}" --set agentHost.grpcPort=9097
expect_fail "agentHost R10 grpc_addr only inside a table" "$R10" "${AH[@]}" --set-json 'agentHost.configToml="[iam]\ngrpc_addr = \"0.0.0.0:9096\"\n"' --set agentHost.grpcPort=9096
expect_fail "agentHost R10 grpc_addr an integer" "$R10" "${AH[@]}" --set-json 'agentHost.configToml="grpc_addr = 9096\n[iam]\ngrpc_addr = \"https://iam.example.test:9090\"\n"' --set agentHost.grpcPort=9096
expect_fail "agentHost R10 grpc_addr a longer port" "$R10" "${AH[@]}" --set-json 'agentHost.configToml="grpc_addr = \"0.0.0.0:19096\"\n[iam]\ngrpc_addr = \"https://iam.example.test:9090\"\n"' --set agentHost.grpcPort=9096
expect_fail "agentHost R10 loopback 127.0.0.1" "$R10L" "${AH[@]}" --set-json 'agentHost.configToml="grpc_addr = \"127.0.0.1:9096\"\n[iam]\ngrpc_addr = \"https://iam.example.test:9090\"\n"' --set agentHost.grpcPort=9096
expect_fail "agentHost R10 loopback localhost" "$R10L" "${AH[@]}" --set-json 'agentHost.configToml="grpc_addr = \"localhost:9096\"\n[iam]\ngrpc_addr = \"https://iam.example.test:9090\"\n"' --set agentHost.grpcPort=9096
expect_fail "agentHost R10 loopback [::1]" "$R10L" "${AH[@]}" --set-json 'agentHost.configToml="grpc_addr = \"[::1]:9096\"\n[iam]\ngrpc_addr = \"https://iam.example.test:9090\"\n"' --set agentHost.grpcPort=9096
expect_fail "agentHost R10 grpc_addr a named host" "$R10S" "${AH[@]}" --set-json 'agentHost.configToml="grpc_addr = \"agent-host.example.test:9096\"\n[iam]\ngrpc_addr = \"https://iam.example.test:9090\"\n"' --set agentHost.grpcPort=9096
expect_fail "agentHost R10 grpc_addr an IPv4 octet above 255" "$R10S" "${AH[@]}" --set-json 'agentHost.configToml="grpc_addr = \"999.999.999.999:9096\"\n[iam]\ngrpc_addr = \"https://iam.example.test:9090\"\n"' --set agentHost.grpcPort=9096
expect_render "agentHost grpcPort with a bracketed IPv6 any address" "${AH[@]}" --set-json 'agentHost.configToml="grpc_addr = \"[::]:9096\"\n[iam]\ngrpc_addr = \"https://iam.example.test:9090\"\n"' --set agentHost.grpcPort=9096
expect_render "agentHost grpcPort with a matching grpc_addr" "${AH[@]}" "${AHG[@]}" --set agentHost.grpcPort=9096
expect_render "agentHost grpcPort null (reuse-values)" "${AH[@]}" --set agentHost.grpcPort=null
expect_render "agentHost R9 and R10 do not run when disabled" --set agentHost.enabled=false --set agentHost.grpcPort=8086

# SMA-799. The agents zone. It has no backend of its own: its service entry is the HTTP address of the
# agent host. It needs the iam zone, agentHost.enabled and agentHost.grpcPort, and each refusal names
# the missing value. AGZ holds the zone on, with a valid agent host. A release made before the zone
# existed has no zones.agents key under --reuse-values (`--set zones.agents=null` makes that shape).
AGZ=(--set zones.agents.enabled=true "${AH[@]}" "${AHG[@]}" --set agentHost.grpcPort=9096)
expect_render "agents zone on" "${AGZ[@]}"
expect_fail "agents zone without the iam zone" "the agents zone requires the iam zone (zones.iam.enabled)" \
  "${AGZ[@]}" --set zones.iam.enabled=false
expect_fail "agents zone without agentHost.enabled" "the agents zone requires agentHost.enabled" \
  --set zones.agents.enabled=true
expect_fail "agents zone with agentHost.enabled false" "the agents zone requires agentHost.enabled" \
  "${AGZ[@]}" --set agentHost.enabled=false
expect_fail "agents zone without agentHost.grpcPort" "the agents zone requires agentHost.grpcPort" \
  --set zones.agents.enabled=true "${AH[@]}"
expect_fail "agents zone with agentHost.grpcPort null" "the agents zone requires agentHost.grpcPort" \
  "${AGZ[@]}" --set agentHost.grpcPort=null
expect_render "agents zone key absent (reuse-values)" --set zones.agents=null
expect_render "agents zone off, agent host and grpc on" "${AH[@]}" "${AHG[@]}" --set agentHost.grpcPort=9096
expect_render "agents zone off needs no agentHost" --set zones.agents.enabled=false

# A numeric secretFiles name passes R8 (it uses toString) and must render as the text 12.
if out="$(render "${AH[@]}" --set 'agentHost.secretFiles[0].name=12' --set 'agentHost.secretFiles[0].secretName=s' --set 'agentHost.secretFiles[0].key=k')" \
    && case "$out" in *'name: secret-12'*) true ;; *) false ;; esac \
    && case "$out" in *'%!s'*) false ;; *) true ;; esac; then
  echo "  ok [R8 numeric secretFiles name renders secret-12]"
else
  echo "FAIL [R8 numeric secretFiles name renders secret-12]"; printf '%s\n' "$out"; ec=1
fi

# SMA-930. oidc.assumeEmailVerified must be a boolean. The string "true" is refused, because the
# issuer entry would then hold a value that IAM reads as a string.
expect_fail "assumeEmailVerified a string" "oidc.assumeEmailVerified must be true or false" \
  --set-string oidc.assumeEmailVerified=true
expect_render "assumeEmailVerified true" \
  --set oidc.assumeEmailVerified=true

# SMA-972 (spec § 6.4). zones.iam.backend.grpcTls. Each needle is a phrase of one message only.
GT=zones.iam.backend.grpcTls
TLS=(--set "$GT.existingSecret=iam-grpc-tls")
CA=("${TLS[@]}" --set "$GT.caBundle.existingConfigMap=iam-ca")
# G1. The types. A scalar grpcTls would render plain text with no error.
expect_fail "grpcTls a string" "$GT must be a map with the keys existingSecret and caBundle, got string" \
  --set-string "$GT=iam-grpc-tls"
expect_fail "grpcTls false" "$GT must be a map with the keys existingSecret and caBundle, got bool" \
  --set "$GT=false"
expect_fail "grpcTls an empty string" "$GT must be a map with the keys existingSecret and caBundle, got string" \
  --set-string "$GT="
expect_fail "grpcTls a list" "$GT must be a map with the keys existingSecret and caBundle, got slice" \
  --set-json "$GT=[\"iam-grpc-tls\"]"
expect_fail "caBundle a string" "$GT.caBundle must be a map with the keys existingConfigMap, existingSecret, key and version, got string" \
  "${TLS[@]}" --set-string "$GT.caBundle=iam-ca"
expect_fail "caBundle an empty string" "$GT.caBundle must be a map with the keys existingConfigMap, existingSecret, key and version, got string" \
  "${TLS[@]}" --set-string "$GT.caBundle="
expect_fail "grpcTls.existingSecret a number" "$GT.existingSecret must be a string, got int64" \
  --set "$GT.existingSecret=1"
expect_fail "grpcTls.existingSecret a map" "$GT.existingSecret must be a string, got map" \
  --set "$GT.existingSecret.name=iam-grpc-tls"
for k in existingConfigMap existingSecret key; do
  expect_fail "caBundle.$k a number" "$GT.caBundle.$k must be a string, got int64" \
    "${TLS[@]}" --set "$GT.caBundle.$k=1"
done
expect_fail "caBundle.version a bool" "$GT.caBundle.version must be a string or a number, got bool" \
  "${CA[@]}" --set "$GT.caBundle.version=true"
expect_fail "caBundle.version a map" "$GT.caBundle.version must be a string or a number, got map" \
  "${CA[@]}" --set "$GT.caBundle.version.a=1"
expect_render "caBundle.version a number" "${CA[@]}" --set "$GT.caBundle.version=2"
expect_render "caBundle.version a number with a fraction" "${CA[@]}" --set-json "$GT.caBundle.version=2.5"
expect_render "grpcTls null" --set "$GT=null"
expect_render "caBundle null" "${TLS[@]}" --set "$GT.caBundle=null"
expect_render "grpcTls with each value null" --set "$GT.existingSecret=null" \
  --set "$GT.caBundle.existingConfigMap=null" --set "$GT.caBundle.existingSecret=null" \
  --set "$GT.caBundle.key=null" --set "$GT.caBundle.version=null"
# The rows T13 to T16 of ca-bundle.sh check that an absent or nil caBundle.key gives ca.crt.
# A typo in a key name would render plain text, or leave out the CA, with no error.
expect_fail "grpcTls unknown key" "$GT has the unknown key \"existingsecret\"; the allowed keys are existingSecret and caBundle" \
  --set "$GT.existingsecret=iam-grpc-tls"
expect_fail "caBundle unknown key" "$GT.caBundle has the unknown key \"existingConfigmap\"; the allowed keys are existingConfigMap, existingSecret, key and version" \
  "${TLS[@]}" --set "$GT.caBundle.existingConfigmap=iam-ca"
# G2. A CA source and plain text. These two rows are the guard that a CA setting never renders with
# an http: address. A console with that pair fails on each IAM call.
expect_fail "CA ConfigMap without a certificate" "$GT.caBundle.existingConfigMap is set, and $GT.existingSecret is empty" \
  --set "$GT.caBundle.existingConfigMap=iam-ca"
expect_fail "CA Secret without a certificate" "$GT.caBundle.existingSecret is set, and $GT.existingSecret is empty" \
  --set "$GT.caBundle.existingSecret=iam-ca"
# G3. Both sources.
expect_fail "both CA sources" "$GT.caBundle sets existingConfigMap and existingSecret" \
  "${CA[@]}" --set "$GT.caBundle.existingSecret=iam-ca"
# G4. The key. tls.key would put the private key of IAM into every console pod.
for src in existingConfigMap existingSecret; do
  expect_fail "CA key empty, $src" "$GT.caBundle.key is empty while $GT.caBundle.$src is set" \
    "${TLS[@]}" --set "$GT.caBundle.$src=iam-grpc-tls" --set "$GT.caBundle.key="
  expect_fail "CA key blank, $src" "$GT.caBundle.key is empty while $GT.caBundle.$src is set" \
    "${TLS[@]}" --set "$GT.caBundle.$src=iam-grpc-tls" --set-string "$GT.caBundle.key=  "
  expect_fail "CA key tls.key, $src" "$GT.caBundle.key is tls.key" \
    "${TLS[@]}" --set "$GT.caBundle.$src=iam-grpc-tls" --set "$GT.caBundle.key=tls.key"
done
for k in certs/ca.crt ../tls.key ./tls.key .. . ..ca.crt "ca crt" " tls.key" "$(printf '%0254d' 0)"; do
  expect_fail "CA key not a key name: ${k:0:12}" "$GT.caBundle.key is not a valid key of a Secret or a ConfigMap" \
    "${CA[@]}" --set-string "$GT.caBundle.key=$k"
done
expect_render "CA key with each legal character" "${CA[@]}" --set-string "$GT.caBundle.key=.Iam_Root-1.pem"
expect_render "CA key empty with no source" --set "$GT.caBundle.key="
# G5. extraEnv. The bare name needs its own check (env.sh row B6 pins the reserved list). figment
# ignores the case of an env name.
EE='zones.iam.backend.extraEnv[0]'
expect_fail "extraEnv sets the TLS certificate path" "the chart sets IAM_GRPC_TLS__CERT_PATH itself" \
  --set "$EE.name=IAM_GRPC_TLS__CERT_PATH" --set "$EE.value=/x"
expect_fail "extraEnv sets the TLS key path" "the chart sets IAM_GRPC_TLS__KEY_PATH itself" \
  --set "$EE.name=IAM_GRPC_TLS__KEY_PATH" --set "$EE.value=/x"
expect_fail "extraEnv sets the TLS table" "extraEnv[0] sets IAM_GRPC_TLS, which IAM reads as the whole grpc_tls table" \
  --set "$EE.name=IAM_GRPC_TLS" --set "$EE.value=x"
expect_fail "extraEnv sets the TLS table in lower case" "extraEnv[0] sets IAM_GRPC_TLS, which IAM reads as the whole grpc_tls table" \
  --set "$EE.name=iam_grpc_tls" --set "$EE.value=x"
for n in iam_grpc_tls__cert_path IAM_GRPC_TLS__cert_path; do
  expect_fail "extraEnv sets the TLS certificate path as $n" "extraEnv[0].name is \"$n\": the chart sets IAM_GRPC_TLS__CERT_PATH itself" \
    --set "$EE.name=$n" --set "$EE.value=/x"
done
expect_fail "extraEnv sets the TLS key path in lower case" "extraEnv[0].name is \"iam_grpc_tls__key_path\": the chart sets IAM_GRPC_TLS__KEY_PATH itself" \
  --set "$EE.name=iam_grpc_tls__key_path" --set "$EE.value=/x"
expect_render "extraEnv name that only starts like the TLS table" \
  --set "$EE.name=IAM_GRPC_TLSX" --set "$EE.value=x"

# SMA-972 (spec § 6.4). agentHost R11: iam.grpc_addr names the IAM Service of this chart. The
# release is t and the namespace is default, so the Service is t-paigasus-iam-backend.
# ah_iam <text below [iam]> sets IAM_CFG to the --set-json flag. A double quote in the text must be \".
ah_iam() { IAM_CFG=(--set-json "agentHost.configToml=\"[iam]\\n$1\\n\""); }
# ah_addr <grpc_addr> [mode] [more keys of the tls table]
ah_addr() { ah_iam "grpc_addr = \\\"$1\\\"\\ntls = { mode = \\\"${2:-tls}\\\"${3:-} }"; }
SVC=t-paigasus-iam-backend
CA_FILE=', ca_cert_path = \"/etc/paigasus/iam-grpc-ca/ca.crt\"'
R11S='iam.grpc_addr names the IAM Service of this chart without the https:// scheme'
R11T='iam.grpc_addr names the IAM Service of this chart with https://, and zones.iam.backend.grpcTls.existingSecret is empty'
R11P='iam.grpc_addr names the IAM Service of this chart with another port than zones.iam.backend.grpcPort'
R11M='iam.grpc_addr names the IAM Service of this chart, and iam.tls has mode = "loopback_insecure"'
R11C='iam.grpc_addr names the IAM Service of this chart, zones.iam.backend.grpcTls.caBundle names a CA, and iam.tls has no ca_cert_path'
R11F='iam.tls.ca_cert_path is under /etc/paigasus/iam-grpc-ca, and zones.iam.backend.grpcTls.caBundle names no CA'
R11K='iam.tls.ca_cert_path is not the file that zones.iam.backend.grpcTls.caBundle.key mounts. Set ca_cert_path'
for host in "$SVC" "$SVC.default" "$SVC.default.svc" "$SVC.default.svc.cluster.local" \
  "$SVC." "$SVC.default.svc.cluster.local." T-Paigasus-IAM-Backend.Default.SVC; do
  ah_addr "http://$host:9090"
  expect_fail "agentHost R11 http, $host" "$R11S" "${AH[@]}" "${IAM_CFG[@]}" "${TLS[@]}"
  ah_addr "https://$host:9090"
  expect_fail "agentHost R11 https without grpcTls, $host" "$R11T" "${AH[@]}" "${IAM_CFG[@]}"
  expect_render "agentHost R11 correct address, $host" "${AH[@]}" "${IAM_CFG[@]}" "${TLS[@]}"
  ah_addr "https://$host:9443"
  expect_fail "agentHost R11 another port, $host" "$R11P" "${AH[@]}" "${IAM_CFG[@]}" "${TLS[@]}"
done
for addr in "HTTP://$SVC:9090" "http://$SVC:9090/" "$SVC:9090"; do
  ah_addr "$addr"
  expect_fail "agentHost R11 not https, $addr" "$R11S" "${AH[@]}" "${IAM_CFG[@]}" "${TLS[@]}"
done
ah_addr "http://$SVC:9090" loopback_insecure
expect_fail "agentHost R11 http without grpcTls" "$R11S" "${AH[@]}" "${IAM_CFG[@]}"
for addr in "https://$SVC" "https://$SVC/" "https://$SVC:" "https://$SVC:19090" "https://$SVC:909"; do
  ah_addr "$addr"
  expect_fail "agentHost R11 wrong port, $addr" "$R11P" "${AH[@]}" "${IAM_CFG[@]}" "${TLS[@]}"
done
for addr in "HTTPS://$SVC:9090" "https://$SVC:9090/"; do
  ah_addr "$addr"
  expect_render "agentHost R11 correct address, $addr" "${AH[@]}" "${IAM_CFG[@]}" "${TLS[@]}"
done
ah_addr "https://$SVC:9443"
expect_render "agentHost R11 follows grpcPort" "${AH[@]}" "${IAM_CFG[@]}" "${TLS[@]}" --set zones.iam.backend.grpcPort=9443
for mode in loopback_insecure LOOPBACK_INSECURE; do
  ah_addr "https://$SVC:9090" "$mode"
  expect_fail "agentHost R11 mode $mode" "$R11M" "${AH[@]}" "${IAM_CFG[@]}" "${TLS[@]}"
done
ah_addr "https://$SVC:9090"
expect_fail "agentHost R11 caBundle without ca_cert_path" "$R11C" "${AH[@]}" "${IAM_CFG[@]}" "${CA[@]}"
expect_fail "agentHost R11 caBundle Secret without ca_cert_path" "$R11C" "${AH[@]}" "${IAM_CFG[@]}" "${TLS[@]}" --set "$GT.caBundle.existingSecret=iam-grpc-tls"
ah_addr "https://$SVC:9090" tls ', ca_cert_path = \"\"'
expect_fail "agentHost R11 caBundle with an empty ca_cert_path" "$R11C" "${AH[@]}" "${IAM_CFG[@]}" "${CA[@]}"
ah_addr "https://$SVC:9090" tls "$CA_FILE"
expect_render "agentHost R11 caBundle with ca_cert_path" "${AH[@]}" "${IAM_CFG[@]}" "${CA[@]}"
expect_fail "agentHost R11 ca_cert_path with another file name" "$R11K = \"/etc/paigasus/iam-grpc-ca/root.pem\"" \
  "${AH[@]}" "${IAM_CFG[@]}" "${CA[@]}" --set "$GT.caBundle.key=root.pem"
ah_addr https://iam.example.test:9090 tls ', ca_cert_path = \"/etc/paigasus/iam-grpc-ca\"'
expect_fail "agentHost R11 another IAM, ca_cert_path is the directory" "$R11K = \"/etc/paigasus/iam-grpc-ca/ca.crt\"" \
  "${AH[@]}" "${IAM_CFG[@]}" "${CA[@]}"
ah_addr "https://$SVC:9090" tls "$CA_FILE"
expect_fail "agentHost R11 ca_cert_path without caBundle" "$R11F" "${AH[@]}" "${IAM_CFG[@]}" "${TLS[@]}"
# An IAM outside the chart. Only the ca_cert_path rule applies to it.
ah_addr https://iam.example.test:9090 tls "$CA_FILE"
expect_fail "agentHost R11 another IAM, ca_cert_path without caBundle" "$R11F" "${AH[@]}" "${IAM_CFG[@]}"
ah_addr https://iam.example.test:9090 tls ', ca_cert_path = \"/etc/paigasus/x/..//iam-grpc-ca/ca.crt\"'
expect_fail "agentHost R11 ca_cert_path in another spelling" "$R11F" "${AH[@]}" "${IAM_CFG[@]}"
ah_addr https://iam.example.test:9090 tls ', ca_cert_path = \"/etc/paigasus/iam-grpc-ca-other/ca.crt\"'
expect_render "agentHost R11 ca_cert_path in another directory" "${AH[@]}" "${IAM_CFG[@]}"
expect_render "agentHost R11 ca_cert_path in another directory, with caBundle" "${AH[@]}" "${IAM_CFG[@]}" "${CA[@]}"
for addr in https://iam.example.test:9090 "https://$SVC.other.svc:9090" "https://x-$SVC:9090" \
  "https://$SVC.example.test:443" "https://iam.example.test/$SVC:9090"; do
  ah_addr "$addr"
  expect_render "agentHost R11 another IAM, $addr" "${AH[@]}" "${IAM_CFG[@]}"
  expect_render "agentHost R11 another IAM with the CA on, $addr" "${AH[@]}" "${IAM_CFG[@]}" "${CA[@]}"
done
ah_addr http://127.0.0.1:9090 loopback_insecure
expect_render "agentHost R11 a loopback IAM" "${AH[@]}" "${IAM_CFG[@]}"
# The names follow the release name and the namespace. A long release name is shortened.
ah_addr "http://$SVC.team-a:9090"
expect_fail "agentHost R11 the release namespace" "$R11S" "${AH[@]}" "${IAM_CFG[@]}" "${TLS[@]}" --namespace team-a
ah_addr http://a23456789-b23456789-c23456789-d23456789-e23456789-f-iam-backend:9090
RELEASE=a23456789-b23456789-c23456789-d23456789-e23456789-f \
  expect_fail "agentHost R11 a shortened Service name" "$R11S" "${AH[@]}" "${IAM_CFG[@]}" "${TLS[@]}"
# A missing or wrong type in configToml is for the agent host to refuse. It must not stop the template.
for text in '' 'grpc_addr = 9090' 'tls = \"tls\"' "grpc_addr = \\\"https://$SVC:9090\\\"" \
  "grpc_addr = \\\"https://$SVC:9090\\\"\\ntls = \\\"loopback_insecure\\\"" \
  "grpc_addr = \\\"https://$SVC:9090\\\"\\ntls = { mode = 1, ca_cert_path = 2 }" 'grpc_addr = [\"x\"]\ntls = [1]'; do
  ah_iam "$text"
  expect_render "agentHost R11 odd [iam]: $text" "${AH[@]}" "${IAM_CFG[@]}" "${TLS[@]}"
done
expect_render "agentHost R11 iam a string" "${AH[@]}" "${TLS[@]}" --set-json 'agentHost.configToml="iam = \"x\"\n"'
expect_render "agentHost R11 iam a list of tables" "${AH[@]}" "${TLS[@]}" --set-json 'agentHost.configToml="[[iam]]\ngrpc_addr = \"x\"\n"'
ah_addr "http://$SVC:9090"
expect_render "agentHost R11 does not run when disabled" "${IAM_CFG[@]}"
# No message shows configToml or the value of an extraEnv entry.
ah_iam "grpc_addr = \\\"http://$SVC:9090/s3cr3t\\\"\\ntls = { mode = \\\"tls\\\" }\\n[x]\\ny = \\\"s3cr3t\\\""
for args in agent env; do
  if [ "$args" = agent ]; then WANT="$R11S"; NOSECRET=("${AH[@]}" "${IAM_CFG[@]}" "${TLS[@]}"); else WANT="extraEnv[0] sets IAM_GRPC_TLS, which"; NOSECRET=(--set "$EE.name=IAM_GRPC_TLS" --set "$EE.value=s3cr3t"); fi
  if out="$(render "${NOSECRET[@]}")"; then
    echo "FAIL [no secret in the message, $args]: rendered, expected a refusal"; ec=1
  else
    case "$out" in
      *s3cr3t*) echo "FAIL [no secret in the message, $args]: the message shows the value"; ec=1 ;;
      *"$WANT"*) echo "  ok [no secret in the message, $args]" ;;
      *) echo "FAIL [no secret in the message, $args]: refused, but not with \"$WANT\""; printf '%s\n' "$out"; ec=1 ;;
    esac
  fi
done

# SMA-1064. agentHost R12: agentHost.grpcTls. The block rules are the ones of G1 to G4 above, in one
# shared template, so these rows check each rule once with the path and the server name of this block.
AT=agentHost.grpcTls
AHG=(--set agentHost.enabled=true --set agentHost.database.existingSecret=ah-db --set agentHost.grpcPort=9096
  --set-json 'agentHost.configToml="grpc_addr = \"0.0.0.0:9096\"\n"')
# The tag: the chart refuses TLS with an agent host that has no TLS listener (0.10.1 and earlier).
ATLS=("${AHG[@]}" --set "$AT.existingSecret=ah-tls" --set-string agentHost.image.tag=0.11.0)
expect_render "agentHost R12 a certificate" "${ATLS[@]}"
expect_render "agentHost R12 a certificate and a CA" "${ATLS[@]}" --set "$AT.caBundle.existingConfigMap=ah-ca"
expect_render "agentHost R12 null" "${AHG[@]}" --set "$AT=null"
expect_fail "agentHost R12 a string" "$AT must be a map with the keys existingSecret and caBundle, got string" \
  "${AHG[@]}" --set-string "$AT=ah-tls"
expect_fail "agentHost R12 caBundle a string" "$AT.caBundle must be a map with the keys existingConfigMap, existingSecret, key and version, got string" \
  "${ATLS[@]}" --set-string "$AT.caBundle=ah-ca"
expect_fail "agentHost R12 existingSecret a number" "$AT.existingSecret must be a string, got int64" \
  "${AHG[@]}" --set "$AT.existingSecret=1"
expect_fail "agentHost R12 version a bool" "$AT.caBundle.version must be a string or a number, got bool" \
  "${ATLS[@]}" --set "$AT.caBundle.version=true"
expect_fail "agentHost R12 unknown key" "$AT has the unknown key \"secretName\"; the allowed keys are existingSecret and caBundle" \
  "${AHG[@]}" --set "$AT.secretName=ah-tls"
expect_fail "agentHost R12 caBundle unknown key" "$AT.caBundle has the unknown key \"configMap\"" \
  "${ATLS[@]}" --set "$AT.caBundle.configMap=ah-ca"
for src in existingConfigMap existingSecret; do
  expect_fail "agentHost R12 a CA without a certificate, $src" "$AT.caBundle.$src is set, and $AT.existingSecret is empty: the agent host then serves plain text" \
    "${AHG[@]}" --set "$AT.caBundle.$src=ah-ca"
  expect_fail "agentHost R12 CA key empty, $src" "$AT.caBundle.key is empty while $AT.caBundle.$src is set" \
    "${ATLS[@]}" --set "$AT.caBundle.$src=ah-ca" --set "$AT.caBundle.key="
  expect_fail "agentHost R12 CA key tls.key, $src" "$AT.caBundle.key is tls.key: that key holds the private key of the agent host" \
    "${ATLS[@]}" --set "$AT.caBundle.$src=ah-tls" --set "$AT.caBundle.key=tls.key"
done
expect_fail "agentHost R12 both CA sources" "$AT.caBundle sets existingConfigMap and existingSecret. The clients of the agent host trust one CA source" \
  "${ATLS[@]}" --set "$AT.caBundle.existingConfigMap=ah-ca" --set "$AT.caBundle.existingSecret=ah-ca"
expect_fail "agentHost R12 CA key with a slash" "$AT.caBundle.key is not a valid key of a Secret or a ConfigMap" \
  "${ATLS[@]}" --set "$AT.caBundle.existingConfigMap=ah-ca" --set-string "$AT.caBundle.key=../ca.crt"
expect_fail "agentHost R12 without grpcPort" "$AT.existingSecret is set, and agentHost.grpcPort is not" \
  "${AH[@]}" --set "$AT.existingSecret=ah-tls"
# [grpc_tls] in configToml: the listener would serve TLS, and the consoles would get an http address.
AT_CFG=(--set-json 'agentHost.configToml="grpc_addr = \"0.0.0.0:9096\"\n[grpc_tls]\ncert_path = \"/s3cr3t.crt\"\nkey_path = \"/x.key\"\n"')
expect_fail "agentHost R12 grpc_tls in configToml" "agentHost.configToml has [grpc_tls]" "${AHG[@]}" "${AT_CFG[@]}"
expect_fail "agentHost R12 grpc_tls in configToml and the value" "agentHost.configToml has [grpc_tls]" "${ATLS[@]}" "${AT_CFG[@]}"
# A near name of grpc_tls: the agent host ignores an unknown section, and serves plain text.
for near in grpc-tls grpcTls GRPC_TLS grpc_tsl grcp_tls tls_grpc grpc_ssl grpc_tl grpc; do
  expect_fail "agentHost R12 near name $near" "agentHost.configToml has the top-level key \"$near\"" "${AHG[@]}" \
    --set-json "agentHost.configToml=\"grpc_addr = \\\"0.0.0.0:9096\\\"\n[$near]\ncert_path = \\\"/x.crt\\\"\n\""
done
expect_fail "agentHost R12 near name grpc_tls_cert_path" "agentHost.configToml has the top-level key \"grpc_tls_cert_path\"" "${AHG[@]}" \
  --set-json 'agentHost.configToml="grpc_addr = \"0.0.0.0:9096\"\ngrpc_tls_cert_path = \"/x.crt\"\n"'
# Not near: another unknown key is not the business of R12.
expect_render "agentHost R12 another key" "${AHG[@]}" \
  --set-json 'agentHost.configToml="grpc_addr = \"0.0.0.0:9096\"\n[tools]\nx = 1\n[screen]\nadapter = \"allow_all\"\n"'
# An agent host that has no TLS listener ignores the two variables, and serves plain text.
OLD_TAG="has no TLS on its gRPC port"
# The default tag has the listener since 0.11.0.
expect_render "agentHost R12 the default tag" "${AHG[@]}" --set "$AT.existingSecret=ah-tls"
for tag in 0.10.1 v0.10.1 0.10.0 0.9.12 0.10.1-rc.1 0.0.0; do
  expect_fail "agentHost R12 tag $tag" "agentHost.grpcTls.existingSecret is set, and the agent host image tag $tag $OLD_TAG" \
    "${ATLS[@]}" --set-string "agentHost.image.tag=$tag"
done
# The copy of the chart has a fixed appVersion, as in the R14 row. So Chart.yaml can move to any version.
AT_TMP="$(mktemp -d)"
cp -R "$CHART" "$AT_TMP/chart"
sed 's/^appVersion:.*$/appVersion: "0.10.1"/' "$CHART/Chart.yaml" >"$AT_TMP/chart/Chart.yaml"
CHART="$AT_TMP/chart" expect_fail "agentHost R12 an empty tag is the appVersion" "the agent host image tag 0.10.1 $OLD_TAG" \
  "${ATLS[@]}" --set-string agentHost.image.tag=
rm -rf "$AT_TMP"
for tag in 0.10.2 v0.11.0 0.10.10 1.0.0 0.11.0-rc.1 dev 0.10 latest sha-0a1b2c3 0.10.1@sha256:0123; do
  expect_render "agentHost R12 tag $tag" "${ATLS[@]}" --set-string "agentHost.image.tag=$tag"
done
expect_render "agentHost R12 an old tag without TLS" "${AHG[@]}" --set-string agentHost.image.tag=0.10.1
expect_render "agentHost R12 does not run when disabled" --set "$AT.existingSecret=ah-tls"

# SMA-1159. zones.gateway.backend.grpcUrl and grpcTls: the console's address of the gateway gRPC
# listener. The chart does not run that server, so grpcTls holds only the CA of the clients.
GW=zones.gateway.backend
GWZ=(--set zones.gateway.enabled=true --set "$GW.url=http://gw.example.test:8088")
GWS=("${GWZ[@]}" --set "$GW.grpcUrl=https://gw.example.test:8089")
expect_render "gateway grpc an address" "${GWS[@]}"
expect_render "gateway grpc a CA" "${GWS[@]}" --set "$GW.grpcTls.caBundle.existingConfigMap=gw-ca"
expect_render "gateway grpc a plain address" "${GWZ[@]}" --set "$GW.grpcUrl=http://gw.example.test:8089"
expect_render "gateway grpc null" "${GWZ[@]}" --set "$GW.grpcUrl=null" --set "$GW.grpcTls=null"
expect_render "gateway grpc does not run for a zone that is off" --set zones.gateway.enabled=false --set "$GW.grpcUrl=nonsense"
# The list is shared with a test of the console, so the two rules cannot drift.
while IFS=$'\t' read -r verdict _ url <&3; do
  case "$verdict" in
    ok) expect_render "gateway grpc address $url" "${GWZ[@]}" --set-string "$GW.grpcUrl=$url" ;;
    refuse) expect_fail "gateway grpc address $url" "$GW.grpcUrl must be an address of the form" \
      "${GWZ[@]}" --set-string "$GW.grpcUrl=$url" ;;
    *) echo "FAIL [gateway grpc list]: unknown verdict $verdict"; ec=1 ;;
  esac
done 3< <(grep -v '^#' "$HERE/gateway-grpc-urls.txt")
expect_fail "gateway grpc address a number" "$GW.grpcUrl must be a string, got int64" \
  "${GWZ[@]}" --set "$GW.grpcUrl=1"
expect_fail "gateway grpc a CA with no address" "$GW.grpcTls.caBundle.existingConfigMap is set, and $GW.grpcUrl is not an https address" \
  "${GWZ[@]}" --set "$GW.grpcTls.caBundle.existingConfigMap=gw-ca"
expect_fail "gateway grpc a CA with a plain address" "$GW.grpcTls.caBundle.existingSecret is set, and $GW.grpcUrl is not an https address" \
  "${GWZ[@]}" --set "$GW.grpcUrl=http://gw.example.test:8089" --set "$GW.grpcTls.caBundle.existingSecret=gw-ca"
expect_fail "gateway grpc two CA sources" "$GW.grpcTls.caBundle sets existingConfigMap and existingSecret" \
  "${GWS[@]}" --set "$GW.grpcTls.caBundle.existingConfigMap=a" --set "$GW.grpcTls.caBundle.existingSecret=b"
expect_fail "gateway grpc key tls.key" "$GW.grpcTls.caBundle.key is tls.key" \
  "${GWS[@]}" --set "$GW.grpcTls.caBundle.existingSecret=gw-tls" --set "$GW.grpcTls.caBundle.key=tls.key"
expect_fail "gateway grpc key empty" "$GW.grpcTls.caBundle.key is not a valid key" \
  "${GWS[@]}" --set "$GW.grpcTls.caBundle.existingConfigMap=gw-ca" --set-string "$GW.grpcTls.caBundle.key="
expect_fail "gateway grpc key a path" "$GW.grpcTls.caBundle.key is not a valid key" \
  "${GWS[@]}" --set "$GW.grpcTls.caBundle.existingConfigMap=gw-ca" --set-string "$GW.grpcTls.caBundle.key=../ca"
expect_fail "gateway grpc unknown key" "$GW.grpcTls has the unknown key \"existingSecret\"; the only key is caBundle" \
  "${GWS[@]}" --set "$GW.grpcTls.existingSecret=gw-tls"
expect_fail "gateway grpc unknown caBundle key" "$GW.grpcTls.caBundle has the unknown key \"configMap\"" \
  "${GWS[@]}" --set "$GW.grpcTls.caBundle.configMap=gw-ca"
expect_fail "gateway grpc grpcTls a string" "$GW.grpcTls must be a map with the key caBundle, got string" \
  "${GWS[@]}" --set-string "$GW.grpcTls=gw-ca"
expect_fail "gateway grpc caBundle a string" "$GW.grpcTls.caBundle must be a map with the keys existingConfigMap, existingSecret, key and version, got string" \
  "${GWS[@]}" --set-string "$GW.grpcTls.caBundle=gw-ca"

expect_render "iam only" --set zones.gateway.enabled=false
expect_render "iam and gateway" --set zones.gateway.enabled=true \
  --set zones.gateway.backend.url=http://gw.example.test:8088

if [ "$ec" -eq 0 ]; then echo "== chart refusals OK =="; fi
exit "$ec"
