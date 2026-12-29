{{/* SPDX-License-Identifier: Apache-2.0 */}}

{{/*
The grpcTls values block of a gRPC server (SMA-972, SMA-1064). Two servers have one:
zones.iam.backend.grpcTls (_iam-grpc-tls.tpl) and agentHost.grpcTls (_agent-host-grpc-tls.tpl). Each
helper here takes the PARENT map, the one that holds the key grpcTls. A release made before the value
has no grpcTls map under `helm upgrade --reuse-values`, and `--set ...=null` can leave a nil at each
level. Nil counts as not set.
*/}}

{{/*
paigasus.grpcTlsValue: one value under grpcTls as a string. The argument is a list: the parent map,
then the path below grpcTls, for example (list $parent "caBundle" "key"). An absent value, a nil
at any level and a parent that is not a map all give "". Without this, `include` of a nil value
gives the text "<no value>", which counts as set.
*/}}
{{- define "paigasus.grpcTlsValue" -}}
{{- $v := index . 0 -}}
{{- range (concat (list "grpcTls") (rest .)) -}}
{{- if kindIs "map" $v -}}{{- $v = get $v . -}}{{- else -}}{{- $v = "" -}}{{- end -}}
{{- end -}}
{{- if not (or (kindIs "invalid" $v) (kindIs "map" $v)) -}}{{- toString $v -}}{{- end -}}
{{- end -}}

{{/*
paigasus.grpcTlsCaKind: the kind of the CA source that caBundle names: configMap, secret or "".
It does not look at grpcTls.existingSecret.
*/}}
{{- define "paigasus.grpcTlsCaKind" -}}
{{- if include "paigasus.grpcTlsValue" (list . "caBundle" "existingConfigMap") -}}
configMap
{{- else if include "paigasus.grpcTlsValue" (list . "caBundle" "existingSecret") -}}
secret
{{- end -}}
{{- end -}}

{{/*
paigasus.grpcTlsCaName: the name of that ConfigMap or Secret, or "".
*/}}
{{- define "paigasus.grpcTlsCaName" -}}
{{- include "paigasus.grpcTlsValue" (list . "caBundle" "existingConfigMap") | default (include "paigasus.grpcTlsValue" (list . "caBundle" "existingSecret")) -}}
{{- end -}}

{{/*
paigasus.grpcTlsCaKey: the one key that the clients mount. Absent or nil gives ca.crt. An empty
string stays empty, as for paigasus.idpCaKey. This helper walks the maps by hand, because nil and an
empty string must differ here: paigasus.grpcTlsValue gives "" for both, and
paigasus.validateGrpcTls refuses only the empty string. `get` gives "" for an absent key, so
hasKey must decide. An absent key is the normal case under --reuse-values.
*/}}
{{- define "paigasus.grpcTlsCaKey" -}}
{{- $tls := get . "grpcTls" -}}
{{- $ca := "" -}}
{{- if kindIs "map" $tls -}}{{- $ca = get $tls "caBundle" -}}{{- end -}}
{{- if and (kindIs "map" $ca) (hasKey $ca "key") (not (kindIs "invalid" (get $ca "key"))) -}}
{{- include "paigasus.grpcTlsValue" (list . "caBundle" "key") -}}
{{- else -}}
ca.crt
{{- end -}}
{{- end -}}

{{/*
paigasus.grpcTlsCaVolume: the volume of the CA for a client pod. The argument is a list: the parent
map and the name of the volume. `items` names one key, so a client pod never gets tls.key when the
source is the certificate Secret of the server. No defaultMode: the console pods have no fsGroup, and
0440 would stop user 65532 from reading the file.
*/}}
{{- define "paigasus.grpcTlsCaVolume" -}}
{{- $parent := index . 0 -}}
- name: {{ index . 1 }}
{{- if eq (include "paigasus.grpcTlsCaKind" $parent) "secret" }}
  secret:
    secretName: {{ include "paigasus.grpcTlsCaName" $parent | quote }}
{{- else }}
  configMap:
    name: {{ include "paigasus.grpcTlsCaName" $parent | quote }}
{{- end }}
    items:
      - key: {{ include "paigasus.grpcTlsCaKey" $parent | quote }}
        path: {{ include "paigasus.grpcTlsCaKey" $parent | quote }}
{{- end -}}

{{/*
paigasus.validateGrpcTls: the refusals for one grpcTls block (SMA-972, spec § 6.4). The argument is a
list: the parent map, the path of the block for the messages, and the name of the server. It reads
the raw values and not the helpers above: a helper reads a value of a wrong type as "not set", and
the render would then be plain text with no error. Nil counts as not set at each level. A message names the kind of a wrong value, never the value. An
unknown key is refused too, because a typo in a key name would have no effect and no error.

A CA source needs grpcTls.existingSecret. Without this refusal a CA setting could render beside an
http address. The key tls.key is refused for each source: in the certificate Secret it is the
private key of the server, and the console pods mount the named key. Secret keys are case-sensitive, so
only that exact name is refused. The other key rules are the rules of the API server for a key of a
Secret or a ConfigMap. The key becomes part of a path, so a "/" must not pass.
*/}}
{{- define "paigasus.validateGrpcTls" -}}
{{- $backend := index . 0 -}}
{{- $path := index . 1 -}}
{{- $server := index . 2 -}}
{{- /* get gives "" for an absent key, and "" itself is a wrong type here. So hasKey decides. */ -}}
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
{{- fail (printf "%s.caBundle sets existingConfigMap and existingSecret. The clients of %s trust one CA source. Clear one of the two" $path $server) -}}
{{- end -}}
{{- $key := get $ca "key" -}}
{{- $keySet := and (hasKey $ca "key") (kindIs "string" $key) -}}
{{- range $source := $sources -}}
{{- if not (get $tls "existingSecret") -}}
{{- fail (printf "%s.caBundle.%s is set, and %s.existingSecret is empty: %s then serves plain text, and a client with a CA cannot use an http address. Set %s.existingSecret to the certificate Secret of %s, or clear %s.caBundle.%s" $path $source $path $server $path $server $path $source) -}}
{{- end -}}
{{- if and $keySet (not (trim $key)) -}}
{{- fail (printf "%s.caBundle.key is empty while %s.caBundle.%s is set: every client pod mounts ONE key of that source, so the key must name it (the default is ca.crt)" $path $path $source) -}}
{{- end -}}
{{- end -}}
{{- if and $keySet (trim $key) -}}
{{- if eq $key "tls.key" -}}
{{- fail (printf "%s.caBundle.key is tls.key: that key holds the private key of %s, and every console pod would mount it. Name the key that holds the CA certificate (the default is ca.crt)" $path $server) -}}
{{- end -}}
{{- if or (not (regexMatch `^[-._a-zA-Z0-9]+$` $key)) (gt (len $key) 253) (eq $key ".") (hasPrefix ".." $key) -}}
{{- fail (printf "%s.caBundle.key is not a valid key of a Secret or a ConfigMap. Use at most 253 letters, digits, \"-\", \"_\" and \".\", with no \"/\" and no \"..\" at the start (the default is ca.crt)" $path) -}}
{{- end -}}
{{- end -}}
{{- end -}}
