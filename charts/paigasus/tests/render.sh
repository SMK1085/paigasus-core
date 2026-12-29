#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Golden render of the two valid subsets, and of the HTTPRoute mode (SMA-694). --kube-version is
# pinned because helm's default moves with the binary, and these files are a byte pin.
# Re-baseline deliberately with --update; a golden change is a reviewable event, never a
# mechanical edit to clear a red.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CHART="$(cd "$HERE/.." && pwd)"
KUBE_VERSION="1.31.0"
UPDATE=0
if [ "${1:-}" = "--update" ]; then UPDATE=1; shift; fi
ec=0

# The "${X[@]+...}" guards below are load-bearing, not noise. MEASURED: bash 3.2.57
# treats "${A[@]}" on an EMPTY array as an unbound variable under `set -u`, so a
# no-argument run would abort before the first row. bash 5.x does not. Some gates in
# this repo run under 3.2.
BASE=("$@")

FIXED=(
  --kube-version "$KUBE_VERSION"
  --set ingress.host=console.example.test
  --set ingress.tlsSecretName=console-tls
  --set oidc.issuer=https://idp.example.test/realms/paigasus
  --set oidc.clientId=paigasus-console
  --set oidc.existingSecret=paigasus-console-secret
  --set postgres.existingSecret=paigasus-postgres-secret
  --set zones.iam.backend.apiKeysPepperSecret=paigasus-iam-pepper
  # zones.gateway.backend.url is REQUIRED whenever the gateway zone is enabled (Task 11b): the
  # chart does not deploy the gateway backend, so an "iam-and-gateway" render fails validation
  # without this. A fixture value, not a weakening of the refusal.
  --set zones.gateway.backend.url=http://gw.example.test:8088
)

render_one() {
  local name="$1"; shift
  local want="$HERE/golden/${name}.yaml" got
  # A bare `got="$(cmd)"` assignment aborts the whole script under set -e if cmd fails, cancelling
  # every row after it. Capture inside the if-condition instead, so a failing render is reported
  # and the battery keeps going.
  if ! got="$(helm template paigasus "$CHART" "${FIXED[@]+"${FIXED[@]}"}" "${BASE[@]+"${BASE[@]}"}" "$@" 2>&1)"; then
    echo "FAIL [$name]: expected a successful render"; printf '%s\n' "$got"; ec=1; return
  fi
  if [ "$UPDATE" -eq 1 ]; then
    mkdir -p "$HERE/golden"; printf '%s\n' "$got" > "$want"
    echo "  updated ${name}.yaml"; return
  fi
  if [ ! -f "$want" ]; then
    echo "FAIL [$name]: no golden file at $want — run render.sh --update"; ec=1; return
  fi
  if ! diff -u "$want" <(printf '%s\n' "$got"); then
    echo "FAIL [$name]: rendered output differs from the golden file"; ec=1
  else
    echo "  ok [$name]"
  fi
}

if helm lint "$CHART" "${FIXED[@]+"${FIXED[@]}"}" "${BASE[@]+"${BASE[@]}"}" >/dev/null; then
  :
else
  echo "FAIL: helm lint"; helm lint "$CHART" "${FIXED[@]+"${FIXED[@]}"}" "${BASE[@]+"${BASE[@]}"}" || true; ec=1
fi
render_one "iam-only"        --set zones.gateway.enabled=false
render_one "iam-and-gateway" --set zones.gateway.enabled=true
# SMA-694. A byte pin of the HTTPRoute shape: the Ingress off, one parentRef with a namespace, a
# chart-wide backendRequest merged with the gateway zone's 10m request default, one annotation.
render_one "iam-and-gateway-httproute" --set zones.gateway.enabled=true \
  --set ingress.enabled=false --set httpRoute.enabled=true \
  --set 'httpRoute.parentRefs[0].name=edge' --set 'httpRoute.parentRefs[0].namespace=kube-system' \
  --set 'httpRoute.parentRefs[0].sectionName=https' \
  --set httpRoute.timeouts.backendRequest=30s \
  --set 'httpRoute.annotations.example\.test/owner=platform'
