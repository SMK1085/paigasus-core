#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# SMA-513 PR 3 — the kind job. One cluster, the chart installed the way an operator installs it,
# and the Playwright specs against a real ingress
# (docs/superpowers/specs/2026-09-23-sma-513-pr3-kind-chart-job-design.md).
#
#   run.sh up              kind cluster, Traefik, a throwaway CA and two leaves, a second CA and the
#                          leaf of the IAM gRPC port (SMA-972), the CoreDNS hosts block, Postgres with
#                          the databases iam and agent_host, Redis, Keycloak, the five chart Secrets,
#                          the gateway stub at 0 replicas, the preflight
#   run.sh images          build paigasus-iam, paigasus-agent-host, iam-console, gateway-console and
#                          agents-console; load them into kind
#   run.sh install a       helm install with values/a.yaml (three zones, the agent host, TLS on the IAM
#                          gRPC port), then the IAM settle (the IAM rollout, then IAM /readyz from each
#                          console pod), the IAM TLS check, the agent host rollout and the NOTES check
#   run.sh specs a         Playwright project phase-a (R1, R1-control, R2, R3-control, the agents and
#                          gateway consoles over TLS, the user journeys)
#   run.sh stub up         scale the gateway stub to 1 and check /v1/service-info in-cluster (SMA-514)
#   run.sh specs journeys  Playwright project journeys (SMA-514's two scenarios, SMA-954) with its guards:
#                          the skip scan, the step-title check, exactly 3 tests, the JSON report
#   run.sh stub down       scale the gateway stub to 0 (local re-runs only; README order rule)
#   run.sh upgrade b       helm upgrade with a.yaml + b.yaml (gateway zone, agents zone and agent host
#                          off), then settle, the IAM settle, the IAM TLS check and the NOTES check
#   run.sh specs b         Playwright project phase-b (R3), then R3's Deployment check
#   run.sh upgrade c       helm upgrade with a.yaml + b.yaml + c.yaml (TLS off, SMA-972), then settle,
#                          the IAM settle and the check that IAM serves plain text
#   run.sh specs c         Playwright project phase-c (a login with IAM in plain text)
#   run.sh diagnose        evidence into <state>/diagnose (never a Secret, never the realm ConfigMap)
#   run.sh down            delete the cluster
#
# Exit codes: 0 pass | 1 a spec or an assertion failed (a failed helm install or upgrade counts:
# the chart is the unit under test) | 2 an infrastructure error. Only die_assert and a failed spec
# give 1; the EXIT trap turns any other non-zero exit (an unguarded command under `set -e`) into 2.
#
# Runs under /bin/bash 3.2.57 and bash 5: no mapfile, no associative array, no here-string, no
# here-doc, no pipe into an early-exit reader (ci/actionlint check 13). `images` calls
# ci/images/run.sh, which DOES use here-strings (its assert_pins), so that one mode can hang on a
# host whose new pipe holds 512 bytes (root CLAUDE.md). Every wait has an explicit timeout.
set -euo pipefail

# proto prints NDJSON on stdout in an agent environment (SMA-609). Exported once, here.
export PROTO_REPORTER=text

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
HERE="$REPO_ROOT/ci/kind"
STATE="${PAIGASUS_KIND_STATE:-${RUNNER_TEMP:-${TMPDIR:-/tmp}}/paigasus-kind}"
EVIDENCE="$STATE/diagnose"
CLUSTER=paigasus-kind
CONTEXT="kind-$CLUSTER"
RELEASE=paigasus
NS=paigasus
DEPS_NS=paigasus-deps
TRAEFIK_NS=traefik
CONSOLE_HOST=console.paigasus.test
IDP_HOST=idp.paigasus.test
ISSUER="https://$IDP_HOST/realms/paigasus"
KIND_USER=paigasus-kind

# kind v0.31.0 is the newest kind release with a Kubernetes 1.31 node image; the golden files are
# rendered for 1.31.0 (ci/helm-render/helm_render.py:47). chart.yml pins kind to v0.31.0 and
# kubectl to v1.31.14. Refresh: the "Images in this release" list of
#   https://github.com/kubernetes-sigs/kind/releases/tag/<kind version>
KIND_NODE_IMAGE="kindest/node:v1.31.14@sha256:6f86cf509dbb42767b6e79debc3f2c32e4ee01386f0489b3b2be24b0a55aac2b"

# Traefik, decision B10. The .tgz is checked before install. Refresh with:
#   helm pull traefik --repo https://traefik.github.io/charts --version <v>; shasum -a 256 traefik-<v>.tgz
TRAEFIK_CHART_REPO=https://traefik.github.io/charts
TRAEFIK_CHART_VERSION=41.6.0
TRAEFIK_CHART_SHA256=cd7254ea853da73bdb88edc896f079b88d43ffa0bfe699fdbf21081361eac365

# Traefik's own body for a request no router matches (Review Focus 3).
TRAEFIK_404_BODY="404 page not found"

USAGE="usage: ci/kind/run.sh up | images | install a | specs a|b|c|journeys | stub up|down | upgrade b|c | diagnose | down"

# helm's cache and config stay in the state directory, never in the operator's home.
export HELM_CACHE_HOME="$STATE/helm/cache" HELM_CONFIG_HOME="$STATE/helm/config" HELM_DATA_HOME="$STATE/helm/data"

ASSERTED=0
die_infra() { printf 'kind: infrastructure error (rc=2): %s\n' "$*" >&2; exit 2; }
die_assert() { printf 'kind: assertion failed (rc=1): %s\n' "$*" >&2; ASSERTED=1; exit 1; }
# A command that fails without a guard exits through `set -e` with ITS status, often 1. That must
# never read as an assertion: rc 1 is reserved for die_assert.
on_exit() {
  local rc=$?
  if [ "$rc" -ne 0 ] && [ "$rc" -ne 2 ] && [ "$ASSERTED" != 1 ]; then
    printf 'kind: infrastructure error (rc=2): an unguarded command exited %s\n' "$rc" >&2
    exit 2
  fi
}
trap on_exit EXIT

need() { command -v "$1" >/dev/null 2>&1 || die_infra "$1 is not on PATH"; }
k() { kubectl --context "$CONTEXT" "$@"; }
h() { "$HELM_BIN" --kube-context "$CONTEXT" "$@"; }
sha256_of() {  # prints only the hex digest of $1
  local line
  if command -v sha256sum >/dev/null 2>&1; then line="$(sha256sum "$1")"; else line="$(shasum -a 256 "$1")"; fi
  printf '%s\n' "${line%% *}"
}
# The number of lines of $2 that match the ERE $1. grep's rc 1 is "none", rc 2 is a broken read.
count_matches() {
  local n rc=0
  n="$(grep -c -E -- "$1" "$2")" || rc=$?
  [ "$rc" -le 1 ] || return 2
  printf '%s\n' "${n:-0}"
}
# The content of a state file; fails (with no output) when the file is missing or empty.
read_state() {
  local v
  v="$(cat "$STATE/$1" 2>/dev/null)" || return 1
  [ -n "$v" ] || return 1
  printf '%s' "$v"
}

# Runs an EXTERNAL command ($4 onward) with stdin from /dev/null, stdout into the file $2 and
# stderr into the file $3. A watchdog sends SIGTERM to it after $1 seconds, so a stalled command
# cannot hold the caller (macOS has no timeout(1)). Returns the command's exit status: 143 when
# the watchdog stopped it. Pass a binary, not a shell function: a function runs in a subshell, and
# SIGTERM would stop only that subshell. The watchdog's stdio is /dev/null, so its sleep never
# holds the caller's stdout open (SMA-701).
run_bounded() {  # $1 = seconds, $2 = stdout file, $3 = stderr file, then the command
  local secs="$1" out="$2" err="$3" pid wd rc=0
  shift 3
  "$@" </dev/null >"$out" 2>"$err" &
  pid=$!
  ( sleep "$secs"; kill "$pid" 2>/dev/null ) </dev/null >/dev/null 2>&1 &
  wd=$!
  wait "$pid" 2>/dev/null || rc=$?
  kill "$wd" 2>/dev/null || true
  wait "$wd" 2>/dev/null || true
  return "$rc"
}

