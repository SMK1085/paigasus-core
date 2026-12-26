{{/* SPDX-License-Identifier: Apache-2.0 */}}

{{/*
TLS on the IAM gRPC port (SMA-972): zones.iam.backend.grpcTls. Each helper takes the ROOT context,
except paigasus.iamGrpcTlsValue. A release made before the value has no grpcTls map under
`helm upgrade --reuse-values`, and `--set ...=null` can leave a nil at each level. Nil counts as not
set, and the render is then the plain-text render, byte for byte. So read these values only through
these helpers.
*/}}

{{/*
paigasus.iamGrpcTlsValue: one value under grpcTls as a string. The argument is a list: the root
context, then the path below grpcTls, for example (list . "caBundle" "key"). An absent value, a nil
at any level and a parent that is not a map all give "". Without this, `include` of a nil value
gives the text "<no value>", which counts as set.
*/}}
{{- define "paigasus.iamGrpcTlsValue" -}}
{{- $v := (index . 0).Values.zones.iam.backend -}}
{{- range (concat (list "grpcTls") (rest .)) -}}
{{- if kindIs "map" $v -}}{{- $v = get $v . -}}{{- else -}}{{- $v = "" -}}{{- end -}}
{{- end -}}
{{- if not (or (kindIs "invalid" $v) (kindIs "map" $v)) -}}{{- toString $v -}}{{- end -}}
{{- end -}}

{{/*
paigasus.iamGrpcTlsSecret: the Secret with tls.crt and tls.key, or "" for plain text.
*/}}
{{- define "paigasus.iamGrpcTlsSecret" -}}
{{- include "paigasus.iamGrpcTlsValue" (list . "existingSecret") -}}
{{- end -}}

{{/*
paigasus.iamGrpcScheme: the scheme of the IAM gRPC address, https or http.
*/}}
{{- define "paigasus.iamGrpcScheme" -}}
{{- if include "paigasus.iamGrpcTlsSecret" . -}}https{{- else -}}http{{- end -}}
{{- end -}}

{{/*
paigasus.iamGrpcCaKind: the kind of the CA source that caBundle names: configMap, secret or "".
It does not look at grpcTls.existingSecret. A template that mounts the CA asks
paigasus.iamGrpcCaMounted.
*/}}
{{- define "paigasus.iamGrpcCaKind" -}}
{{- if include "paigasus.iamGrpcTlsValue" (list . "caBundle" "existingConfigMap") -}}
configMap
{{- else if include "paigasus.iamGrpcTlsValue" (list . "caBundle" "existingSecret") -}}
secret
{{- end -}}
{{- end -}}

{{/*
paigasus.iamGrpcCaName: the name of that ConfigMap or Secret, or "".
*/}}
{{- define "paigasus.iamGrpcCaName" -}}
{{- include "paigasus.iamGrpcTlsValue" (list . "caBundle" "existingConfigMap") | default (include "paigasus.iamGrpcTlsValue" (list . "caBundle" "existingSecret")) -}}
{{- end -}}

{{/*
paigasus.iamGrpcCaKey: the one key that the clients mount. Absent or nil gives ca.crt. An empty
string stays empty, as for paigasus.idpCaKey.
*/}}
{{- define "paigasus.iamGrpcCaKey" -}}
{{- $tls := get .Values.zones.iam.backend "grpcTls" -}}
{{- $ca := "" -}}
{{- if kindIs "map" $tls -}}{{- $ca = get $tls "caBundle" -}}{{- end -}}
{{- if and (kindIs "map" $ca) (not (kindIs "invalid" (get $ca "key"))) -}}
{{- include "paigasus.iamGrpcTlsValue" (list . "caBundle" "key") -}}
{{- else -}}
ca.crt
{{- end -}}
{{- end -}}

{{- define "paigasus.iamGrpcCaVersion" -}}
{{- include "paigasus.iamGrpcTlsValue" (list . "caBundle" "version") -}}
{{- end -}}

{{- define "paigasus.iamGrpcTlsMountPath" -}}
/etc/paigasus/iam-grpc-tls
{{- end -}}

{{- define "paigasus.iamGrpcCaMountPath" -}}
/etc/paigasus/iam-grpc-ca
{{- end -}}

{{/*
paigasus.iamGrpcCaMounted: "true" when the clients of IAM mount the CA, else "". It needs a CA
source AND grpcTls.existingSecret: a console with a CA and an http address fails on each IAM call.
*/}}
{{- define "paigasus.iamGrpcCaMounted" -}}
{{- if and (include "paigasus.iamGrpcTlsSecret" .) (include "paigasus.iamGrpcCaKind" .) -}}
true
{{- end -}}
{{- end -}}

{{/*
paigasus.iamGrpcCaVolume: the volume of the CA, for the consoles and the agent host. `items` names
one key, so a client pod never gets tls.key when the source is the certificate Secret of IAM. No
defaultMode: the console pods have no fsGroup, and 0440 would stop user 65532 from reading the file.
*/}}
{{- define "paigasus.iamGrpcCaVolume" -}}
- name: iam-grpc-ca
{{- if eq (include "paigasus.iamGrpcCaKind" .) "secret" }}
  secret:
    secretName: {{ include "paigasus.iamGrpcCaName" . | quote }}
{{- else }}
  configMap:
    name: {{ include "paigasus.iamGrpcCaName" . | quote }}
{{- end }}
    items:
      - key: {{ include "paigasus.iamGrpcCaKey" . | quote }}
        path: {{ include "paigasus.iamGrpcCaKey" . | quote }}
{{- end -}}
