{{/* SPDX-License-Identifier: Apache-2.0 */}}

{{/*
The gateway gRPC listener as the gateway console sees it (SMA-1159): zones.gateway.backend.grpcUrl
and zones.gateway.backend.grpcTls.caBundle. The chart does not run the gateway, so there is no
certificate Secret here, only the CA of the clients. The CA rules are the ones of _grpc-tls.tpl. Each
helper takes the ROOT context, except where noted. With no grpcUrl each one gives "", and the render
is the render without the value, byte for byte. Only the gateway console gets the two variables, in
its pod env: no other pod must call this listener.
*/}}

{{/*
paigasus.gatewayGrpcUrl: the address, or "". A release made before the value has no key under
`helm upgrade --reuse-values`, and `get` of an absent key gives "".
*/}}
{{- define "paigasus.gatewayGrpcUrl" -}}
{{- $url := get .Values.zones.gateway.backend "grpcUrl" -}}
{{- if kindIs "string" $url -}}{{- $url -}}{{- end -}}
{{- end -}}

{{- define "paigasus.gatewayGrpcCaMountPath" -}}
/etc/paigasus/gateway-grpc-ca
{{- end -}}

{{/*
paigasus.gatewayGrpcCaMounted takes (list $root $zoneId). It gives "true" when the console of that
zone mounts the CA, else "". Only gateway-console calls the listener, and only with an address.
*/}}
{{- define "paigasus.gatewayGrpcCaMounted" -}}
{{- $root := index . 0 -}}
{{- if and (eq (index . 1) "gateway") (include "paigasus.gatewayGrpcUrl" $root) -}}
{{- if include "paigasus.grpcTlsCaKind" $root.Values.zones.gateway.backend -}}
true
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "paigasus.gatewayGrpcCaFile" -}}
{{- printf "%s/%s" (include "paigasus.gatewayGrpcCaMountPath" .) (include "paigasus.grpcTlsCaKey" .Values.zones.gateway.backend) -}}
{{- end -}}

{{- define "paigasus.gatewayGrpcCaVersion" -}}
{{- include "paigasus.grpcTlsValue" (list .Values.zones.gateway.backend "caBundle" "version") -}}
{{- end -}}

{{- define "paigasus.gatewayGrpcCaVolume" -}}
{{- include "paigasus.grpcTlsCaVolume" (list .Values.zones.gateway.backend "gateway-grpc-ca") -}}
{{- end -}}

{{/*
paigasus.gatewayGrpcUrlValid takes the address (a string), not the root context. It gives "true" for
an address that the chart permits, else "".

The console parses the value with the URL parser of Node, and an address that it refuses makes each
page of the gateway console answer 500. So this rule must NOT be less strict than that parser. It is
more strict in some cases (port 0, an empty label, a number that is not a dotted IPv4 address).
tests/gateway-grpc-urls.txt holds the values that a test of each side runs.
*/}}
{{- define "paigasus.gatewayGrpcUrlValid" -}}
{{- $url := . -}}
{{- $ok := false -}}
{{- if regexMatch `^https?://(\[[0-9A-Fa-f:]+\]|[A-Za-z0-9_.-]+)(:[0-9]{1,5})?$` $url -}}
{{- $authority := regexReplaceAll `^https?://` $url "" -}}
{{- $port := regexFind `:[0-9]+$` $authority -}}
{{- $host := trimSuffix $port $authority -}}
{{- $portOk := true -}}
{{- if $port -}}
{{- $number := atoi (regexReplaceAll `^:0*` $port "") -}}
{{- $portOk = and (ge $number 1) (le $number 65535) -}}
{{- end -}}
{{- $hostOk := false -}}
{{- if hasPrefix "[" $host -}}
{{- /* IPv6: eight groups, or at most seven groups with one "::". */ -}}
{{- $inner := trimSuffix "]" (trimPrefix "[" $host) -}}
{{- $full := regexMatch `^[0-9A-Fa-f]{1,4}(:[0-9A-Fa-f]{1,4}){7}$` $inner -}}
{{- $short := and (regexMatch `^([0-9A-Fa-f]{1,4}(:[0-9A-Fa-f]{1,4})*)?::([0-9A-Fa-f]{1,4}(:[0-9A-Fa-f]{1,4})*)?$` $inner) (le (len (regexFindAll `[0-9A-Fa-f]+` $inner -1)) 7) -}}
{{- $hostOk = or $full $short -}}
{{- else -}}
{{- $name := trimSuffix "." $host -}}
{{- if regexMatch `^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)*$` $name -}}
{{- /* A host with a number as its last label is an IPv4 address for the parser. */ -}}
{{- if regexMatch `^([0-9]+|0[xX][0-9A-Fa-f]*)$` (last (splitList "." $name)) -}}
{{- $hostOk = regexMatch `^((25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])\.){3}(25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])$` $name -}}
{{- else -}}
{{- $hostOk = true -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $ok = and $portOk $hostOk -}}
{{- end -}}
{{- if $ok -}}true{{- end -}}
{{- end -}}