# The name the chart gives a resource: charts/paigasus/templates/_helpers.tpl "paigasus.name".
# The base "<release>-<chart>" is cut to the room the suffix leaves (63 - len(suffix) - 1), ONE
# trailing "-" is trimmed (Sprig trimSuffix), then "-<suffix>" is appended.
chart_resource_name() {  # $1 = suffix, e.g. gateway-console
  local suffix="$1" chart base room
  chart="$(sed -n 's/^name:[[:space:]]*\([A-Za-z0-9-]*\)[[:space:]]*$/\1/p' "$REPO_ROOT/charts/paigasus/Chart.yaml")" \
    || return 1
  [ -n "$chart" ] || return 1
  room=$(( 63 - ${#suffix} - 1 ))
  base="$RELEASE-$chart"
  base="${base:0:$room}"
  base="${base%-}"
  printf '%s-%s\n' "$base" "$suffix"
}

# helm through proto, pinned: the chart is rendered with the helm the golden files pin. Model:
# ci/helm-render/run.sh resolve_helm.
resolve_helm() {
  local want got bin
  want="$(sed -n 's/^helm = "\([0-9][0-9.]*\)"$/\1/p' "$REPO_ROOT/.prototools")" || die_infra "cannot read .prototools"
  case "$want" in ''|*[!0-9.]*) die_infra "expected one 'helm = \"X.Y.Z\"' pin in .prototools, got: ${want:-<none>}" ;; esac
  bin="$(cd "$REPO_ROOT" && proto --reporter text bin helm)" || die_infra "'proto --reporter text bin helm' failed; run 'proto install helm'"
  if [ ! -f "$bin" ] || [ ! -x "$bin" ]; then die_infra "helm did not resolve to an executable file. Got: ${bin:-<empty>}"; fi
  got="$("$bin" version --short)" || die_infra "'$bin version --short' failed"
  case "$got" in "v$want"|"v$want+"*) ;; *) die_infra "helm is $got but .prototools pins $want" ;; esac
  HELM_BIN="$bin"
}

# ---------------------------------------------------------------------------------------- up

install_traefik() {
  local dir="$STATE/traefik" got
  rm -rf "$dir" || die_infra "cannot remove $dir"
  mkdir -p "$dir" || die_infra "cannot make $dir"
  "$HELM_BIN" pull traefik --repo "$TRAEFIK_CHART_REPO" --version "$TRAEFIK_CHART_VERSION" --destination "$dir" \
    || die_infra "helm pull traefik $TRAEFIK_CHART_VERSION failed"
  got="$(sha256_of "$dir/traefik-$TRAEFIK_CHART_VERSION.tgz")" || die_infra "cannot hash the Traefik chart"
  [ "$got" = "$TRAEFIK_CHART_SHA256" ] \
    || die_infra "Traefik chart $TRAEFIK_CHART_VERSION has SHA-256 $got, want $TRAEFIK_CHART_SHA256"
  h install traefik "$dir/traefik-$TRAEFIK_CHART_VERSION.tgz" --namespace "$TRAEFIK_NS" --create-namespace \
    -f "$HERE/traefik-values.yaml" --wait --timeout 5m || die_infra "helm install traefik failed"
  TRAEFIK_IP="$(k -n "$TRAEFIK_NS" get service traefik -o jsonpath='{.spec.clusterIP}')" \
    || die_infra "cannot read the traefik Service"
  case "$TRAEFIK_IP" in ''|None) die_infra "the traefik Service has no ClusterIP" ;; esac
  echo "  traefik ClusterIP $TRAEFIK_IP"
}

# The leaf profile that IAM's rustls/webpki needs (spec § 4.2 step 3). Node and Chromium accept a
# v1 leaf, a leaf with no SAN and a CA used as a leaf; webpki refuses all three. The SAN match ends at
# a comma or a line end: <service> is a prefix of <service>.<ns>.svc.
check_leaf() {  # $1 = certificate file, $2 = one DNS name it must have, $3 = the file of its CA
  local crt="$1" host="$2" ca="$3" text
  text="$(openssl x509 -in "$crt" -noout -text)" || die_infra "cannot read $crt"
  case "$text" in *"Version: 3 (0x2)"*) ;; *) die_infra "$crt is not X.509 v3" ;; esac
  case "$text" in *"DNS:$host,"*|*"DNS:$host"$'\n'*) ;; *) die_infra "$crt has no subjectAltName DNS:$host" ;; esac
  case "$text" in *"TLS Web Server Authentication"*) ;; *) die_infra "$crt lacks extendedKeyUsage serverAuth" ;; esac
  case "$text" in *"CA:FALSE"*) ;; *) die_infra "$crt lacks basicConstraints CA:FALSE" ;; esac
  openssl verify -CAfile "$ca" "$crt" >/dev/null || die_infra "$crt does not verify against $ca"
}

make_ca() {  # $1 = file base in the pki directory, $2 = common name
  local p="$STATE/pki" base="$1" cn="$2"
  printf '%s\n' '[req]' 'prompt = no' 'distinguished_name = dn' '[dn]' "CN = $cn" \
    '[v3_ca]' 'basicConstraints = critical,CA:TRUE' 'keyUsage = critical,keyCertSign' 'subjectKeyIdentifier = hash' \
    >"$p/$base.cnf" || die_infra "cannot write $p/$base.cnf"
  openssl req -x509 -new -nodes -newkey rsa:2048 -sha256 -days 2 -config "$p/$base.cnf" -extensions v3_ca \
    -keyout "$p/$base.key" -out "$p/$base.crt" 2>>"$p/openssl.log" || die_infra "openssl could not make $base (see $p/openssl.log)"
}

make_leaf() {  # $1 = the file base of its CA, then its DNS names; the first one is the file base and the CN
  local p="$STATE/pki" ca="$1" host="$2" name san="" serial
  shift
  for name in "$@"; do san="${san:+$san,}DNS:$name"; done
  printf '%s\n' '[v3_leaf]' 'basicConstraints = CA:FALSE' 'extendedKeyUsage = serverAuth' "subjectAltName = $san" \
    >"$p/$host.cnf" || die_infra "cannot write $p/$host.cnf"
  openssl req -new -nodes -newkey rsa:2048 -subj "/CN=$host" -keyout "$p/$host.key" -out "$p/$host.csr" 2>>"$p/openssl.log" \
    || die_infra "openssl could not make the $host key and CSR"
  serial="$(openssl rand -hex 8)" || die_infra "openssl rand failed for the $host serial"
  [ -n "$serial" ] || die_infra "openssl rand gave an empty serial for $host"
  openssl x509 -req -sha256 -days 2 -in "$p/$host.csr" -CA "$p/$ca.crt" -CAkey "$p/$ca.key" \
    -set_serial "0x$serial" -extfile "$p/$host.cnf" -extensions v3_leaf -out "$p/$host.crt" 2>>"$p/openssl.log" \
    || die_infra "openssl could not sign the $host leaf"
  for name in "$@"; do check_leaf "$p/$host.crt" "$name" "$p/$ca.crt"; done
}

make_pki() {
  local p="$STATE/pki" iam_svc ah_svc ca
  rm -rf "$p" || die_infra "cannot remove $p"
  mkdir -p "$p" || die_infra "cannot make $p"
  make_ca ca paigasus-kind-throwaway-ca
  make_leaf ca "$CONSOLE_HOST"
  make_leaf ca "$IDP_HOST"
  # SMA-972: the certificate of the IAM gRPC port, from a SECOND CA. The consoles trust the first one
  # for every TLS connection (NODE_EXTRA_CA_CERTS). With a leaf from that CA, they would connect
  # without grpcTls.caBundle, and the job would not prove that setting.
  iam_svc="$(chart_resource_name iam-backend)" || die_infra "cannot derive the IAM backend Service name"
  make_ca iam-ca paigasus-kind-iam-ca
  make_leaf iam-ca "$iam_svc" "$iam_svc.$NS.svc"
  if openssl verify -CAfile "$p/ca.crt" "$p/$iam_svc.crt" >/dev/null 2>&1; then
    die_infra "the IAM gRPC leaf verifies against the CA of the IdP, so the job would not prove grpcTls.caBundle"
  fi
  # SMA-1064: the certificate of the agent-host gRPC port, from a THIRD CA, for the same reason: neither
  # the CA of the IdP nor the one of IAM may be enough for the agents console.
  ah_svc="$(chart_resource_name agent-host)" || die_infra "cannot derive the agent host Service name"
  make_ca agent-host-ca paigasus-kind-agent-host-ca
  make_leaf agent-host-ca "$ah_svc" "$ah_svc.$NS.svc"
  for ca in ca iam-ca; do
    if openssl verify -CAfile "$p/$ca.crt" "$p/$ah_svc.crt" >/dev/null 2>&1; then
      die_infra "the agent host gRPC leaf verifies against $ca.crt, so the job would not prove agentHost.grpcTls.caBundle"
    fi
  done
  echo "  three CAs and four leaves OK (v3, SAN, serverAuth, CA:FALSE, verified; no CA verifies a leaf of another one)"
}

