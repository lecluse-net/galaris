<p align="right"><strong>Français</strong> · <a href="../../en/dev/monitoring.md">English</a></p>

# Diagnostiquer les lenteurs HTTP

`GET /api/incidents/metrics` expose les métriques au format texte Prometheus.
Utiliser HTTPS et un jeton Bearer avec INCIDENT_ACCESS ou INCIDENT_EDIT.
Ces droits permettent aussi de lire le journal des incidents.

L’histogramme `galaris_http_duration_seconds` mesure le délai jusqu’aux en-têtes
par méthode et modèle de route. `galaris_http_server_errors_total` compte les 5xx.
Les jauges `galaris_db_*` décrivent le pool et les autres sessions du même rôle et
de la même base au moment de la collecte. Les mesures CPU et mémoire du cgroup v2
et les octets lus et écrits par le processus sont fournis si disponibles.