# SMA-700. A byte pin of the DPoP projection: two URLs, %q-quoted, and the comment line.
render_one "iam-dpop" --set zones.gateway.enabled=false \
  --set zones.iam.backend.dpop.enabled=true \
  --set 'zones.iam.backend.dpop.forwardedBaseUrls[0]=https://gw.example.test' \
  --set 'zones.iam.backend.dpop.forwardedBaseUrls[1]=https://edge.example.test/api'
# SMA-753. A byte pin of the history-conditions projection: the env entry and its comment.
render_one "iam-history-conditions" --set zones.gateway.enabled=false \
  --set zones.iam.backend.toolPolicies.historyConditions=true
# SMA-1073. A byte pin of the agent-grants projection: the env entry and its comment.
render_one "iam-agent-grants" --set zones.gateway.enabled=false \
  --set zones.iam.backend.agentGrants.enabled=true
# SMA-911. A byte pin of the agent host. A values FILE, not --set only: a values file gives
# float64 numbers and --set gives int64 (spec 5.6). configToml is the file that the crate test
# the_chart_golden_config_boots parses.
render_one "agent-host" -f "$HERE/agent-host/values.yaml" \
  --set-file "agentHost.configToml=$HERE/agent-host/agent-host.toml"
# SMA-795. A byte pin of the gRPC port and PAIGASUS_AGENTS_GRPC_URL.
render_one "agent-host-grpc" -f "$HERE/agent-host/values.yaml" --set agentHost.grpcPort=9096 \
  --set-file "agentHost.configToml=$HERE/agent-host/agent-host-grpc.toml"
# SMA-799. A byte pin of every zone on: iam, gateway and agents, with the agent host and its gRPC
# port. The agents zone has no backend, so its service entry is the agent-host Service.
render_one "all-zones" -f "$HERE/agent-host/values.yaml" --set zones.gateway.enabled=true \
  --set zones.agents.enabled=true --set agentHost.grpcPort=9096 \
  --set-file "agentHost.configToml=$HERE/agent-host/agent-host-grpc.toml"
# SMA-972. A byte pin of IAM gRPC TLS: every zone and the agent host on, one Secret for the
# certificate and the CA. The crate test the_chart_golden_config_boots parses this TOML too.
render_one "iam-grpc-tls" -f "$HERE/agent-host/values.yaml" --set zones.gateway.enabled=true \
  --set zones.agents.enabled=true --set agentHost.grpcPort=9096 \
  --set zones.iam.backend.grpcTls.existingSecret=iam-grpc-tls \
  --set zones.iam.backend.grpcTls.caBundle.existingSecret=iam-grpc-tls \
  --set zones.iam.backend.grpcTls.caBundle.version=ca-1 \
  --set-file "agentHost.configToml=$HERE/agent-host/agent-host-iam-tls.toml"
# SMA-1064. A byte pin of agent-host gRPC TLS with every zone on: PAIGASUS_AGENTS_GRPC_URL has
# https://, gateway-console and agents-console get the CA, and iam-console gets none. The tag is a later one
# than the default, which R12 refuses with TLS on.
render_one "agent-host-grpc-tls" -f "$HERE/agent-host/values.yaml" --set zones.gateway.enabled=true \
  --set zones.agents.enabled=true --set agentHost.grpcPort=9096 \
  --set-string agentHost.image.tag=0.11.0 \
  --set agentHost.grpcTls.existingSecret=agent-host-grpc-tls \
  --set agentHost.grpcTls.caBundle.existingSecret=agent-host-grpc-tls \
  --set agentHost.grpcTls.caBundle.version=ca-1 \
  --set-file "agentHost.configToml=$HERE/agent-host/agent-host-grpc.toml"

if [ "$ec" -eq 0 ]; then echo "== chart render OK =="; fi
exit "$ec"
