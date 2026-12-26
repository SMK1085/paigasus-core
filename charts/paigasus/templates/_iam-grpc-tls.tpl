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
string stays empty, as for paigasus.idpCaKey. This helper walks the maps by hand, because nil and an
empty string must differ here: paigasus.iamGrpcTlsValue gives "" for both, and
paigasus.validateIamGrpcTls refuses only the empty string. `get` gives "" for an absent key, so
hasKey must decide. An absent key is the normal case under --reuse-values.
*/}}
{{- define "paigasus.iamGrpcCaKey" -}}
{{- $tls := get .Values.zones.iam.backend "grpcTls" -}}
{{- $ca := "" -}}
{{- if kindIs "map" $tls -}}{{- $ca = get $tls "caBundle" -}}{{- end -}}
{{- if and (kindIs "map" $ca) (hasKey $ca "key") (not (kindIs "invalid" (get $ca "key"))) -}}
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

{{/*
paigasus.validateIamGrpcTls: the refusals for zones.iam.backend.grpcTls (SMA-972, spec § 6.4).
paigasus.validate calls it. It reads the raw values and not the helpers above: a helper reads a
value of a wrong type as "not set", and the render would then be plain text with no error. Nil
counts as not set at each level. A message names the kind of a wrong value, never the value. An
unknown key is refused too, because a typo in a key name would have no effect and no error.

A CA source needs grpcTls.existingSecret. Without this refusal a CA setting could render beside an
http address. The key tls.key is refused for each source: in the certificate Secret it is the
private key of IAM, and every console pod mounts the named key. Secret keys are case-sensitive, so
only that exact name is refused. The other key rules are the rules of the API server for a key of a
Secret or a ConfigMap. The key becomes part of a path, so a "/" must not pass.

paigasus.validateIamBackend refuses the extraEnv names of this feature, and rule R11 of
paigasus.validateAgentHost checks the address of the agent host.
*/}}
{{- define "paigasus.validateIamGrpcTls" -}}
{{- $path := "zones.iam.backend.grpcTls" -}}
{{- /* get gives "" for an absent key, and "" itself is a wrong type here. So hasKey decides. */ -}}
{{- $backend := .Values.zones.iam.backend -}}
{{- $tls := get $backend "grpcTls" -}}
{{- if or (not (hasKey $backend "grpcTls")) (kindIs "invalid" $tls) -}}{{- $tls = dict -}}{{- end -}}
{{- if not (kindIs "map" $tls) -}}
{{- fail (printf "%s must be a map with the keys existingSecret and caBundle, got %s. Set the name of the certificate Secret in %s.existingSecret" $path (kindOf $tls) $path) -}}
{{- end -}}
{{- $ca := get $tls "caBundle" -}}
{{- if or (not (hasKey $tls "caBundle")) (kindIs "invalid" $ca) -}}{{- $ca = dict -}}{{- end -}}
{{- if not (kindIs "map" $ca) -}}
{{- fail (printf "%s.caBundle must be a map with the keys existingConfigMap, existingSecret, key and version, got %s. Set the name of the CA source in %s.caBundle.existingConfigMap or %s.caBundle.existingSecret" $path (kindOf $ca) $path $path) -}}
{{- end -}}
{{- range $k, $_ := $tls -}}
{{- if not (has $k (list "existingSecret" "caBundle")) -}}
{{- fail (printf "%s has the unknown key %q; the allowed keys are existingSecret and caBundle" $path $k) -}}
{{- end -}}
{{- end -}}
{{- range $k, $_ := $ca -}}
{{- if not (has $k (list "existingConfigMap" "existingSecret" "key" "version")) -}}
{{- fail (printf "%s.caBundle has the unknown key %q; the allowed keys are existingConfigMap, existingSecret, key and version" $path $k) -}}
{{- end -}}
{{- end -}}
{{- $strings := dict "existingSecret" (get $tls "existingSecret") -}}
{{- range $k := list "existingConfigMap" "existingSecret" "key" -}}
{{- $_ := set $strings (printf "caBundle.%s" $k) (get $ca $k) -}}
{{- end -}}
{{- range $k, $v := $strings -}}
{{- if not (or (kindIs "invalid" $v) (kindIs "string" $v)) -}}
{{- fail (printf "%s.%s must be a string, got %s. Quote the value in a values file, or use --set-string" $path $k (kindOf $v)) -}}
{{- end -}}
{{- end -}}
{{- $version := get $ca "version" -}}
{{- if not (has (kindOf $version) (list "invalid" "string" "int" "int64" "float64")) -}}
{{- fail (printf "%s.caBundle.version must be a string or a number, got %s. Quote the value in a values file, or use --set-string" $path (kindOf $version)) -}}
{{- end -}}
{{- $sources := list -}}
{{- range $k := list "existingConfigMap" "existingSecret" -}}
{{- if get $ca $k -}}{{- $sources = append $sources $k -}}{{- end -}}
{{- end -}}
{{- if gt (len $sources) 1 -}}
{{- fail (printf "%s.caBundle sets existingConfigMap and existingSecret. The clients of IAM trust one CA source. Clear one of the two" $path) -}}
{{- end -}}
{{- $key := get $ca "key" -}}
{{- $keySet := and (hasKey $ca "key") (kindIs "string" $key) -}}
{{- range $source := $sources -}}
{{- if not (get $tls "existingSecret") -}}
{{- fail (printf "%s.caBundle.%s is set, and %s.existingSecret is empty: IAM then serves plain text, and a client with a CA cannot use an http address. Set %s.existingSecret to the certificate Secret of IAM, or clear %s.caBundle.%s" $path $source $path $path $path $source) -}}
{{- end -}}
{{- if and $keySet (not (trim $key)) -}}
{{- fail (printf "%s.caBundle.key is empty while %s.caBundle.%s is set: every client pod mounts ONE key of that source, so the key must name it (the default is ca.crt)" $path $path $source) -}}
{{- end -}}
{{- end -}}
{{- if and $keySet (trim $key) -}}
{{- if eq $key "tls.key" -}}
{{- fail (printf "%s.caBundle.key is tls.key: that key holds the private key of IAM, and every console pod would mount it. Name the key that holds the CA certificate (the default is ca.crt)" $path) -}}
{{- end -}}
{{- if or (not (regexMatch `^[-._a-zA-Z0-9]+$` $key)) (gt (len $key) 253) (eq $key ".") (hasPrefix ".." $key) -}}
{{- fail (printf "%s.caBundle.key is not a valid key of a Secret or a ConfigMap. Use at most 253 letters, digits, \"-\", \"_\" and \".\", with no \"/\" and no \"..\" at the start (the default is ca.crt)" $path) -}}
{{- end -}}
{{- end -}}
{{- end -}}
