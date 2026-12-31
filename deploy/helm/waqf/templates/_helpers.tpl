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

{{/* Dépôt GitHub d'où viennent les versions : celui de l'image, sauf réglage. Une image d'un autre registre n'en dit rien : le même nom sur
GitHub peut être à n'importe qui. Vide : inconnu, permis seulement si personne ne cherche les versions. */}}
{{- define "waqf.source" -}}
{{- $source := .Values.updates.source }}
{{- if and (not $source) (regexMatch "^ghcr\\.io/[A-Za-z0-9-]+/[A-Za-z0-9._-]+$" .Values.image.repository) }}
{{- $source = trimPrefix "ghcr.io/" .Values.image.repository }}
{{- end }}
{{- if and (not $source) .Values.updates.check }}
{{- fail "updates.source : « organisation/dépôt » attendu, celui des versions, car l'image ne vient pas de ghcr.io" }}
{{- end -}}
{{ $source }}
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
