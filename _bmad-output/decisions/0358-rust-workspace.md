# 0358 — Crates Rust des modules sans cycle

Précision du 31 décembre 2026. La [décision 0368](0368-module-dependencies.md)
fixe la cible à une crate par module Rust. Le regroupement décrit ici est transitoire.

Décision du 30 décembre 2026. Pour raccourcir les itérations locales, chaque
module sans dépendance cyclique devient une bibliothèque du workspace de
`back/Cargo.toml`. Les modules pris dans un cycle restent dans
`galaris-backend`. Le serveur reste un exécutable unique.

## Périmètre

L’inventaire couvre 95 modules après le retrait de `app.progress_metrics` demandé le 30 décembre 2026. Voir la [décision 0355](0355-backend-module-boundaries.md).
Il tient compte des imports groupés, des références au module parent, des tests
et du registre. Cargo vérifie les frontières extraites.

| Module | Dépendance interne de compilation |
| --- | --- |
| `core/backup_validation` | Aucune |
| `core/buffers` | Aucune |
| `core/editorial` | Aucune |
| `core/events` | Aucune |
| `core/settings` | Aucune |
| `core/tls` | Aucune |
| `core/health` | Bibliothèque `core/settings` |
| `core/release` | Source pure de validation de l’environnement Compose partagée avec `core/storage` |

Les fonctions de capacité mémoire et de lecture des chiffres Unicode restent
accessibles par `core`. Leurs définitions accompagnent respectivement Buffers
et Editorial. Storage conserve le contrat de validation de l’environnement.
Release compile la même source sans dépendre des services de stockage.

## Pourquoi 87 modules restent ensemble

Le registre `back/modules.rs` référence les modules actifs et fournit le type
`Module` utilisé pour leurs déclarations. Pour 74 modules, cette relation
dans les deux sens suffit à former un cycle de compilation avec le registre.
Cela inclut les modules qui ne consomment que le type de leur déclaration.
DbAdmin lit aussi la liste `ACTIVE`.

Les chemins suivants montrent comment les 13 autres modules rejoignent ce
groupe. Une flèche indique une dépendance de code, tests compris.

| Module | Exemple de chemin de retour |
| --- | --- |
| app.dispatch | app.harness → app.services → app.dispatch |
| app.realtime | app.chat → app.realtime |
| app.signals | app.dream → app.signals |
| bridge.affine | app.file_share → bridge.affine |
| bridge.claude_agent | app.harness → bridge.claude_agent |
| bridge.openai_messages | app.harnesses → bridge.openai_messages |
| core.database | core.dbadmin → core.database |
| core.http | core.params → core.http |
| core.outbound_https | core.http → core.dbadmin → registre → app.chat → core.outbound_https |
| core.params | core.authorize → core.params |
| core.store | core.websocket → core.authorize → core.store |
| core.user | core.authorize → core.user |
| core.websocket | core.authorize → core.websocket |

## Construire et tester

Cargo inclut automatiquement les dépendances locales du paquet racine dans le
workspace. Chaque manifeste réutilise le profil et les versions partagés.
Docker copie les manifestes avant les sources pour conserver la couche de
téléchargement. Dans les builds sur archive, le cache conserve la date du
dernier changement de contenu de chaque crate, même si les fichiers restaurés
ont des dates plus anciennes.

### Exécution par module du 1er janvier 2027

- `make tests-rust-module` lance les tests unitaires des bibliothèques du workspace.
- `make tests-rust-module MODULE=core/editorial ARGS=project_cards` cible les tests
  dont le nom contient `project_cards` dans cette bibliothèque.
- `make tests-rust-module MODULE=app/documentation` lance les tests du module, y compris
  ses scénarios PostgreSQL. `ARGS=postgres_documentation` sélectionne ces scénarios.
- `make tests-rust MODULE=app/connection ARGS=postgres_messenger_account` teste
  le compte de messagerie avec le catalogue des services fourni par le serveur.
- `make tests-rust MODULE=app/connection ARGS=postgres_services_and_connections_http`
  cible les scénarios du module dans le serveur assemblé. Tant que le module
  n’a pas son propre manifeste, `tests-rust-module` annonce et utilise ce parcours.

La commande locale réutilise les artefacts Cargo du volume Docker
`galaris-rust-module-tests`. Le serveur lie les bibliothèques. La suite
agrégée et la couverture compilent leurs sources dans le module historique
pour conserver les filtres, les hooks de test et les cartes de lignes.

Chaque bibliothèque produit un seul binaire de tests avec `cargo test --lib`.
Les tests restent sous `tests/` et conservent leurs chemins Rust. Dans les suites
mixtes, réserver `galaris_server` aux scénarios et aux fixtures nécessitant la
composition du serveur. Un test local doit rester accessible avec `cfg(test)`.

La commande ciblée lit l’inventaire de libtest. Si la sélection comprend des
tests ignorés nommés `postgres_*`, elle réutilise le même binaire avec une base
jetable par scénario. Le CLI du serveur prépare le schéma. Ce parcours ne compile
pas le binaire de tests global. Les scénarios qui nécessitent un environnement
spécifique, par exemple SSH, conservent leurs commandes dédiées.
