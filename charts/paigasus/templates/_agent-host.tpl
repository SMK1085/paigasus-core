{{/* SPDX-License-Identifier: Apache-2.0 */}}

{{/*
The agent host (SMA-911, spec 5.3 to 5.5). Every read of .Values.agentHost goes through
paigasus.agentHostInto. The one exception is the map check of R0 in paigasus.validateAgentHost:
it must see a non-map value, and the reader turns a non-map value into an empty dict. Under
`helm upgrade --reuse-values` a release made before this block existed has no agentHost map, and
`agentHost: null` gives the same: both read the same defaults as a fresh release. The defaults in
this file equal the values.yaml defaults. This file has no negative-control fixture copy; a fixture
chart gets it from the live chart.
*/}}

{{/*
paigasus.agentHostInto takes (list $root $out) and sets $out.v to the agentHost values block when
it is a map, else to an empty dict. The one reader of .Values.agentHost.
*/}}
{{- define "paigasus.agentHostInto" -}}
{{- $root := index . 0 -}}
{{- $out := index . 1 -}}
{{- $a := $root.Values.agentHost | default dict -}}
{{- $_ := set $out "v" (ternary $a dict (kindIs "map" $a)) -}}
{{- end -}}

{{/*
paigasus.agentHostWalk takes (list $out $map $keys $default) and sets $out.v to the value at the
key path $keys, or to $default. Unlike `dig`, it does not fail when a step is not a map (the
operator writes configToml, so [metrics] can be a string), and a nil value counts as not set.
*/}}
{{- define "paigasus.agentHostWalk" -}}
{{- $out := index . 0 -}}
{{- $cur := index . 1 -}}
{{- $found := true -}}
{{- range $k := index . 2 -}}
{{- if and $found (kindIs "map" $cur) (hasKey $cur $k) (not (kindIs "invalid" (index $cur $k))) -}}
{{- $cur = index $cur $k -}}
{{- else -}}
{{- $found = false -}}
{{- end -}}
{{- end -}}
{{- $_ := set $out "v" (ternary $cur (index . 3) $found) -}}
{{- end -}}

{{/*
paigasus.agentHostEnabled yields "true" or "". Nil counts as not set, which is false here.
paigasus.validateAgentHost refuses a non-boolean value, so a quoted "false" never reaches an `if`.
*/}}
{{- define "paigasus.agentHostEnabled" -}}
{{- $o := dict -}}{{- include "paigasus.agentHostInto" (list . $o) -}}
{{- $w := dict -}}{{- include "paigasus.agentHostWalk" (list $w $o.v (list "enabled") false) -}}
{{- if $w.v -}}true{{- end -}}
{{- end -}}

{{/*
paigasus.agentHostGrpcPort (SMA-795) yields agentHost.grpcPort as decimal text, or "" when the value
is nil or absent. A values file gives float64 and --set gives int64; int normalizes both.
paigasus.validateAgentHost (R9) refuses every other kind, so the cast never sees a string here.
*/}}
{{- define "paigasus.agentHostGrpcPort" -}}
{{- $o := dict -}}{{- include "paigasus.agentHostInto" (list . $o) -}}
{{- $w := dict -}}{{- include "paigasus.agentHostWalk" (list $w $o.v (list "grpcPort") "") -}}
{{- if $w.v -}}{{- printf "%d" (int $w.v) -}}{{- end -}}
{{- end -}}

{{- define "paigasus.agentHostServiceMonitorEnabled" -}}
{{- $o := dict -}}{{- include "paigasus.agentHostInto" (list . $o) -}}
{{- $w := dict -}}{{- include "paigasus.agentHostWalk" (list $w $o.v (list "metrics" "serviceMonitor" "enabled") false) -}}
{{- if $w.v -}}true{{- end -}}
{{- end -}}