# A `hosts` answer has the question name as its owner, so glibc accepts it (spec § 4.2 step 4).
# Both names resolve to the Traefik ClusterIP inside the cluster; every other name falls through.
coredns_hosts() {
  local f="$STATE/Corefile" before after hosts_ere='^[[:space:]]*hosts[[:space:]]*[{]'
  k -n kube-system get configmap coredns -o jsonpath='{.data.Corefile}' >"$f.orig" || die_infra "cannot read the CoreDNS Corefile"
  awk -v ip="$TRAEFIK_IP" -v a="$CONSOLE_HOST" -v b="$IDP_HOST" '
    /^[[:space:]]*kubernetes cluster\.local/ && !done {
      print "    hosts {"
      print "       " ip " " a
      print "       " ip " " b
      print "       fallthrough"
      print "    }"
      done = 1
    }
    { print }' "$f.orig" >"$f" || die_infra "awk could not edit the Corefile"
  before="$(count_matches "$hosts_ere" "$f.orig")" || die_infra "cannot count hosts blocks in $f.orig"
  after="$(count_matches "$hosts_ere" "$f")" || die_infra "cannot count hosts blocks in $f"
  [ "$(( after - before ))" = 1 ] \
    || die_infra "inserted $(( after - before )) CoreDNS hosts block(s), want 1: the 'kubernetes cluster.local' anchor moved (see $f.orig)"
  k -n kube-system create configmap coredns --from-file=Corefile="$f" --dry-run=client -o yaml >"$f.yaml" \
    || die_infra "cannot build the CoreDNS ConfigMap"
  k apply -f "$f.yaml" >/dev/null || die_infra "cannot apply the CoreDNS ConfigMap"
  k -n kube-system rollout restart deployment coredns >/dev/null || die_infra "cannot restart CoreDNS"
  k -n kube-system rollout status deployment coredns --timeout=180s || die_infra "CoreDNS did not become ready in 180 s"
  echo "  CoreDNS: $CONSOLE_HOST and $IDP_HOST -> $TRAEFIK_IP"
}

gen_secret() {  # $1 = state file name, then the `openssl rand` arguments
  local f="$1" v
  shift
  v="$(openssl rand "$@")" || die_infra "openssl rand failed for $f"
  [ -n "$v" ] || die_infra "openssl rand gave an empty value for $f"
  printf '%s' "$v" >"$STATE/$f" || die_infra "cannot write $STATE/$f"
}

make_credentials() {
  gen_secret client-secret -hex 24
  gen_secret user-password -hex 16
  gen_secret postgres-password -hex 24
  gen_secret pepper -base64 32
}

deps() {
  local realm="$STATE/paigasus-realm.json" d cs pw n
  cs="$(read_state client-secret)" || die_infra "$STATE/client-secret is missing or empty"
  pw="$(read_state user-password)" || die_infra "$STATE/user-password is missing or empty"
  # Both values are hex, so neither holds a sed metacharacter.
  sed -e "s/__PAIGASUS_KIND_CLIENT_SECRET__/$cs/" -e "s/__PAIGASUS_KIND_USER_PASSWORD__/$pw/" \
    "$HERE/realm/paigasus-realm.json" >"$realm" || die_infra "cannot fill the realm"
  n="$(count_matches '__PAIGASUS_KIND_' "$realm")" || die_infra "cannot read $realm"
  [ "$n" = 0 ] || die_infra "a realm placeholder survived in $realm"
  k -n "$DEPS_NS" create secret generic postgres-auth --from-file=password="$STATE/postgres-password" >/dev/null \
    || die_infra "cannot create the Secret postgres-auth"
  k -n "$DEPS_NS" create configmap keycloak-realm --from-file=paigasus-realm.json="$realm" >/dev/null \
    || die_infra "cannot create the ConfigMap keycloak-realm"
  k apply -f "$HERE/manifests/postgres.yaml" -f "$HERE/manifests/redis.yaml" -f "$HERE/manifests/keycloak.yaml" \
    || die_infra "cannot apply the dependency manifests"
  for d in postgres redis keycloak; do
    k -n "$DEPS_NS" rollout status "deployment/$d" --timeout=600s || die_infra "$d did not become ready in 600 s"
  done
  create_agent_host_database
}

# SMA-972: the agent host needs its OWN database. psql runs in the Postgres pod, over TCP on the
# loopback address, which the image trusts with no password. TCP on purpose: during its first start the
# image runs a temporary server that listens only on the Unix socket and stops again, and the
# readiness probe (pg_isready on the socket) can see that one.
create_agent_host_database() {
  local deadline out="$STATE/agent-host-db.out" err="$STATE/agent-host-db.err" rc
  deadline=$(( $(date +%s) + 60 ))
  while :; do
    rc=0
    run_bounded 20 "$out" "$err" kubectl --context "$CONTEXT" -n "$DEPS_NS" exec deployment/postgres -c postgres -- \
      pg_isready -h 127.0.0.1 -U paigasus -d iam || rc=$?
    [ "$rc" != 0 ] || break
    [ "$(date +%s)" -lt "$deadline" ] || die_infra "Postgres does not answer on 127.0.0.1 in its pod in 60 s (rc $rc): $(cat "$out" "$err" 2>/dev/null || true)"
    sleep 2
  done
  run_bounded 20 "$out" "$err" kubectl --context "$CONTEXT" -n "$DEPS_NS" exec deployment/postgres -c postgres -- \
    psql -h 127.0.0.1 -U paigasus -d iam -v ON_ERROR_STOP=1 -c 'CREATE DATABASE agent_host' \
    || die_infra "cannot create the database agent_host: $(cat "$err" 2>/dev/null || true)"
  echo "  database agent_host created"
}

chart_secrets() {
  local pg iam_svc ah_svc
  pg="$(read_state postgres-password)" || die_infra "$STATE/postgres-password is missing or empty"
  # User and database as in manifests/postgres.yaml (POSTGRES_USER paigasus, POSTGRES_DB iam).
  printf '%s' "postgres://paigasus:$pg@postgres.$DEPS_NS.svc.cluster.local:5432/iam" >"$STATE/database-url" \
    || die_infra "cannot write $STATE/database-url"
  printf '%s' "postgres://paigasus:$pg@postgres.$DEPS_NS.svc.cluster.local:5432/agent_host" >"$STATE/agent-host-database-url" \
    || die_infra "cannot write $STATE/agent-host-database-url"
  k -n "$NS" create secret generic paigasus-oidc \
    --from-file=oidc-client-secret="$STATE/client-secret" \
    --from-literal=session-redis-url="redis://redis.$DEPS_NS.svc.cluster.local:6379" >/dev/null \
    || die_infra "cannot create the Secret paigasus-oidc"
  k -n "$NS" create secret generic paigasus-postgres --from-file=database-url="$STATE/database-url" >/dev/null \
    || die_infra "cannot create the Secret paigasus-postgres"
  k -n "$NS" create secret generic paigasus-iam-pepper --from-file=pepper="$STATE/pepper" >/dev/null \
    || die_infra "cannot create the Secret paigasus-iam-pepper"
  k -n "$NS" create secret generic paigasus-agent-host-db --from-file=database-url="$STATE/agent-host-database-url" >/dev/null \
    || die_infra "cannot create the Secret paigasus-agent-host-db"
  # SMA-972: the keys of a cert-manager Secret. ca.crt is the SECOND CA (make_pki).
  iam_svc="$(chart_resource_name iam-backend)" || die_infra "cannot derive the IAM backend Service name"
  k -n "$NS" create secret generic paigasus-iam-grpc-tls \
    --from-file=tls.crt="$STATE/pki/$iam_svc.crt" \
    --from-file=tls.key="$STATE/pki/$iam_svc.key" \
    --from-file=ca.crt="$STATE/pki/iam-ca.crt" >/dev/null \
    || die_infra "cannot create the Secret paigasus-iam-grpc-tls"
  # SMA-1064: the same three keys for the agent host. ca.crt is the THIRD CA.
  ah_svc="$(chart_resource_name agent-host)" || die_infra "cannot derive the agent host Service name"
  k -n "$NS" create secret generic paigasus-agent-host-grpc-tls \
    --from-file=tls.crt="$STATE/pki/$ah_svc.crt" \
    --from-file=tls.key="$STATE/pki/$ah_svc.key" \
    --from-file=ca.crt="$STATE/pki/agent-host-ca.crt" >/dev/null \
    || die_infra "cannot create the Secret paigasus-agent-host-grpc-tls"
  k apply -f "$HERE/manifests/gateway-stub.yaml" >/dev/null || die_infra "cannot apply gateway-stub"
}

