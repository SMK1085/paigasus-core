{{/* SPDX-License-Identifier: Apache-2.0 */}}

{{/*
TLS on the agent-host gRPC port (SMA-1064): agentHost.grpcTls. The rules that every grpcTls block
shares are in _grpc-tls.tpl. Each helper takes the ROOT context. With agentHost.enabled false, or with
no grpcTls.existingSecret, each one gives "", and the render is the plain-text render, byte for byte.
*/}}

{{/*
paigasus.agentHostGrpcTlsSecret: the Secret with tls.crt and tls.key, or "" for plain text.
*/}}
{{- define "paigasus.agentHostGrpcTlsSecret" -}}
{{- if include "paigasus.agentHostEnabled" . -}}
{{- $o := dict -}}{{- include "paigasus.agentHostInto" (list . $o) -}}
{{- include "paigasus.grpcTlsValue" (list $o.v "existingSecret") -}}
{{- end -}}
{{- end -}}

{{/*
paigasus.agentHostGrpcScheme: the scheme of PAIGASUS_AGENTS_GRPC_URL, https or http.
*/}}
{{- define "paigasus.agentHostGrpcScheme" -}}
{{- if include "paigasus.agentHostGrpcTlsSecret" . -}}https{{- else -}}http{{- end -}}
{{- end -}}

{{- define "paigasus.agentHostGrpcTlsMountPath" -}}
/etc/paigasus/agent-host-grpc-tls
{{- end -}}

{{- define "paigasus.agentHostGrpcCaMountPath" -}}
/etc/paigasus/agent-host-grpc-ca
{{- end -}}

{{/*
paigasus.agentHostGrpcCaMounted takes (list $root $zoneId). It gives "true" when the console of that
zone mounts the CA, else "". Only gateway-console and agents-console call the agent host. It needs a CA
source AND grpcTls.existingSecret: a console with a CA and an http address fails on each call.
*/}}
{{- define "paigasus.agentHostGrpcCaMounted" -}}
{{- $root := index . 0 -}}
{{- if and (has (index . 1) (list "gateway" "agents")) (include "paigasus.agentHostGrpcTlsSecret" $root) -}}
{{- $o := dict -}}{{- include "paigasus.agentHostInto" (list $root $o) -}}
{{- if include "paigasus.grpcTlsCaKind" $o.v -}}
true
{{- end -}}
{{- end -}}
{{- end -}}

{{/*
paigasus.agentHostGrpcCaFile: the path of the CA file in a console pod.
*/}}
{{- define "paigasus.agentHostGrpcCaFile" -}}
{{- $o := dict -}}{{- include "paigasus.agentHostInto" (list . $o) -}}
{{- printf "%s/%s" (include "paigasus.agentHostGrpcCaMountPath" .) (include "paigasus.grpcTlsCaKey" $o.v) -}}
{{- end -}}

{{- define "paigasus.agentHostGrpcCaVersion" -}}
{{- $o := dict -}}{{- include "paigasus.agentHostInto" (list . $o) -}}
{{- include "paigasus.grpcTlsValue" (list $o.v "caBundle" "version") -}}
{{- end -}}

{{- define "paigasus.agentHostGrpcCaVolume" -}}
{{- $o := dict -}}{{- include "paigasus.agentHostInto" (list . $o) -}}
{{- include "paigasus.grpcTlsCaVolume" (list $o.v "agent-host-grpc-ca") -}}
{{- end -}}

{{/*
paigasus.validateAgentHostGrpcTls takes (list $root $cfg), $cfg is the parsed configToml. R12 of
paigasus.validateAgentHost. The chart sets AGENT_HOST_GRPC_TLS__CERT_PATH and __KEY_PATH, and these win
over the file. With [grpc_tls] only in configToml, the agent host serves TLS and the consoles get an
http address. So the table is refused in each case.
*/}}
{{- define "paigasus.validateAgentHostGrpcTls" -}}
{{- $o := dict -}}{{- include "paigasus.agentHostInto" (list (index . 0) $o) -}}
{{- include "paigasus.validateGrpcTls" (list $o.v "agentHost.grpcTls" "the agent host") -}}
{{- if hasKey (index . 1) "grpc_tls" -}}
{{- fail "agentHost.configToml has [grpc_tls]; the chart sets the two paths itself, and the consoles need an https address. Remove [grpc_tls], and set agentHost.grpcTls.existingSecret to the certificate Secret" -}}
{{- end -}}
{{- if and (include "paigasus.grpcTlsValue" (list $o.v "existingSecret")) (not (include "paigasus.agentHostGrpcPort" (index . 0))) -}}
{{- fail "agentHost.grpcTls.existingSecret is set, and agentHost.grpcPort is not: there is no gRPC port that can use the certificate. Set agentHost.grpcPort, and grpc_addr with the same port in agentHost.configToml" -}}
{{- end -}}
{{- end -}}
