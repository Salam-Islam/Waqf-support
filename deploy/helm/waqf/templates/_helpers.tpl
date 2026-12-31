{{- define "waqf.selector" -}}
app.kubernetes.io/name: waqf
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{- define "waqf.labels" -}}
{{ include "waqf.selector" . }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{/* Le relais a son propre nom : ni le Service ni la règle réseau de l'application ne le prennent. */}}
{{- define "waqf.relaySelector" -}}
app.kubernetes.io/name: waqf-relay
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{- define "waqf.relayLabels" -}}
{{ include "waqf.relaySelector" . }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{- define "waqf.image" -}}
{{ .Values.image.repository }}@{{ .Values.image.digest }}
{{- end }}

{{/* Nom des objets : celui de l'installation, borné pour laisser la place des suffixes. */}}
{{- define "waqf.name" -}}
{{- if not (regexMatch "^[a-z]([-a-z0-9]*[a-z0-9])?$" .Release.Name) }}
{{- fail "nom d'installation : une lettre minuscule, puis lettres minuscules, chiffres ou tirets (exemple : waqf)" }}
{{- end -}}
{{ .Release.Name | trunc 45 | trimSuffix "-" }}
{{- end }}

{{/* Utilisateur du conteneur et enfermement commun : aucun droit, disque en lecture seule. */}}
{{- define "waqf.locked" -}}
securityContext:
  runAsUser: {{ . }}
  runAsGroup: {{ . }}
  allowPrivilegeEscalation: false
  readOnlyRootFilesystem: true
  capabilities: { drop: [ALL] }
{{- end }}

{{/* Secrets montés un par un (`subPath`) : l'application refuse un lien symbolique, et chaque conteneur ne voit que les siens. */}}
{{- define "waqf.secrets" -}}
{{- range $i, $key := . }}
{{- if $i }}{{ "\n" }}{{ end -}}
- { name: secrets, mountPath: /run/secrets/{{ $key }}, subPath: {{ $key }}, readOnly: true }
{{- end }}
{{- end }}