preflight() {
  local out="$EVIDENCE/idp-preflight.json"
  # Keycloak Ready first: the preflight's own retries are for the ingress route, not the boot.
  k -n "$DEPS_NS" wait pod -l app.kubernetes.io/name=keycloak --for=condition=Ready --timeout=600s \
    || die_infra "Keycloak did not become Ready in 600 s"
  k -n "$NS" delete pod idp-preflight --ignore-not-found --wait=true --timeout=60s >/dev/null \
    || die_infra "cannot delete an old idp-preflight pod"
  k apply -f "$HERE/manifests/idp-preflight.yaml" >/dev/null || die_infra "cannot start the preflight pod"
  if ! k -n "$NS" wait pod/idp-preflight --for=jsonpath='{.status.phase}'=Succeeded --timeout=180s; then
    k -n "$NS" logs pod/idp-preflight >"$out" 2>&1 || true
    k -n "$NS" describe pod/idp-preflight >"$EVIDENCE/idp-preflight.describe.txt" 2>&1 || true
    die_infra "the discovery preflight did not succeed in 180 s; evidence in $out"
  fi
  k -n "$NS" logs pod/idp-preflight >"$out" || die_infra "cannot read the preflight output"
  ISSUER="$ISSUER" python3 -c '
import json, os, sys
with open(sys.argv[1]) as fh:
    lines = [line for line in fh.read().splitlines() if line.startswith("{")]
if not lines:
    print("no JSON object in the preflight output")
    sys.exit(1)
doc = json.loads(lines[-1])
want = os.environ["ISSUER"]
problems = []
if doc.get("issuer") != want:
    problems.append("issuer is " + repr(doc.get("issuer")) + ", want " + repr(want))
if not str(doc.get("jwks_uri", "")).startswith("https://"):
    problems.append("jwks_uri is " + repr(doc.get("jwks_uri")) + ", want an https URL")
if problems:
    print("; ".join(problems))
    sys.exit(1)
print("  preflight OK: issuer " + want + ", jwks_uri " + doc["jwks_uri"])' "$out" \
    || die_infra "the discovery document is wrong; evidence in $out"
}

up() {
  need kind; need kubectl; need openssl; need python3; need docker; need curl
  resolve_helm
  umask 077
  mkdir -p "$STATE" || die_infra "cannot make $STATE"
  chmod 700 "$STATE" || die_infra "cannot chmod $STATE"
  rm -rf "$EVIDENCE" || die_infra "cannot remove $EVIDENCE"
  mkdir -p "$EVIDENCE" || die_infra "cannot make $EVIDENCE"
  echo "== 1. kind cluster $CLUSTER ($KIND_NODE_IMAGE) =="
  kind create cluster --name "$CLUSTER" --image "$KIND_NODE_IMAGE" --config "$HERE/cluster.yaml" --wait 180s \
    || die_infra "kind create cluster failed (does a cluster named $CLUSTER exist already? run.sh down)"
  echo "== 2. Traefik $TRAEFIK_CHART_VERSION =="
  install_traefik
  echo "== 3. three throwaway CAs, four leaves, two TLS Secrets, the CA ConfigMap =="
  make_pki
  k create namespace "$NS" >/dev/null || die_infra "cannot create namespace $NS"
  k create namespace "$DEPS_NS" >/dev/null || die_infra "cannot create namespace $DEPS_NS"
  # console-tls for the chart's Ingress (paigasus); idp-tls for the Keycloak Ingress (paigasus-deps).
  k -n "$NS" create secret tls console-tls --cert="$STATE/pki/$CONSOLE_HOST.crt" --key="$STATE/pki/$CONSOLE_HOST.key" >/dev/null \
    || die_infra "cannot create the Secret console-tls"
  k -n "$DEPS_NS" create secret tls idp-tls --cert="$STATE/pki/$IDP_HOST.crt" --key="$STATE/pki/$IDP_HOST.key" >/dev/null \
    || die_infra "cannot create the Secret idp-tls"
  k -n "$NS" create configmap paigasus-idp-ca --from-file=ca.crt="$STATE/pki/ca.crt" >/dev/null \
    || die_infra "cannot create the ConfigMap paigasus-idp-ca"
  echo "== 4. CoreDNS hosts block =="
  coredns_hosts
  echo "== 5. Postgres (iam, agent_host), Redis, Keycloak =="
  make_credentials
  deps
  echo "== 6. the seven Secrets the chart refers to =="
  chart_secrets
  echo "== 7. discovery preflight =="
  preflight
  echo "== up: done =="
}

# ------------------------------------------------------------------------------------ images

load_images() {
  local img
  case "${PAIGASUS_KIND_LOAD:-docker-image}" in
    docker-image)
      kind load docker-image "$@" --name "$CLUSTER" || die_infra "kind load docker-image failed (try PAIGASUS_KIND_LOAD=archive)" ;;
    archive)
      docker save -o "$STATE/images.tar" "$@" || die_infra "docker save failed"
      kind load image-archive "$STATE/images.tar" --name "$CLUSTER" || die_infra "kind load image-archive failed"
      rm -f "$STATE/images.tar" || die_infra "cannot remove $STATE/images.tar" ;;
    *) die_infra "PAIGASUS_KIND_LOAD must be docker-image or archive, got: $PAIGASUS_KIND_LOAD" ;;
  esac
  for img in "$@"; do
    docker exec "$CLUSTER-control-plane" crictl inspecti "docker.io/library/$img" >/dev/null \
      || die_infra "$img is not in the node's image store after the load"
    echo "  loaded $img"
  done
}

images() {
  need docker; need kind
  mkdir -p "$STATE" || die_infra "cannot make $STATE"
  bash "$REPO_ROOT/ci/images/run.sh" build iam || die_infra "building paigasus-iam failed"
  # SMA-972: a second release Rust build. rs/Dockerfile gives each binary its own target cache.
  bash "$REPO_ROOT/ci/images/run.sh" build agent-host || die_infra "building paigasus-agent-host failed"
  # One call per zone, so a failure names its console.
  bash "$REPO_ROOT/ci/images/run.sh" build-console iam || die_infra "building iam-console failed"
  bash "$REPO_ROOT/ci/images/run.sh" build-console gateway || die_infra "building gateway-console failed"
  bash "$REPO_ROOT/ci/images/run.sh" build-console agents || die_infra "building agents-console failed"
  load_images paigasus-iam:dev paigasus-agent-host:dev iam-console:dev gateway-console:dev agents-console:dev
}

# --------------------------------------------------------------------------- install/upgrade

# The first line of the chart's NOTES when the IAM audience equals oidc.clientId (SMA-691,
# charts/paigasus/templates/_audience.tpl). values/a.yaml and b.yaml keep the default audience,
# so this job is the end-to-end positive control of NOTES.txt, on install and on upgrade.
NOTES_MARKER='WARNING (SMA-691): the IAM audience equals oidc.clientId'
# Capture first, then match with `case`: no pipe into an early-exit reader (actionlint check 13).
assert_notes_marker() {  # $1 = the step name, for the messages
  local notes
  notes="$(h get notes "$RELEASE" --namespace "$NS")" || die_infra "$1: helm get notes $RELEASE failed"
  case "$notes" in
    *"$NOTES_MARKER"*) echo "  $1: NOTES shows the SMA-691 audience warning" ;;
    *) die_assert "$1: the release NOTES have no line '$NOTES_MARKER'. The default audience must show the SMA-691 warning" ;;
  esac
}

