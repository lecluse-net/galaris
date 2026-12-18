<p align="right"><a href="../../fr/dev/monitoring.md">Français</a> · <strong>English</strong></p>

# Investigating slow HTTP requests

`GET /api/incidents/metrics` exposes Prometheus text metrics.
Use HTTPS and a bearer token with INCIDENT_ACCESS or INCIDENT_EDIT.
These privileges also grant access to the incident journal.

The `galaris_http_duration_seconds` histogram measures time to response headers
by method and route template. `galaris_http_server_errors_total` counts 5xx responses.
The `galaris_db_*` gauges describe the pool and other sessions sharing the same role
and database at scrape time. CPU and memory for cgroup v2 and process storage
bytes read and written are included when available.