{{- define "paigasus.agentHostPrometheusRuleEnabled" -}}
{{- $o := dict -}}{{- include "paigasus.agentHostInto" (list . $o) -}}
{{- $w := dict -}}{{- include "paigasus.agentHostWalk" (list $w $o.v (list "metrics" "prometheusRule" "enabled") false) -}}
{{- if $w.v -}}true{{- end -}}
{{- end -}}

{{/*
paigasus.agentHostHttpPort: the HTTP port of the agent host, as decimal text. The Service port and
PAIGASUS_SERVICES.agents (SMA-799) both read it. The Service, the container port and AGENT_HOST_HTTP_ADDR read it too.
*/}}
{{- define "paigasus.agentHostHttpPort" -}}
8086
{{- end -}}

{{/* paigasus.agentHostName: the name of every agent-host object. */}}
{{- define "paigasus.agentHostName" -}}
{{- include "paigasus.name" (list . "agent-host") -}}
{{- end -}}

{{/*
paigasus.agentHostLabels: the selector labels of the agent host. The name label is "agent-host",
so no other Service of the chart matches the ServiceMonitor selector.
*/}}
{{- define "paigasus.agentHostLabels" -}}
app.kubernetes.io/name: agent-host
app.kubernetes.io/instance: {{ .Release.Name | quote }}
{{- end -}}

{{/*
paigasus.agentHostConfig takes (list $root $out). It sets $out.raw to the configToml value as
written (a string, or another kind that R2 refuses) and $out.cfg to its parsed TOML. $out.cfg is
an empty dict when configToml is not a string, and holds the key "Error" when it is not valid TOML.
*/}}
{{- define "paigasus.agentHostConfig" -}}
{{- $root := index . 0 -}}
{{- $out := index . 1 -}}
{{- $o := dict -}}{{- include "paigasus.agentHostInto" (list $root $o) -}}
{{- $raw := dig "configToml" "" $o.v -}}
{{- $_ := set $out "raw" $raw -}}
{{- if kindIs "string" $raw -}}
{{- $_ := set $out "cfg" (fromToml $raw) -}}
{{- else -}}
{{- $_ := set $out "cfg" dict -}}
{{- end -}}
{{- end -}}

{{- define "paigasus.agentHostConfigMountPath" -}}
/etc/paigasus/agent-host
{{- end -}}

{{- define "paigasus.agentHostSecretsMountPath" -}}
/etc/paigasus/agent-host-secrets
{{- end -}}

