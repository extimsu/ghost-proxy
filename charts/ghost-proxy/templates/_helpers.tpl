{{- define "ghost-proxy.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{- define "ghost-proxy.fullname" -}}
{{- if .Values.fullnameOverride }}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- $name := default .Chart.Name .Values.nameOverride }}
{{- if contains $name .Release.Name }}
{{- .Release.Name | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}
{{- end }}

{{- define "ghost-proxy.selectorLabels" -}}
app.kubernetes.io/name: {{ include "ghost-proxy.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{- define "ghost-proxy.labels" -}}
helm.sh/chart: {{ printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" }}
{{ include "ghost-proxy.selectorLabels" . }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{- define "ghost-proxy.serviceAccountName" -}}
{{- if .Values.serviceAccount.create }}
{{- default (include "ghost-proxy.fullname" .) .Values.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.serviceAccount.name }}
{{- end }}
{{- end }}

{{- define "ghost-proxy.image" -}}
{{- if .Values.image.digest }}
{{- printf "%s@%s" .Values.image.repository .Values.image.digest }}
{{- else }}
{{- printf "%s:%s" .Values.image.repository (default .Chart.AppVersion .Values.image.tag) }}
{{- end }}
{{- end }}

{{/* The Secret holding GHOST_AUTH, and its key. */}}
{{- define "ghost-proxy.authSecret" -}}
{{- default (printf "%s-auth" (include "ghost-proxy.fullname" .)) .Values.auth.existingSecret }}
{{- end }}
{{- define "ghost-proxy.authKey" -}}
{{- if .Values.auth.existingSecret }}{{ .Values.auth.existingSecretKey }}{{ else }}GHOST_AUTH{{ end }}
{{- end }}

{{- define "ghost-proxy.usersSecret" -}}
{{- if .Values.auth.usersSecret }}{{ .Values.auth.usersSecret }}{{ else if .Values.auth.users }}{{ printf "%s-users" (include "ghost-proxy.fullname" .) }}{{ end }}
{{- end }}

{{- define "ghost-proxy.tlsSecret" -}}
{{- if .Values.tls.secretName }}{{ .Values.tls.secretName }}{{ else if .Values.tls.certManager.enabled }}{{ printf "%s-tls" (include "ghost-proxy.fullname" .) }}{{ end }}
{{- end }}

{{/* Listeners with a port in this pod (an rtcp:// listener has none: it listens on the last hop). */}}
{{- define "ghost-proxy.localListeners" -}}
{{- $out := list }}
{{- range .Values.listeners }}
{{- if .port }}
{{- $out = append $out . }}
{{- end }}
{{- end }}
{{- toJson $out }}
{{- end }}

{{/* Local listeners that go on the Service (all but those with service: false). */}}
{{- define "ghost-proxy.serviceListeners" -}}
{{- $out := list }}
{{- range (include "ghost-proxy.localListeners" . | fromJsonArray) }}
{{- if not (and (hasKey . "service") (eq (toString .service) "false")) }}
{{- $out = append $out . }}
{{- end }}
{{- end }}
{{- toJson $out }}
{{- end }}

{{/* The port the TCP probes use. */}}
{{- define "ghost-proxy.probePort" -}}
{{- $port := 0 }}
{{- range .Values.listeners }}
{{- if and (eq $port 0) .port (ne (default "TCP" .protocol) "UDP") (or (not $.Values.probes.listener) (eq .name $.Values.probes.listener)) }}
{{- $port = int .port }}
{{- end }}
{{- end }}
{{- $port }}
{{- end }}

{{/* The first listener a plain HTTP proxy client can log in to with GHOST_AUTH: http:// or auto,
     no TLS, no WebSocket, no authFile= (whose users replace GHOST_AUTH). */}}
{{- define "ghost-proxy.testListener" -}}
{{- $found := dict }}
{{- range .Values.listeners }}
{{- $u := .url | lower }}
{{- if and (not $found.port) .port (not (contains "authfile=" $u)) (or (hasPrefix "http://" $u) (hasPrefix "auto://" $u) (hasPrefix ":" $u) (not (contains "://" $u))) }}
{{- $_ := set $found "port" .port }}
{{- end }}
{{- end }}
{{- $found.port | default "" }}
{{- end }}