# SMA-972: the running IAM pod itself says whether its gRPC port has TLS. IAM writes one JSON line at
# each start, after it bound its listeners, with the field "grpc_tls". The log comes from the ONE
# Running pod that is not shutting down, so call this after settle_iam_service: a rollout has replaced
# the old pod then. An empty log, or a log without the line, is rc 2 and never a pass.
IAM_BOUND_LINE='paigasus-iam listeners bound; migrating'
assert_iam_grpc_tls() {  # $1 = the step name, $2 = true | false
  local step="$1" want="$2" pods e pod="" n=0 log="$STATE/iam-grpc-tls.log" bound got
  pods="$(k -n "$NS" get pods -l "app.kubernetes.io/name=iam-backend,app.kubernetes.io/instance=$RELEASE" \
    --field-selector=status.phase=Running \
    -o jsonpath='{range .items[*]}{.metadata.name}{"/"}{.metadata.deletionTimestamp}{" "}{end}')" \
    || die_infra "$step: cannot list the IAM pods in $NS"
  for e in $pods; do
    [ -z "${e#*/}" ] || continue
    pod="${e%%/*}"
    n=$(( n + 1 ))
  done
  [ "$n" = 1 ] || die_infra "$step: want one Running IAM pod that is not shutting down, found $n (${pods:-none})"
  k -n "$NS" logs "$pod" -c backend >"$log" || die_infra "$step: cannot read the log of $pod"
  bound="$(count_matches "\"$IAM_BOUND_LINE\"" "$log")" || die_infra "$step: cannot read $log"
  [ "$bound" = 1 ] || die_infra "$step: the log of $pod has $bound lines with '$IAM_BOUND_LINE', want 1, so it does not show the TLS state"
  got="$(count_matches "\"$IAM_BOUND_LINE\".*\"grpc_tls\":${want}[,}]|\"grpc_tls\":${want}[,}].*\"$IAM_BOUND_LINE\"" "$log")" \
    || die_infra "$step: cannot read $log"
  [ "$got" = 1 ] || die_assert "$step: the IAM pod $pod does not log \"grpc_tls\":$want at its start"
  echo "  $step: $pod logs \"grpc_tls\":$want"
}

install_a() {
  local gw_name gw ah_name
  need kubectl; resolve_helm
  h install "$RELEASE" "$REPO_ROOT/charts/paigasus" --namespace "$NS" -f "$HERE/values/a.yaml" --wait --timeout 10m \
    || die_assert "helm install with values/a.yaml did not become ready in 10 minutes"
  # The positive control of R3's absence check in `specs b`: the derived name must name a real
  # Deployment while the gateway zone is on, or that check would pass on a wrong name.
  gw_name="$(chart_resource_name gateway-console)" || die_infra "cannot derive the gateway console Deployment name"
  gw="$(k -n "$NS" get deployment "$gw_name" --ignore-not-found -o name)" || die_infra "cannot read Deployments in $NS"
  [ "$gw" = "deployment.apps/$gw_name" ] \
    || die_assert "phase A has no Deployment $gw_name: the name R3 checks does not match the chart's paigasus.name"
  echo "  phase A: $gw exists"
  settle_iam_service
  assert_iam_grpc_tls "install a" true
  # SMA-972: the agent host is Ready: it read its TOML and the CA file, and it migrated its database.
  # This does NOT prove its IAM link: the host connects at the first call, and it logs no connect
  # error. The agent list spec of `specs a` proves the link.
  ah_name="$(chart_resource_name agent-host)" || die_infra "cannot derive the agent host Deployment name"
  k -n "$NS" get deployment "$ah_name" -o name >/dev/null || die_infra "cannot find the agent host Deployment $ah_name in $NS"
  k -n "$NS" rollout status "deployment/$ah_name" --timeout=120s \
    || die_assert "the agent host Deployment did not become Ready in 120 s after the install"
  assert_notes_marker "install a"
  echo "== install a: done =="
}

# The pod-template-hash of each iam-console ReplicaSet whose spec.replicas is above 0.
active_hashes() {
  k -n "$NS" get replicasets -l app.kubernetes.io/name=iam-console \
    -o jsonpath='{range .items[?(@.spec.replicas>0)]}{.metadata.labels.pod-template-hash}{" "}{end}'
}

# Prints what remains of the OLD iam-console ReplicaSets: a non-zero spec.replicas or a pod.
# Nothing printed means that every old ReplicaSet is at 0 and no old pod exists.
old_leftovers() {  # $1 = old hashes, space-separated
  local hash reps pods r p out=""
  for hash in $1; do
    reps="$(k -n "$NS" get replicasets -l "app.kubernetes.io/name=iam-console,pod-template-hash=$hash" \
      -o jsonpath='{range .items[*]}{.spec.replicas}{" "}{end}')" || return 1
    for r in $reps; do [ "$r" = 0 ] || out="$out rs/$hash=$r"; done
    pods="$(k -n "$NS" get pods -l "app.kubernetes.io/name=iam-console,pod-template-hash=$hash" -o name)" || return 1
    for p in $pods; do out="$out $p"; done
  done
  printf '%s' "$out"
}

# Spec § 4.5 settle step, part 2: Traefik's own 404 on /gateway/overview.
settle_gateway_404() {
  local deadline code body
  deadline=$(( $(date +%s) + 120 ))
  while :; do
    # A stale body from an earlier curl (or an earlier local re-run with the same state directory)
    # must not read as this iteration's answer (review Task 7 (2)).
    rm -f "$STATE/settle-body"
    code="$(curl -sS --max-time 10 --cacert "$STATE/pki/ca.crt" --resolve "$CONSOLE_HOST:443:127.0.0.1" \
      -o "$STATE/settle-body" -w '%{http_code}' "https://$CONSOLE_HOST/gateway/overview" 2>"$STATE/settle-curl.err" || true)"
    body="$(cat "$STATE/settle-body" 2>/dev/null || true)"
    if [ "$code" = 404 ] && [ "$body" = "$TRAEFIK_404_BODY" ]; then break; fi
    if [ "$(date +%s)" -ge "$deadline" ]; then
      case "$code" in
        ''|000) die_infra "no HTTPS answer from $CONSOLE_HOST 120 s after the upgrade: $(cat "$STATE/settle-curl.err" 2>/dev/null || true)" ;;
        *) die_assert "/gateway/overview still answers $code ('$body') 120 s after the upgrade; want 404 '$TRAEFIK_404_BODY'" ;;
      esac
    fi
    sleep 2
  done
  echo "  settled: /gateway/overview answers Traefik's 404"
}

# SMA-701: the IAM settle. Helm 3.22.0's --wait counted a Deployment as ready when readyReplicas >=
# replicas - maxUnavailable. Helm 4 (SMA-813) uses kstatus for a bare --wait; nobody measured it here yet. The IAM backend has replicas 1 and maxUnavailable 1 on purpose, so
# `helm install --wait` can return while IAM has no Ready pod and its Service has no endpoint.
# `kubectl wait --for=condition=Available` has the same floor; `rollout status` does not
# (ci/kind/README.md, "The IAM settle"). Part A waits for the rollout. Part B asks IAM /readyz
# through its Service from each console pod, because the discovery probe runs in that pod.
#
# PROBE_JS runs in a console pod with `node -e`: CommonJS and a promise chain, no top-level await.
# It reads the IAM URL from PAIGASUS_SERVICES, the variable the console reads, so it holds no copy
# of the Service name or the port. It prints the HTTP status of GET <iam>/readyz, or 000 on any
# error, and always exits 0, so a failed fetch never reads as a failed exec. On an error it first
# writes one line "probe: <reason>" to stderr, which the rc 2 message shows. It holds no single
# quote: it is one single-quoted bash string.
PROBE_JS='Promise.resolve().then(function () {
  var iam = JSON.parse(process.env.PAIGASUS_SERVICES).iam;
  if (typeof iam !== "string" || iam === "") { throw new Error("PAIGASUS_SERVICES has no iam URL"); }
  return fetch(iam + "/readyz", { signal: AbortSignal.timeout(5000) });
}).then(function (res) {
  var done = res.body ? res.body.cancel().catch(function () {}) : null;
  return Promise.resolve(done).then(function () { return String(res.status); });
}).then(function (code) {
  process.stdout.write(code + "\n", function () { process.exit(0); });
}, function (e) {
  var why = String(e && e.name) + ": " + String(e && e.message);
  if (e && e.cause) { why += " (cause " + String(e.cause.code || e.cause.message || e.cause) + ")"; }
  process.stderr.write("probe: " + why + "\n", function () {
    process.stdout.write("000\n", function () { process.exit(0); });
  });
});'