{{/*
paigasus.agentHostTagUpTo takes (list $root $agentHost $floor). It gives the agent-host image tag when
that tag is $floor or earlier, else "". An empty tag is the appVersion. It reads a tag X.Y.Z, with or
without "v" and a suffix. Each other tag gives "", because the chart cannot know its version. A tag with
a digest is such a tag. R12 and R14 use it.
*/}}
{{- define "paigasus.agentHostTagUpTo" -}}
{{- $tag := dig "image" "tag" "" (index . 1) | default (index . 0).Chart.AppVersion | toString -}}
{{- if regexMatch "^v?(0|[1-9][0-9]{0,8})[.](0|[1-9][0-9]{0,8})[.](0|[1-9][0-9]{0,8})(-[0-9A-Za-z.-]+)?$" $tag -}}
{{- $version := semver (regexFind "[0-9]+[.][0-9]+[.][0-9]+" $tag) -}}
{{- if le ($version.Compare (semver (index . 2))) 0 -}}
{{- $tag -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
paigasus.validateAgentHost (spec 5.5). R0 runs always. R1 to R14 run only when agentHost.enabled
is true.
*/}}
{{- define "paigasus.validateAgentHost" -}}
{{- /* R0. The one raw read of .Values.agentHost: the reader would hide a non-map value. */ -}}
{{- $rawBlock := .Values.agentHost -}}
{{- if not (or (kindIs "invalid" $rawBlock) (kindIs "map" $rawBlock)) -}}
{{- fail (printf "agentHost must be a map, got %s" (kindOf $rawBlock)) -}}
{{- end -}}
{{- $o := dict -}}{{- include "paigasus.agentHostInto" (list . $o) -}}
{{- $a := $o.v -}}
{{- /* R0, externalAgents (SMA-1045). Its own text: the map has no key "enabled". */ -}}
{{- $ew := dict -}}{{- include "paigasus.agentHostWalk" (list $ew $a (list "externalAgents") dict) -}}
{{- if not (kindIs "map" $ew.v) -}}
{{- fail (printf "agentHost.externalAgents must be a map, got %s %q; set agentHost.externalAgents.recipientPublicKeySecret" (kindOf $ew.v) (toString $ew.v)) -}}
{{- end -}}
{{- /* R0, maps. A typo such as metrics.prometheusRule=true would render nothing, and a string additionalLabels stops merge. */ -}}
{{- range $p := list (list "metrics") (list "metrics" "serviceMonitor") (list "metrics" "prometheusRule") (list "metrics" "serviceMonitor" "additionalLabels") (list "metrics" "prometheusRule" "additionalLabels") -}}
{{- $w := dict -}}{{- include "paigasus.agentHostWalk" (list $w $a $p dict) -}}
{{- if not (kindIs "map" $w.v) -}}
{{- fail (printf "agentHost.%s must be a map, got %s %q; %s" (join "." $p) (kindOf $w.v) (toString $w.v) (ternary "set the labels as key: value pairs" (printf "to switch it on, set agentHost.%s.enabled" (join "." $p)) (eq (last $p) "additionalLabels"))) -}}
{{- end -}}
{{- end -}}
{{- range $p := list (list "enabled") (list "metrics" "serviceMonitor" "enabled") (list "metrics" "prometheusRule" "enabled") -}}
{{- $w := dict -}}{{- include "paigasus.agentHostWalk" (list $w $a $p false) -}}
{{- if not (kindIs "bool" $w.v) -}}
{{- fail (printf "agentHost.%s must be true or false (a boolean), got %s %q; a quoted \"false\" is a string and is true" (join "." $p) (kindOf $w.v) (toString $w.v)) -}}
{{- end -}}
{{- end -}}
{{- if include "paigasus.agentHostEnabled" . -}}
{{- /* R1. */ -}}
{{- if not (dig "database" "existingSecret" "" $a) -}}
{{- fail "agentHost.database.existingSecret is required when agentHost.enabled is true; it must hold key \"database-url\", the DSN of the agent host's OWN database (not postgres.existingSecret)" -}}
{{- end -}}
{{- /* R2. */ -}}
{{- $c := dict -}}{{- include "paigasus.agentHostConfig" (list . $c) -}}
{{- if not (kindIs "string" $c.raw) -}}
{{- fail (printf "agentHost.configToml must be a string (the text of agent-host.toml), got %s" (kindOf $c.raw)) -}}
{{- end -}}
{{- if not (trim $c.raw) -}}
{{- fail "agentHost.configToml is required when agentHost.enabled is true: the text of agent-host.toml" -}}
{{- end -}}
{{- $cfg := $c.cfg -}}
{{- if hasKey $cfg "Error" -}}
{{- fail (printf "agentHost.configToml is not valid TOML: %v" (index $cfg "Error")) -}}
{{- end -}}
{{- /* R3. */ -}}
{{- if hasKey $cfg "http_addr" -}}
{{- fail "agentHost.configToml sets http_addr; the chart sets AGENT_HOST_HTTP_ADDR, which overrides it in silence. Remove the key" -}}
{{- end -}}
{{- if hasKey $cfg "database_url" -}}
{{- fail "agentHost.configToml sets database_url; the chart sets AGENT_HOST_DATABASE_URL, which overrides it in silence, and a DSN in a ConfigMap leaks its password. Use agentHost.database.existingSecret" -}}
{{- end -}}
{{- /* R4. The scheme is optional: async-nats reads a value with no "://" as nats://<value>, so "u:p@host:4222" holds a password too. The url crate accepts any run of / and \ after the colon of a special scheme, so "https:/u:p@h" holds one as well. */ -}}
{{- range $p := list (list "nats" "url") (list "permissions" "decisions" "url") (list "gateway" "base_url") (list "iam" "grpc_addr") (list "memory" "s3" "endpoint") -}}
{{- $w := dict -}}{{- include "paigasus.agentHostWalk" (list $w $cfg $p "") -}}
{{- if regexMatch `^\s*([A-Za-z][A-Za-z0-9+.-]*:[/\\]*)?[^/?#]*@` ($w.v | toString) -}}
{{- fail (printf "agentHost.configToml: %s holds a user name or a password. A ConfigMap is no place for a secret: use a *_file key and agentHost.secretFiles" (join "." $p)) -}}
{{- end -}}
{{- end -}}
{{- /* R5. */ -}}
{{- if include "paigasus.agentHostServiceMonitorEnabled" . -}}
{{- $w := dict -}}{{- include "paigasus.agentHostWalk" (list $w $cfg (list "metrics" "addr") "") -}}
{{- if $w.v -}}
{{- fail "agentHost.metrics.serviceMonitor.enabled is true, and agentHost.configToml sets metrics.addr; /metrics then leaves port 8086, so the ServiceMonitor scrapes nothing. Remove metrics.addr" -}}
{{- end -}}
{{- $w := dict -}}{{- include "paigasus.agentHostWalk" (list $w $cfg (list "metrics" "enabled") true) -}}
{{- if and (kindIs "bool" $w.v) (not $w.v) -}}
{{- fail "agentHost.metrics.serviceMonitor.enabled is true, and agentHost.configToml sets metrics.enabled = false; the agent host then serves no /metrics, so the ServiceMonitor scrapes nothing" -}}
{{- end -}}
{{- end -}}
{{- /* R6. */ -}}
{{- if dig "gateway" "apiKeySecret" "" $a -}}
{{- $w := dict -}}{{- include "paigasus.agentHostWalk" (list $w $cfg (list "gateway" "api_key_file") "") -}}
{{- if $w.v -}}
{{- fail "agentHost.gateway.apiKeySecret is set, and agentHost.configToml also sets gateway.api_key_file; the chart's AGENT_HOST_GATEWAY__API_KEY_FILE overrides it in silence. Remove one of the two" -}}
{{- end -}}
{{- $w := dict -}}{{- include "paigasus.agentHostWalk" (list $w $cfg (list "gateway" "base_url") "") -}}
{{- if not $w.v -}}
{{- fail "agentHost.gateway.apiKeySecret is set, and agentHost.configToml has no gateway.base_url; the agent host refuses a key with no gateway" -}}
{{- end -}}
{{- end -}}
{{- /* R13 (SMA-1045). */ -}}
{{- $rw := dict -}}{{- include "paigasus.agentHostWalk" (list $rw $a (list "externalAgents" "recipientPublicKeySecret") "") -}}
{{- if $rw.v -}}
{{- $w := dict -}}{{- include "paigasus.agentHostWalk" (list $w $cfg (list "external_agents" "recipient_public_key_file") "") -}}
{{- if $w.v -}}
{{- fail "agentHost.externalAgents.recipientPublicKeySecret is set, and agentHost.configToml also sets external_agents.recipient_public_key_file; the chart's AGENT_HOST_EXTERNAL_AGENTS__RECIPIENT_PUBLIC_KEY_FILE overrides it in silence. Remove one of the two" -}}
{{- end -}}
{{- /* R14 (SMA-1045). An agent host up to 0.11.1 refuses the unknown setting at boot. */ -}}
{{- with include "paigasus.agentHostTagUpTo" (list $ $a "0.11.1") -}}
{{- fail (printf "agentHost.externalAgents.recipientPublicKeySecret is set, and the agent host image tag %s does not know the setting: it refuses an unknown key and does not start. Set agentHost.image.tag to a version later than 0.11.1, or remove agentHost.externalAgents.recipientPublicKeySecret" .) -}}
{{- end -}}
{{- end -}}
{{- /* R6b. SMA-986: the agent host reads its models from IAM. Its Config::validate refuses [[models]]. A TOML comment is not parsed, so only a real table is refused. */ -}}
{{- if hasKey $cfg "models" -}}
{{- fail "agentHost.configToml has [[models]]; the agent host no longer reads it and refuses to boot. Make the models in IAM (ModelService) and remove [[models]] from agentHost.configToml" -}}
{{- end -}}
{{- /* R7. A values file gives float64, --set and fromToml give int64; int normalizes all three. */ -}}
{{- $w := dict -}}{{- include "paigasus.agentHostWalk" (list $w $cfg (list "outbox" "send_timeout_secs") 30) -}}
{{- $send := int $w.v -}}
{{- $grace := int (dig "terminationGracePeriodSeconds" 60 $a) -}}
{{- $floor := add $send 12 -}}
{{- if le $grace $floor -}}
{{- fail (printf "agentHost.terminationGracePeriodSeconds is %d: it must be more than outbox.send_timeout_secs + 12 (%d s), or a pod stop cuts off the outbox drain" $grace $floor) -}}
{{- end -}}
{{- /* R8. */ -}}
{{- $files := dig "secretFiles" list $a -}}
{{- if not (kindIs "slice" $files) -}}
{{- fail (printf "agentHost.secretFiles must be a list of {name, secretName, key}, got %s" (kindOf $files)) -}}
{{- end -}}
{{- $seen := dict -}}
{{- range $i, $f := $files -}}
{{- if not (and (kindIs "map" $f) (dig "name" "" $f) (dig "secretName" "" $f) (dig "key" "" $f)) -}}
{{- fail (printf "agentHost.secretFiles[%d] needs name, secretName and key" $i) -}}
{{- end -}}
{{- $name := $f.name | toString -}}
{{- if or (not (regexMatch "^[a-z0-9]([-a-z0-9]*[a-z0-9])?$" $name)) (gt (len $name) 56) -}}
{{- fail (printf "agentHost.secretFiles[%d].name %q is not a DNS-1123 label of at most 56 characters (the volume name secret-<name> must fit 63)" $i $name) -}}
{{- end -}}
{{- if eq $name "gateway" -}}
{{- fail (printf "agentHost.secretFiles[%d].name %q is reserved for agentHost.gateway.apiKeySecret" $i $name) -}}
{{- end -}}
{{- if hasKey $seen $name -}}
{{- fail (printf "agentHost.secretFiles[%d].name %q is already used by agentHost.secretFiles[%d]" $i $name (index $seen $name)) -}}
{{- end -}}
{{- $_ := set $seen $name $i -}}
{{- end -}}
{{- /* R9 (SMA-795). A nil value counts as not set, as --reuse-values from an older release gives. */ -}}
{{- $g := dict -}}{{- include "paigasus.agentHostWalk" (list $g $a (list "grpcPort") nil) -}}
{{- if not (kindIs "invalid" $g.v) -}}
{{- $gk := kindOf $g.v -}}
{{- if not (and (has $gk (list "int" "int64" "float64")) (eq (float64 $g.v) (floor (float64 $g.v))) (ge (float64 $g.v) 1.0) (le (float64 $g.v) 65535.0) (ne (int $g.v) 8086)) -}}
{{- fail (printf "agentHost.grpcPort must be an integer from 1 to 65535 and not 8086 (the http port), got %s %v" $gk $g.v) -}}
{{- end -}}
{{- /* R9, metrics port. The host refuses a grpc_addr on the port of metrics.addr at boot, so the render refuses it first. */ -}}
{{- $mw := dict -}}{{- include "paigasus.agentHostWalk" (list $mw $cfg (list "metrics" "addr") "") -}}
{{- if and (kindIs "string" $mw.v) (hasSuffix (printf ":%d" (int $g.v)) $mw.v) -}}
{{- fail (printf "agentHost.grpcPort must be an integer from 1 to 65535 and not 8086 (the http port), and not the port of metrics.addr; got %d, and agentHost.configToml sets metrics.addr = %q" (int $g.v) $mw.v) -}}
{{- end -}}
{{- /* R10 (SMA-795). The agent host opens the listener from configToml, so the port must agree. */ -}}
{{- $port := int $g.v -}}
{{- $ga := dig "grpc_addr" "" $cfg -}}
{{- if not (and (kindIs "string" $ga) (hasSuffix (printf ":%d" $port) $ga)) -}}
{{- fail (printf "agentHost.grpcPort is %d, and agentHost.configToml has no grpc_addr with that port; set grpc_addr = \"0.0.0.0:%d\" (it needs [iam])" $port $port) -}}
{{- end -}}
{{- /* R10, loopback. A listener on a loopback address cannot take a connection from the console pod. */ -}}
{{- if regexMatch "(?i)^(127\\.[0-9]+\\.[0-9]+\\.[0-9]+|localhost|\\[::1\\]):" $ga -}}
{{- fail (printf "agentHost.configToml grpc_addr %q is a loopback address, so the console cannot reach it; set grpc_addr = \"0.0.0.0:%d\"" $ga $port) -}}
{{- end -}}
{{- /* R10, socket address. The agent host parses grpc_addr as a SocketAddr, so a named host stops its start. */ -}}
{{- if not (regexMatch "^(((25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])\\.){3}(25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])|\\[[0-9A-Fa-f:.]+\\]):[0-9]+$" $ga) -}}
{{- fail (printf "agentHost.configToml grpc_addr %q must be an IPv4 literal or a bracketed IPv6 literal with a port, because the agent host parses it as a socket address and refuses a host name; set grpc_addr = \"0.0.0.0:%d\"" $ga $port) -}}
{{- end -}}
{{- end -}}
{{- include "paigasus.validateAgentHostIam" (list . $cfg) -}}
{{- /* R12 (SMA-1064). */ -}}
{{- include "paigasus.validateAgentHostGrpcTls" (list . $cfg) -}}
{{- end -}}
{{- end -}}