{{/*
paigasus.validateGatewayGrpc: the refusals, for an enabled gateway zone. It reads the raw values,
because a helper reads a value of a wrong type as "not set". A message never holds the address: an
address with user information can hold a password.
*/}}
{{- define "paigasus.validateGatewayGrpc" -}}
{{- $path := "zones.gateway.backend" -}}
{{- $backend := .Values.zones.gateway.backend -}}
{{- $url := get $backend "grpcUrl" -}}
{{- if or (not (hasKey $backend "grpcUrl")) (kindIs "invalid" $url) -}}{{- $url = "" -}}{{- end -}}
{{- if not (kindIs "string" $url) -}}
{{- fail (printf "%s.grpcUrl must be a string, got %s" $path (kindOf $url)) -}}
{{- end -}}
{{- if and $url (not (include "paigasus.gatewayGrpcUrlValid" $url)) -}}
{{- fail (printf "%s.grpcUrl must be an address of the form http://host or https://host, with an optional port from 1 to 65535, and with no user, no path, no final slash and no space. The host is a DNS name in ASCII, an IPv4 address or an IPv6 address in brackets" $path) -}}
{{- end -}}
{{- $tls := get $backend "grpcTls" -}}
{{- if or (not (hasKey $backend "grpcTls")) (kindIs "invalid" $tls) -}}{{- $tls = dict -}}{{- end -}}
{{- if not (kindIs "map" $tls) -}}
{{- fail (printf "%s.grpcTls must be a map with the key caBundle, got %s" $path (kindOf $tls)) -}}
{{- end -}}
{{- range $k, $_ := $tls -}}
{{- if ne $k "caBundle" -}}
{{- fail (printf "%s.grpcTls has the unknown key %q; the only key is caBundle, because this chart does not run the gateway" $path $k) -}}
{{- end -}}
{{- end -}}
{{- $ca := get $tls "caBundle" -}}
{{- if or (not (hasKey $tls "caBundle")) (kindIs "invalid" $ca) -}}{{- $ca = dict -}}{{- end -}}
{{- if not (kindIs "map" $ca) -}}
{{- fail (printf "%s.grpcTls.caBundle must be a map with the keys existingConfigMap, existingSecret, key and version, got %s" $path (kindOf $ca)) -}}
{{- end -}}
{{- range $k, $v := $ca -}}
{{- if not (has $k (list "existingConfigMap" "existingSecret" "key" "version")) -}}
{{- fail (printf "%s.grpcTls.caBundle has the unknown key %q; the allowed keys are existingConfigMap, existingSecret, key and version" $path $k) -}}
{{- end -}}
{{- if not (or (kindIs "invalid" $v) (kindIs "string" $v) (and (eq $k "version") (has (kindOf $v) (list "int" "int64" "float64")))) -}}
{{- fail (printf "%s.grpcTls.caBundle.%s must be a string, got %s. Quote the value in a values file, or use --set-string" $path $k (kindOf $v)) -}}
{{- end -}}
{{- end -}}
{{- if and (get $ca "existingConfigMap") (get $ca "existingSecret") -}}
{{- fail (printf "%s.grpcTls.caBundle sets existingConfigMap and existingSecret. The console trusts one CA source. Clear one of the two" $path) -}}
{{- end -}}
{{- range $source := list "existingConfigMap" "existingSecret" -}}
{{- if and (get $ca $source) (not (hasPrefix "https://" $url)) -}}
{{- fail (printf "%s.grpcTls.caBundle.%s is set, and %s.grpcUrl is not an https address: a client with a CA cannot use it. Set an https address, or clear %s.grpcTls.caBundle.%s" $path $source $path $path $source) -}}
{{- end -}}
{{- end -}}
{{- $key := get $ca "key" -}}
{{- if and (hasKey $ca "key") (kindIs "string" $key) (or (get $ca "existingConfigMap") (get $ca "existingSecret")) -}}
{{- if eq $key "tls.key" -}}
{{- fail (printf "%s.grpcTls.caBundle.key is tls.key: that key holds a private key. Name the key that holds the CA certificate (the default is ca.crt)" $path) -}}
{{- end -}}
{{- if or (not (regexMatch `^[-._a-zA-Z0-9]+$` $key)) (gt (len $key) 253) (eq $key ".") (hasPrefix ".." $key) -}}
{{- fail (printf "%s.grpcTls.caBundle.key is not a valid key of a Secret or a ConfigMap. Use at most 253 letters, digits, \"-\", \"_\" and \".\" (the default is ca.crt)" $path) -}}
{{- end -}}
{{- end -}}
{{- end -}}