settle_iam_service() {
  local start iam_deploy ready deps d dname dinst expected pods e pod rest pname del found deadline pstart xrc code now
  start="$(date +%s)"
  # Entry: the names, and the line that shows whether Helm returned before IAM was Ready.
  iam_deploy="$(chart_resource_name iam-backend)" \
    || die_infra "cannot find the IAM backend Deployment: cannot derive its name from charts/paigasus/Chart.yaml"
  k -n "$NS" get deployment "$iam_deploy" -o name >/dev/null \
    || die_infra "cannot find the IAM backend Deployment $iam_deploy in $NS"
  ready="$(k -n "$NS" get deployment "$iam_deploy" -o jsonpath='{.status.readyReplicas}')" \
    || die_infra "cannot read the readyReplicas of $iam_deploy"
  echo "  iam settle: start $(date -u +%H:%M:%S) UTC, IAM readyReplicas=${ready:-0}"

  # Part A: the IAM pod is Ready. rollout status has no maxUnavailable floor. 240 s: the startup
  # probe (60 s), the migration lock wait (120 s by default), the migration, one readiness period.
  k -n "$NS" rollout status "deployment/$iam_deploy" --timeout=240s \
    || die_assert "the IAM backend Deployment did not become Ready in 240 s"
  echo "  settled: IAM Ready after $(( $(date +%s) - start )) s"

  # Part B, step 1: the console Deployments of this release that exist now. By the POD TEMPLATE
  # labels: the chart's Deployment metadata has no labels (console-deployment.yaml), so a
  # `get deployment -l` finds nothing.
  deps="$(k -n "$NS" get deployments \
    -o jsonpath='{range .items[*]}{.spec.template.metadata.labels.app\.kubernetes\.io/name}{"/"}{.spec.template.metadata.labels.app\.kubernetes\.io/instance}{" "}{end}')" \
    || die_infra "cannot list the Deployments in $NS"
  expected=""
  for d in $deps; do
    dname="${d%%/*}"
    dinst="${d#*/}"
    case "$dname" in
      *-console) if [ "$dinst" = "$RELEASE" ]; then expected="$expected $dname"; fi ;;
    esac
  done
  # A jsonpath that matches nothing must not skip Part B in silence: iam-console exists in every
  # phase.
  case "$expected " in
    *" iam-console "*) ;;
    *) die_infra "no iam-console Deployment of release $RELEASE in $NS (found:${expected:- none}), so Part B has nothing to check" ;;
  esac
  echo "  iam settle: console Deployments:$expected"

  # Step 2: the Running console pods. A pod with a deletionTimestamp is shutting down (phase B:
  # the gateway and agents console pods after the upgrade removed their Deployments), so it is not
  # checked and it does not count for coverage. Each console Deployment needs one pod to check.
  pods="$(k -n "$NS" get pods \
    -l "app.kubernetes.io/name in (agents-console,gateway-console,iam-console),app.kubernetes.io/instance=$RELEASE" \
    --field-selector=status.phase=Running \
    -o jsonpath='{range .items[*]}{.metadata.name}{"/"}{.metadata.labels.app\.kubernetes\.io/name}{"/"}{.metadata.deletionTimestamp}{" "}{end}')" \
    || die_infra "cannot list the console pods in $NS"
  for dname in $expected; do
    found=0
    for e in $pods; do
      rest="${e#*/}"
      pname="${rest%%/*}"
      del="${rest#*/}"
      if [ "$pname" = "$dname" ] && [ -z "$del" ]; then found=1; fi
    done
    [ "$found" = 1 ] || die_infra "no Running $dname pod to check the IAM data path from"
  done

  # Step 3: poll each pod until IAM answers 200, with a 60 s deadline per pod.
  for e in $pods; do
    pod="${e%%/*}"
    rest="${e#*/}"
    del="${rest#*/}"
    [ -z "$del" ] || continue
    # Only the pods of the console Deployments in $expected: in phase B a gateway or agents pod that GC
    # has not yet marked can still be listed.
    pname="${rest%%/*}"
    case " $expected " in *" $pname "*) ;; *) continue ;; esac
    pstart="$(date +%s)"
    deadline=$(( pstart + 60 ))
    while :; do
      # A stale answer from an earlier iteration must not read as this one's.
      rm -f "$STATE/settle-iam.out" "$STATE/settle-iam.err"
      xrc=0
      # The kubectl binary, not k(): run_bounded must signal the command itself, not a subshell.
      run_bounded 20 "$STATE/settle-iam.out" "$STATE/settle-iam.err" \
        kubectl --context "$CONTEXT" -n "$NS" exec -c console "$pod" -- /nodejs/bin/node -e "$PROBE_JS" || xrc=$?
      code="$(cat "$STATE/settle-iam.out" 2>/dev/null || true)"
      [ "$code" != 200 ] || break
      if [ "$(date +%s)" -ge "$deadline" ]; then
        case "$code" in
          ''|000)
            ready="$(k -n "$NS" get deployment "$iam_deploy" -o jsonpath='{.status.readyReplicas}')" \
              || die_infra "cannot read the readyReplicas of $iam_deploy"
            if [ "${ready:-0}" = 0 ]; then
              die_assert "IAM became NotReady after the rollout: $iam_deploy has readyReplicas=0, and $pod had no answer from IAM /readyz for 60 s"
            fi
            die_infra "$pod cannot reach IAM /readyz through its Service in 60 s (last kubectl exec rc $xrc; 143 is the 20 s exec bound): $(cat "$STATE/settle-iam.err" 2>/dev/null || true)" ;;
          [1-5][0-9][0-9])
            die_assert "$pod reaches IAM, but it answers HTTP $code on /readyz 60 s after the IAM rollout; want 200" ;;
          *)
            die_infra "the IAM probe in $pod printed '$code', not an HTTP status (last kubectl exec rc $xrc): $(cat "$STATE/settle-iam.err" 2>/dev/null || true)" ;;
        esac
      fi
      sleep 2
    done
    now="$(date +%s)"
    echo "  settled: $pod reaches IAM /readyz (HTTP 200) after $(( now - start )) s ($(( now - pstart )) s for this pod)"
  done
}

# Settle step, part 1 (spec § 4.5): every OLD ReplicaSet at spec.replicas=0 and no old pod. helm
# --wait returns when the NEW ReplicaSet is ready; the old one can still be scaling down.
settle_old_consoles() {  # $1 = the step name, $2 = the old hashes, $3 = the setting that must roll the console
  local step="$1" old="$2" what="$3" new left deadline h1 h2 all_old
  deadline=$(( $(date +%s) + 180 ))
  while :; do
    left="$(old_leftovers "$old")" || die_infra "cannot read the old iam-console ReplicaSets and pods"
    [ -n "$left" ] || break
    if [ "$(date +%s)" -ge "$deadline" ]; then
      new="$(active_hashes)" || die_infra "cannot list iam-console ReplicaSets"
      all_old=1
      for h2 in $new; do case " $old " in *" $h2 "*) ;; *) all_old=0 ;; esac; done
      # Review Focus 5: no new ReplicaSet at all means the pod template did not change.
      [ "$all_old" = 0 ] \
        || die_assert "the iam-console pod template did not change on $step (active: $new): $what no longer rolls the console"
      die_infra "the old iam-console ReplicaSets or pods still exist 180 s after the upgrade:$left"
    fi
    sleep 2
  done
  echo "  settled: every old iam-console ReplicaSet is at 0 replicas and no old pod exists"
  # Only now are the active hashes the new ones alone.
  new="$(active_hashes)" || die_infra "cannot list iam-console ReplicaSets"
  [ -n "$new" ] || die_assert "no active iam-console ReplicaSet after $step"
  for h1 in $old; do
    for h2 in $new; do
      [ "$h1" != "$h2" ] || die_assert "the iam-console pod template did not change on $step (hash $h1): $what no longer rolls the console"
    done
  done
  echo "  iam-console pod-template-hash: old [${old% }] -> new [${new% }]"
}