{{/*
paigasus.validateAgentHostIam (R11, SMA-972 spec § 6.4) takes (list $root $cfg), with the parsed
configToml. When iam.grpc_addr names the IAM Service of this chart, the scheme, the port, the TLS
mode and the CA must agree with zones.iam.backend. Another host is another IAM, and only the last
two rules apply to it: a ca_cert_path in the mount directory must name the file that the chart
mounts. The Service has four names, each also with a trailing dot. The host, the scheme
and the mode are compared without regard to case. A path or a slash after the port has no effect.
An address with no port, or with no scheme, still names the Service, and the agent host cannot use
it. A value of a wrong type counts as not set: the agent host refuses it at boot.
A message shows the correct address and never a value of configToml.
*/}}
{{- define "paigasus.validateAgentHostIam" -}}
{{- $root := index . 0 -}}
{{- $cfg := index . 1 -}}
{{- $got := dict -}}
{{- range $k, $p := dict "addr" (list "iam" "grpc_addr") "mode" (list "iam" "tls" "mode") "ca" (list "iam" "tls" "ca_cert_path") -}}
{{- $w := dict -}}{{- include "paigasus.agentHostWalk" (list $w $cfg $p "") -}}
{{- $_ := set $got $k (ternary $w.v "" (kindIs "string" $w.v)) -}}
{{- end -}}
{{- $caKind := include "paigasus.iamGrpcCaKind" $root -}}
{{- $caDir := include "paigasus.iamGrpcCaMountPath" $root -}}
{{- $svc := include "paigasus.name" (list $root "iam-backend") -}}
{{- $names := list -}}
{{- range $suffix := list "" (printf ".%s" $root.Release.Namespace) (printf ".%s.svc" $root.Release.Namespace) (printf ".%s.svc.cluster.local" $root.Release.Namespace) -}}
{{- $names = append $names (lower (printf "%s%s" $svc $suffix)) -}}
{{- end -}}
{{- $authority := regexFind `^([a-z][a-z0-9+.-]*://)?[^/?#]*` (lower $got.addr) -}}
{{- $scheme := regexFind `^[a-z][a-z0-9+.-]*://` $authority -}}
{{- $hostPort := trimPrefix $scheme $authority -}}
{{- $port := trimPrefix ":" (regexFind `:[0-9]*$` $hostPort) -}}
{{- $host := regexReplaceAll `:[0-9]*$` $hostPort "" | trimSuffix "." -}}
{{- if has $host $names -}}
{{- $want := int $root.Values.zones.iam.backend.grpcPort -}}
{{- $fix := printf "https://%s:%d" $svc $want -}}
{{- if ne $scheme "https://" -}}
{{- fail (printf "agentHost.configToml: iam.grpc_addr names the IAM Service of this chart without the https:// scheme. The agent host refuses this address, because the link carries credentials. Set zones.iam.backend.grpcTls.existingSecret, and set iam.grpc_addr = %q" $fix) -}}
{{- end -}}
{{- if not (include "paigasus.iamGrpcTlsSecret" $root) -}}
{{- fail "agentHost.configToml: iam.grpc_addr names the IAM Service of this chart with https://, and zones.iam.backend.grpcTls.existingSecret is empty, so IAM serves plain text and the agent host cannot connect. Set zones.iam.backend.grpcTls.existingSecret" -}}
{{- end -}}
{{- if ne (atoi $port) $want -}}
{{- fail (printf "agentHost.configToml: iam.grpc_addr names the IAM Service of this chart with another port than zones.iam.backend.grpcPort. Set iam.grpc_addr = %q" $fix) -}}
{{- end -}}
{{- if eq (lower $got.mode) "loopback_insecure" -}}
{{- fail "agentHost.configToml: iam.grpc_addr names the IAM Service of this chart, and iam.tls has mode = \"loopback_insecure\". The agent host accepts that mode only for a loopback address. Set mode = \"tls\"" -}}
{{- end -}}
{{- if and $caKind (not (trim $got.ca)) -}}
{{- fail (printf "agentHost.configToml: iam.grpc_addr names the IAM Service of this chart, zones.iam.backend.grpcTls.caBundle names a CA, and iam.tls has no ca_cert_path, so the agent host does not trust the certificate. Set ca_cert_path = \"%s/%s\" in iam.tls" $caDir (include "paigasus.iamGrpcCaKey" $root)) -}}
{{- end -}}
{{- end -}}
{{- if and $got.ca (hasPrefix (printf "%s/" $caDir) (printf "%s/" (clean $got.ca))) -}}
{{- $caFile := printf "%s/%s" $caDir (include "paigasus.iamGrpcCaKey" $root) -}}
{{- if and $caKind (ne (clean $got.ca) $caFile) -}}
{{- fail (printf "agentHost.configToml: iam.tls.ca_cert_path is not the file that zones.iam.backend.grpcTls.caBundle.key mounts. Set ca_cert_path = %q" $caFile) -}}
{{- end -}}
{{- if not $caKind -}}
{{- fail (printf "agentHost.configToml: iam.tls.ca_cert_path is under %s, and zones.iam.backend.grpcTls.caBundle names no CA, so the file does not exist and the agent host does not start. Set zones.iam.backend.grpcTls.caBundle.existingConfigMap or existingSecret, or remove ca_cert_path" $caDir) -}}
{{- end -}}
{{- end -}}
{{- end -}}
