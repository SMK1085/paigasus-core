{{/* SPDX-License-Identifier: Apache-2.0 */}}

{{/*
The closed service-slug registry. parseServiceMap validates every PAIGASUS_SERVICES key against
the TypeScript SERVICE_SLUGS and THROWS on an unknown one, in every console, at first request.
Keep this list equal to ts/packages/paigasus-discovery/src/core/state.ts.
*/}}
{{- define "paigasus.serviceSlugs" -}}
iam gateway agents
{{- end -}}

{{- define "paigasus.fullname" -}}
{{- printf "%s-%s" .Release.Name .Chart.Name | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{/*
paigasus.name truncates the COMBINED name (release-chart-suffix), not the base. Callers append a
suffix such as "-gateway-console" (16 chars), "-iam-console" (12), "-iam-backend" (12), "-zonemap"
(8) or "-console-env" (12) to paigasus.fullname's already-63-char-truncated base, which can push a
long release name's resource names past Kubernetes' 63-character limit. Call with a two-element
list: (list $ "<suffix>"), e.g. (list $ (printf "%s-backend" $id)).
*/}}
{{/*
Build a resource name that keeps its SUFFIX intact.

Truncating the combined string is not enough. MEASURED at a 52-character release name: the suffix
is cut away entirely, so `iam-backend` and `iam-console` both become `<release>-paigasus-i` — two
Deployments and two Services sharing one name. `helm install` then applies one over the other and
silently destroys a resource, while `helm template` renders it happily and `helm lint` passes.

So the BASE is truncated to whatever room the suffix leaves, and the suffix is appended afterwards.
Distinct suffixes therefore always yield distinct names, whatever the release is called.
*/}}
{{- define "paigasus.name" -}}
{{- $ctx := index . 0 -}}
{{- $suffix := index . 1 -}}
{{- $room := int (sub 63 (add1 (len $suffix))) -}}
{{- $base := printf "%s-%s" $ctx.Release.Name $ctx.Chart.Name | trunc $room | trimSuffix "-" -}}
{{- printf "%s-%s" $base $suffix -}}
{{- end -}}

{{/*
paigasus.ingressEnabled (SMA-695) yields "true" or "". Read through `dig` with the default true: a
release made before ingress.enabled existed has no such key under `helm upgrade --reuse-values`,
and a plain .Values.ingress.enabled would read nil and delete the live Ingress with no warning. A
nil value also counts as "not set": Helm keeps a null when no chart default shadows it.
paigasus.validate refuses a non-boolean value, so a quoted "false" never reaches this `if`.
The nil branch (`kindIs "invalid"`) is untested by design: with the chart default present, `helm
template` cannot produce a nil value, so it was measured on a prototype without the default
(spec § 4.2).
*/}}
{{- define "paigasus.ingressEnabled" -}}
{{- $v := dig "enabled" true .Values.ingress -}}
{{- if or $v (kindIs "invalid" $v) -}}true{{- end -}}
{{- end -}}

{{- define "paigasus.enabledZones" -}}
{{- $out := list -}}
{{- range $id, $z := .Values.zones -}}
{{- if $z.enabled -}}{{- $out = append $out $id -}}{{- end -}}
{{- end -}}
{{- join " " (sortAlpha $out) -}}
{{- end -}}

{{/*
Every refusal lives here, and every template calls this first. Helm aborts on the first `fail` it
reaches and evaluation order across files is not a stable contract, so a refusal placed in one
template would fire only when that template happens to render first.
*/}}
{{- define "paigasus.validate" -}}
{{- $enabled := splitList " " (include "paigasus.enabledZones" .) | compact -}}
{{- $slugs := splitList " " (include "paigasus.serviceSlugs" .) -}}
{{- range $id, $z := .Values.zones -}}
{{- if and $z.enabled (not (has $id $slugs)) -}}
{{- fail (printf "zones.%s: \"%s\" is not a known service slug (expected one of %s). parseServiceMap would throw in EVERY console at first request." $id $id (join ", " $slugs)) -}}
{{- end -}}
{{- end -}}
{{- $ingressEnabled := dig "enabled" true .Values.ingress -}}
{{- if not (or (kindIs "bool" $ingressEnabled) (kindIs "invalid" $ingressEnabled)) -}}
{{- fail (printf "ingress.enabled must be true or false (a boolean), got %s %q; a quoted \"false\" is a string and would keep the Ingress" (kindOf $ingressEnabled) (toString $ingressEnabled)) -}}
{{- end -}}
{{- if and (include "paigasus.ingressEnabled" .) (not .Values.ingress.tlsSecretName) -}}
{{- fail "ingress.tlsSecretName is required; PAIGASUS_PUBLIC_ORIGIN is validated as https and __Host-pgs_sid requires Secure, so the ingress must terminate TLS. Or set ingress.enabled: false when TLS ends in front of the chart's Services" -}}
{{- end -}}
{{- if not .Values.oidc.issuer -}}
{{- fail "oidc.issuer is required" -}}
{{- end -}}
{{- if not .Values.oidc.clientId -}}
{{- fail "oidc.clientId is required" -}}
{{- end -}}
{{- if not .Values.oidc.existingSecret -}}
{{- fail "oidc.existingSecret is required; it must hold keys oidc-client-secret and session-redis-url" -}}
{{- end -}}
{{- if not .Values.postgres.existingSecret -}}
{{- fail "postgres.existingSecret is required; it must hold key \"database-url\", the complete Postgres DSN" -}}
{{- end -}}
{{- if not .Values.zones.iam.backend.apiKeysPepperSecret -}}
{{- fail "zones.iam.backend.apiKeysPepperSecret is required; IamConfig::validate hard-fails boot without it" -}}
{{- end -}}
{{- if and .Values.zones.gateway.enabled .Values.zones.gateway.backend.deploy -}}
{{- fail "zones.gateway.backend.deploy is true: this chart cannot run the gateway backend. It has no values for the settings and the secrets of the gateway. Run the gateway outside this chart, and supply its address through zones.gateway.backend.url instead (decision D9)" -}}
{{- end -}}
{{- if not .Values.zones.iam.backend.deploy -}}
{{- fail "zones.iam.backend.deploy is false: this chart deploys the IAM backend itself (see decision D2), and an external IAM is not supported yet" -}}
{{- end -}}
{{- if eq (len $enabled) 0 -}}
{{- fail "at least one zone must be enabled; a chart with no zone serves nothing" -}}
{{- end -}}
{{- if and (has "gateway" $enabled) (not (has "iam" $enabled)) -}}
{{- fail "the gateway zone requires the iam zone: gateway-console's PAIGASUS_SERVICES schema refuses to construct without an \"iam\" entry, so its pods would crash-loop" -}}
{{- end -}}
{{/*
Each enabled zone's basePath must be a legal, distinct path prefix.

An empty path, or one without a leading `/`, renders an Ingress the API server rejects. A DUPLICATE
path is worse and quieter: two rules claim the same prefix, one console becomes unreachable, and
`PAIGASUS_ZONES` carries two zones on one path — which `zoneMapFromJson` refuses at first request,
in EVERY console. The TypeScript already rejects it; the chart should never render it.
*/}}
{{- $seenPaths := dict -}}
{{- range $id, $z := .Values.zones -}}
{{- if $z.enabled -}}
{{- if not (hasPrefix "/" ($z.basePath | toString)) -}}
{{- fail (printf "zones.%s.basePath is %q: it must be a path beginning with \"/\", such as \"/%s\"" $id $z.basePath $id) -}}
{{- end -}}
{{- if hasSuffix "/" ($z.basePath | toString) -}}
{{- fail (printf "zones.%s.basePath is %q: it must not end in \"/\" — canonicalBasePath in @paigasus/next-config refuses a trailing slash" $id $z.basePath) -}}
{{- end -}}
{{- if hasKey $seenPaths ($z.basePath | toString) -}}
{{- fail (printf "zones.%s.basePath %q is already used by zone %q: two ingress rules would claim one prefix, one console would be unreachable, and zoneMapFromJson refuses a duplicate base path in every console" $id $z.basePath (index $seenPaths ($z.basePath | toString))) -}}
{{- end -}}
{{- $_ := set $seenPaths ($z.basePath | toString) $id -}}
{{- end -}}
{{- end -}}
{{- /* The agents zone has no backend: the agent host serves it (SMA-799). */ -}}
{{- if has "agents" $enabled -}}
{{- if not (has "iam" $enabled) -}}
{{- fail "the agents zone requires the iam zone (zones.iam.enabled): agents-console's PAIGASUS_SERVICES schema refuses to construct without an \"iam\" entry, so its pods would crash-loop" -}}
{{- end -}}
{{- if not (include "paigasus.agentHostEnabled" .) -}}
{{- fail "the agents zone requires agentHost.enabled: the agents console reads the agent host, and PAIGASUS_SERVICES.agents is the address of its Service" -}}
{{- end -}}
{{- if not (include "paigasus.agentHostGrpcPort" .) -}}
{{- fail "the agents zone requires agentHost.grpcPort: the agents console calls the agent host over gRPC, and PAIGASUS_AGENTS_GRPC_URL is rendered only when the port is set" -}}
{{- end -}}
{{- end -}}
{{- range $id, $z := .Values.zones -}}
{{- if and $z.enabled (ne $id "agents") (not $z.backend.deploy) (not $z.backend.url) -}}
{{- fail (printf "zones.%s.backend.url is required when zones.%s.backend.deploy is false" $id $id) -}}
{{- end -}}
{{- end -}}
{{- if not .Values.ingress.host -}}
{{- fail "ingress.host is required; it is the single origin every zone's cookie is scoped to, and it feeds PAIGASUS_PUBLIC_ORIGIN, so it is required also when ingress.enabled is false" -}}
{{- end -}}
{{- $host := .Values.ingress.host | toString -}}
{{- if or (contains "/" $host) (contains ":" $host) -}}
{{- fail (printf "ingress.host must be a bare host name with no scheme, path or port, got %q; PAIGASUS_PUBLIC_ORIGIN is https://<ingress.host>" $host) -}}
{{- end -}}
{{- if and (include "paigasus.idpCaConfigMap" .) (not (include "paigasus.idpCaKey" .)) -}}
{{- fail "oidc.caBundle.key is empty while oidc.caBundle.existingConfigMap is set: every pod mounts ONE key of that ConfigMap, so the key must name it (the default is ca.crt)" -}}
{{- end -}}
{{- include "paigasus.validateIamGrpcTls" . -}}
{{- include "paigasus.validateIamBackend" . -}}
{{- include "paigasus.validateHttpRoute" . -}}
{{- include "paigasus.validateAgentHost" . -}}
{{- if has "gateway" $enabled -}}
{{- include "paigasus.validateGatewayGrpc" . -}}
{{- end -}}
{{- end -}}

{{- define "paigasus.zoneMapJson" -}}
{{- $m := dict -}}
{{- range $id, $z := .Values.zones -}}
{{- /* NEGATIVE-CONTROL FIXTURE (ci/helm-render): skips an ENABLED gateway zone. */ -}}
{{- if and $z.enabled (ne $id "gateway") -}}{{- $_ := set $m $id $z.basePath -}}{{- end -}}
{{- end -}}
{{- toJson $m -}}
{{- end -}}

{{- define "paigasus.serviceMapJson" -}}
{{- $m := dict -}}
{{- $root := . -}}
{{- range $id, $z := .Values.zones -}}
{{- if $z.enabled -}}
{{- if eq $id "agents" -}}
{{- /* No backend. The address is the HTTP port of the agent-host Service (SMA-799). */ -}}
{{- $_ := set $m $id (printf "http://%s:%s" (include "paigasus.agentHostName" $root) (include "paigasus.agentHostHttpPort" $root)) -}}
{{- else if $z.backend.deploy -}}
{{- $svcName := include "paigasus.name" (list $root (printf "%s-backend" $id)) -}}
{{- $_ := set $m $id (printf "http://%s:%d" $svcName (int $z.backend.httpPort)) -}}
{{- else -}}
{{- $_ := set $m $id $z.backend.url -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- toJson $m -}}
{{- end -}}

{{/*
oidc.caBundle (SMA-513 PR 3). Read through `dig`, never as .Values.oidc.caBundle.<key>: a release
made before this value existed has no caBundle map under `helm upgrade --reuse-values`, and
`--set oidc.caBundle=null` deletes it, so the plain path is a nil-pointer template error. `include`
always yields a STRING, so a numeric `--set oidc.caBundle.version=2` still hashes.
*/}}
{{- define "paigasus.idpCaConfigMap" -}}
{{- dig "caBundle" "existingConfigMap" "" .Values.oidc -}}
{{- end -}}

{{- define "paigasus.idpCaKey" -}}
{{- dig "caBundle" "key" "ca.crt" .Values.oidc -}}
{{- end -}}

{{- define "paigasus.idpCaVersion" -}}
{{- dig "caBundle" "version" "" .Values.oidc -}}
{{- end -}}

{{- define "paigasus.idpCaMountPath" -}}
/etc/paigasus/idp-ca
{{- end -}}