upgrade_b() {
  local old
  need kubectl; need curl; resolve_helm
  old="$(active_hashes)" || die_infra "cannot list iam-console ReplicaSets"
  [ -n "$old" ] || die_infra "no active iam-console ReplicaSet before the upgrade; run 'run.sh install a' first"
  h upgrade "$RELEASE" "$REPO_ROOT/charts/paigasus" --namespace "$NS" -f "$HERE/values/a.yaml" -f "$HERE/values/b.yaml" \
    --wait --timeout 10m || die_assert "helm upgrade with values/b.yaml did not become ready in 10 minutes"
  settle_old_consoles "upgrade b" "$old" "the zone map"
  settle_gateway_404
  settle_iam_service
  # The control of the same check in upgrade c: TLS is still on before the rollback.
  assert_iam_grpc_tls "upgrade b" true
  assert_notes_marker "upgrade b"
  echo "== upgrade b: done =="
}

# SMA-972: only TLS on the IAM gRPC port goes off. IAM restarts, and the console restarts with an http
# address. The old console pods must be gone before `specs c`: they still call IAM with https.
upgrade_c() {
  local old
  need kubectl; resolve_helm
  old="$(active_hashes)" || die_infra "cannot list iam-console ReplicaSets"
  [ -n "$old" ] || die_infra "no active iam-console ReplicaSet before the upgrade; run 'run.sh upgrade b' first"
  h upgrade "$RELEASE" "$REPO_ROOT/charts/paigasus" --namespace "$NS" \
    -f "$HERE/values/a.yaml" -f "$HERE/values/b.yaml" -f "$HERE/values/c.yaml" \
    --wait --timeout 10m || die_assert "helm upgrade with values/c.yaml did not become ready in 10 minutes"
  settle_old_consoles "upgrade c" "$old" "the IAM gRPC address"
  settle_iam_service
  assert_iam_grpc_tls "upgrade c" false
  echo "== upgrade c: done =="
}

# --------------------------------------------------------------------------------------- specs

# SMA-514 spec § 7.2: no test in tests/cluster may skip, fixme, expect a failure or focus. The
# scan is here and not in iam-console-ts:test, because that task's inputs exclude tests/cluster/**
# (ts/apps/iam-console/moon.yml), so Moon would serve a cached PASS. Blanks before the "(" are
# allowed for. NOT seen: a bracket call such as test['skip'](…).
SKIP_ERE='\.(skip|fixme|fail|only)[[:space:]]*\('
CLUSTER_TESTS="$REPO_ROOT/ts/apps/iam-console/tests/cluster"

# The journeys guards that need no cluster, before `--list`. $1 = the evidence directory.
journeys_prerun() {
  local out="$1" rc=0
  grep -rnE --include='*.ts' -- "$SKIP_ERE" "$CLUSTER_TESTS" >"$out/skip-scan.txt" 2>&1 || rc=$?
  case "$rc" in
    0) die_assert "tests/cluster must not skip, fixme, fail or focus a test (SMA-514 AC 2): $(cat "$out/skip-scan.txt")" ;;
    1) echo "  ok [scan]: no .skip/.fixme/.fail/.only in tests/cluster" ;;
    *) die_infra "the skip scan could not read $CLUSTER_TESTS (grep rc $rc): $(cat "$out/skip-scan.txt")" ;;
  esac
  rc=0
  node "$HERE/journeys-report.mjs" sources "$CLUSTER_TESTS/journeys" >"$out/sources.txt" 2>&1 || rc=$?
  cat "$out/sources.txt"
  case "$rc" in
    0) ;;
    3) die_assert "the journeys step titles and EXPECTED_STEPS in ci/kind/journeys-report.mjs disagree" ;;
    *) die_infra "journeys-report.mjs sources exited $rc; see $out/sources.txt" ;;
  esac
  node --test "$HERE/journeys-report.test.mjs" "$HERE/stub-check.test.mjs" >"$out/checker-tests.txt" 2>&1 \
    || die_infra "the kind checkers failed their own unit tests; see $out/checker-tests.txt"
  echo "  ok [checkers]: journeys-report.test.mjs and stub-check.test.mjs pass"
}

specs() {  # $1 = a | b | c | journeys
  local which="$1" project rc=0 out report pw gw_name gw failed="" list_out list_rc=0 total check_rc=0
  case "$which" in
    a) project=phase-a ;;
    b) project=phase-b ;;
    c) project=phase-c ;;
    journeys) project=journeys ;;
    *) die_infra "$USAGE" ;;
  esac
  out="$EVIDENCE/playwright/$project"
  report="$out/report.json"
  pw="$(read_state user-password)" || die_infra "no credentials in $STATE; run 'run.sh up' first"
  need pnpm
  if [ "$which" = b ]; then need kubectl; fi
  if [ "$which" = journeys ]; then need node; fi
  mkdir -p "$out" || die_infra "cannot make $out"
  if [ "$which" = journeys ]; then journeys_prerun "$out"; fi
  # Playwright's rc 1 means "a spec failed" ONLY when the run got as far as running specs. It also
  # exits 1 for a config that will not load, an unknown --project, an empty test list, or a missing
  # browser (spec § 4.7). `--list` alone cannot tell those apart from a real run, so read it before
  # trusting a later rc 1 as an assertion (review Task 7 (1)).
  list_out="$out/list.txt"
  PAIGASUS_KIND_USERNAME="$KIND_USER" PAIGASUS_KIND_PASSWORD="$pw" PAIGASUS_KIND_OUTPUT_DIR="$out" \
    pnpm --dir "$REPO_ROOT/ts/apps/iam-console" exec playwright test \
      --config tests/cluster/playwright.config.ts --project "$project" --list >"$list_out" 2>&1 || list_rc=$?
  [ "$list_rc" = 0 ] \
    || die_infra "playwright --list exited $list_rc for $project (a config that will not load, an unknown --project, or a missing browser); see $list_out"
  total="$(sed -n 's/^Total: \([0-9][0-9]*\) test.*/\1/p' "$list_out")"
  [ -n "$total" ] && [ "$total" -gt 0 ] \
    || die_infra "playwright --list found zero tests for $project; see $list_out"
  if [ "$which" = journeys ] && [ "$total" != 3 ]; then
    die_infra "journeys must hold exactly 3 tests (SMA-514 AC 3, SMA-954); --list found $total; see $list_out"
  fi
  # A report from an earlier run must not read as this run's (the settle_gateway_404 rule).
  rm -f "$report" || die_infra "cannot remove $report"
  PAIGASUS_KIND_USERNAME="$KIND_USER" PAIGASUS_KIND_PASSWORD="$pw" PAIGASUS_KIND_OUTPUT_DIR="$out" \
    pnpm --dir "$REPO_ROOT/ts/apps/iam-console" exec playwright test \
      --config tests/cluster/playwright.config.ts --project "$project" || rc=$?
  case "$rc" in
    0) ;;
    1) failed="Playwright project $project" ;;
    *) die_infra "playwright exited $rc for $project" ;;
  esac
  if [ "$which" = journeys ]; then
    # SMA-514 spec § 7.2, decision D6: a well-formed report that fails a check is rc 1; a missing
    # or unreadable report is rc 2. It runs after a failed spec too, for the evidence.
    node "$HERE/journeys-report.mjs" report "$report" >"$out/report-check.txt" 2>&1 || check_rc=$?
    cat "$out/report-check.txt"
    case "$check_rc" in
      0) ;;
      3) failed="${failed:+$failed; }the journeys report failed its checks (above)" ;;
      *) die_infra "the journeys report is missing or unreadable (checker rc $check_rc); see $out/report-check.txt" ;;
    esac
  fi
  if [ "$which" = b ]; then
    # R3's last clause (spec § 6.4): the gateway console Deployment does not exist. Here and not in
    # the spec file, so the TS tier needs no child_process. By NAME: the chart's Deployment
    # metadata has no labels (charts/paigasus/templates/console-deployment.yaml), and install_a
    # proved the same name exists in phase A.
    gw_name="$(chart_resource_name gateway-console)" || die_infra "cannot derive the gateway console Deployment name"
    gw="$(k -n "$NS" get deployment "$gw_name" --ignore-not-found -o name)" || die_infra "cannot read Deployments in $NS"
    if [ -n "$gw" ]; then
      failed="${failed:+$failed; }[R3] the gateway console Deployment still exists: $gw"
    else
      echo "  ok [R3]: no Deployment $gw_name"
    fi
  fi
  [ -z "$failed" ] || die_assert "$failed"
}

