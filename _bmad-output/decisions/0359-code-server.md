# 0359 — Façade de l’éditeur et intégration VS Code

Décision du 30 décembre 2026.

Code et la commande de maintenance passent par `app.code_server`.
La façade délègue à `bridge.vscode` les opérations propres à VS Code. Les
appelants restent indépendants du protocole et de l’implémentation de l’éditeur.

- `app.code` autorise les opérations sur les dépôts et les sessions, gère les
  baux et contrôle les accès HTTP et WebSocket.
- `app.console` résout le compte SSH, assure le transport, verrouille les
  autorisations et déploie le binaire signé `galaris-exec`. Il vérifie et
  active chaque version, reprend les transferts interrompus et retire les
  anciennes installations.
- `app.code_server` expose les commandes, la connexion et le déploiement de
  l’éditeur. Il décide quand réutiliser une installation et quelles cibles
  mettre à jour. Il conserve les diagnostics par cible et sert la route
  historique `/api/console/connections/{id}/install-editor`.
- `bridge.vscode` traduit les commandes, relaie les flux HTTP et WebSocket,
  fournit l’archive de l’éditeur et vérifie les modes lecture et édition.
  Il gère aussi les profils, l’extension et les anciens déploiements.

Le serveur relie dans `back/modules.rs` les contrats de Console à `app.code`
pour le verrouillage et la révocation des sessions et à `app.code_server`
pour le contenu de l’éditeur. Console ne dépend directement d’aucun des deux
modules. Le binaire signé contient toujours l’archive de VS Code, y compris
lors d’une installation depuis la Console. Le transfert, la preuve de possession
et l’activation portent sur la même version.

Le service Compose `ide` construit son image depuis `back/bridge/vscode/runtime/`.
Le binaire SSH `galaris-exec` compile les sources de `back/bridge/vscode/native/`
et leur délègue les opérations de l’éditeur après authentification. Ces processus
conservent leurs droits et leur isolation.
