# 0363 — Détection et masquage des secrets dans le texte

Décision du 30 décembre 2026. Les traces MCP, les résumés et les champs
éditoriaux partagent les mêmes fonctions de détection et de masquage.
Aucun module spécialisé de core ne couvre le texte libre.

La bibliothèque Rust `core.util` accueille les fonctions simples et génériques
qui ne relèvent naturellement d’aucun module existant. C’est le cas de
`safe_text` et `redact_secrets`.
Les appelants conservent leurs décisions de refus ou de masquage.
Le traitement HTML reste dans `core.editorial`.