# ---------------------------------------------------------------------------------------- stub

# SMA-514 spec § 4.3-4.4, decision D2. The stub starts AFTER phase A: R3-control needs the gateway
# zone `degraded`. The discovery cache keeps a failed probe for 10 s and a good one for 60 s, so
# after `stub down` wait about 60 s before `specs a` (README).
STUB=gateway-stub

stub_up() {
  local out="$EVIDENCE/stub-check.log"
  need kubectl; need node
  mkdir -p "$EVIDENCE" || die_infra "cannot make $EVIDENCE"
  k -n "$NS" scale "deployment/$STUB" --replicas=1 >/dev/null || die_infra "cannot scale $STUB to 1 replica"
  # 300 s: the stub image is pulled only here, from Docker Hub, and a throttled pull is slow.
  k -n "$NS" rollout status "deployment/$STUB" --timeout=300s || die_infra "$STUB did not become ready in 300 s"
  k -n "$NS" delete pod stub-check --ignore-not-found --wait=true --timeout=60s >/dev/null \
    || die_infra "cannot delete an old stub-check pod"
  k apply -f "$HERE/manifests/stub-check.yaml" >/dev/null || die_infra "cannot start the stub-check pod"
  if ! k -n "$NS" wait pod/stub-check --for=jsonpath='{.status.phase}'=Succeeded --timeout=120s; then
    k -n "$NS" logs pod/stub-check >"$out" 2>&1 || true
    k -n "$NS" describe pod/stub-check >"$EVIDENCE/stub-check.describe.txt" 2>&1 || true
    die_infra "the stub-check pod did not succeed in 120 s; evidence in $out"
  fi
  k -n "$NS" logs pod/stub-check >"$out" || die_infra "cannot read the stub-check output"
  node "$HERE/stub-check.mjs" "$out" \
    || die_infra "the gateway stub does not answer /v1/service-info as the discovery probe needs; evidence in $out"
  echo "== stub up: done =="
}

stub_down() {
  local deadline ips
  need kubectl
  k -n "$NS" scale "deployment/$STUB" --replicas=0 >/dev/null || die_infra "cannot scale $STUB to 0 replicas"
  deadline=$(( $(date +%s) + 120 ))
  while :; do
    ips="$(k -n "$NS" get endpoints "$STUB" -o jsonpath='{.subsets[*].addresses[*].ip}')" \
      || die_infra "cannot read the $STUB endpoints"
    [ -n "$ips" ] || break
    [ "$(date +%s)" -lt "$deadline" ] || die_infra "the $STUB Service still has endpoints 120 s after the scale-down: $ips"
    sleep 2
  done
  echo "  $STUB: 0 replicas, no endpoints. Wait about 60 s before 'specs a' (the discovery cache, README)"
  echo "== stub down: done =="
}

# ------------------------------------------------------------------------------------ diagnose

resolve_helm_quiet() {  # diagnose must not exit 2 because helm is missing
  local bin
  bin="$(cd "$REPO_ROOT" && proto --reporter text bin helm 2>/dev/null)" || return 1
  [ -f "$bin" ] && [ -x "$bin" ] || return 1
  HELM_BIN="$bin"
}

diagnose() {
  local ns p ready d="$EVIDENCE"
  mkdir -p "$d/logs" "$d/describe" || die_infra "cannot make $d"
  # EXCLUDED on purpose (spec § 4.6): Secrets, and the realm ConfigMap keycloak-realm (it holds the
  # client secret and the password). `get all` lists neither, and nothing below reads them. The
  # Playwright traces under playwright/ hold the per-run password as typed; it is a throwaway that
  # dies with the cluster.
  k get all -A -o wide >"$d/get-all.txt" 2>&1 || true
  k get ingress,ingressclass -A -o wide >"$d/ingress.txt" 2>&1 || true
  k get events -A --sort-by=.lastTimestamp >"$d/events.txt" 2>&1 || true
  k -n kube-system get configmap coredns -o yaml >"$d/coredns.yaml" 2>&1 || true
  for ns in "$NS" "$DEPS_NS" "$TRAEFIK_NS"; do
    k -n "$ns" get pods -o jsonpath='{range .items[*]}{.metadata.name}{" "}{.status.conditions[?(@.type=="Ready")].status}{"\n"}{end}' \
      >"$d/pods-$ns.txt" 2>/dev/null || true
    while read -r p ready; do
      [ -n "$p" ] || continue
      k -n "$ns" logs --all-containers "$p" >"$d/logs/$ns-$p.log" 2>&1 || true
      k -n "$ns" logs --all-containers --previous "$p" >"$d/logs/$ns-$p.previous.log" 2>&1 || true
      if [ "$ready" != "True" ]; then k -n "$ns" describe pod "$p" >"$d/describe/$ns-$p.txt" 2>&1 || true; fi
    done <"$d/pods-$ns.txt"
  done
  # SMA-514 CI fix 1 (J1): Keycloak's own log, always, under a fixed name. The per-pod loop
  # above already writes it under logs/, but that file name carries the pod's random suffix;
  # this fixed name is what ci/kind/README.md's evidence section points a reader at directly.
  # SMA-514 CI fix 2: a selector-based `kubectl logs` defaults to --tail=10, so most of the log
  # was cut. --tail=-1 writes the whole log.
  k -n "$DEPS_NS" logs --all-containers --tail=-1 -l app.kubernetes.io/name=keycloak >"$d/keycloak.log" 2>&1 || true
  # SMA-514: the stub's Deployment, pods and endpoints. Its pod logs are in logs/ already.
  k -n "$NS" get deployment "$STUB" -o wide >"$d/gateway-stub.txt" 2>&1 || true
  k -n "$NS" get pods -l "app.kubernetes.io/name=$STUB" -o wide >>"$d/gateway-stub.txt" 2>&1 || true
  k -n "$NS" get endpoints "$STUB" -o wide >>"$d/gateway-stub.txt" 2>&1 || true
  # SMA-701: `get all` lists no EndpointSlice. An IAM settle rc 2 ("cannot reach IAM") needs them.
  k -n "$NS" get endpointslices -o yaml >"$d/endpointslices.txt" 2>&1 || true
  if [ -n "${HELM_BIN:-}" ] || resolve_helm_quiet; then
    # The chart renders no Secret: it only refers to existing ones by name.
    h -n "$NS" get manifest "$RELEASE" >"$d/helm-manifest.yaml" 2>&1 || true
  fi
  echo "evidence in $d"
}

down() {
  need kind
  kind delete cluster --name "$CLUSTER" || die_infra "kind delete cluster failed"
}

cmd="${1:-}"
case "$cmd" in
  up) [ "$#" = 1 ] || die_infra "$USAGE"; up ;;
  images) [ "$#" = 1 ] || die_infra "$USAGE"; images ;;
  install) [ "$#" = 2 ] && [ "$2" = a ] || die_infra "$USAGE"; install_a ;;
  upgrade)
    [ "$#" = 2 ] || die_infra "$USAGE"
    case "$2" in
      b) upgrade_b ;;
      c) upgrade_c ;;
      *) die_infra "$USAGE" ;;
    esac ;;
  specs)
    [ "$#" = 2 ] || die_infra "$USAGE"
    case "$2" in a|b|c|journeys) ;; *) die_infra "$USAGE" ;; esac
    specs "$2" ;;
  stub)
    [ "$#" = 2 ] || die_infra "$USAGE"
    case "$2" in
      up) stub_up ;;
      down) stub_down ;;
      *) die_infra "$USAGE" ;;
    esac ;;
  diagnose) [ "$#" = 1 ] || die_infra "$USAGE"; diagnose ;;
  down) [ "$#" = 1 ] || die_infra "$USAGE"; down ;;
  *) die_infra "$USAGE" ;;
esac
