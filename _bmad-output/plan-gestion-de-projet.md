---
title: 'Gestion de projet dans Galaris'
type: feature
ticket: ''
created: '2026-12-12'
status: built
baseline_revision: '23290f6feae95a1b23b94b71d3c8219340c4c9a8'
route: full
route_source: auto
risk: high
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
context: ['project/plans/gestion-de-projet.md', 'project/plans/gestion-de-projet.sql', 'docs/fr/dev/editorial-html.md', 'docs/fr/dev/palette-solaire.md']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

Livrer les quatre parcours du [plan](../project/plans/gestion-de-projet.md) dans l'ordre. Le [modèle approuvé](../project/plans/gestion-de-projet.sql) prévaut sur les mentions d'UUID et de révisions du plan initial.

Succès observable — « Préparer un atelier » reste accessible au même numéro depuis l'accueil, les vues projet et les références autorisées. Après révocation, la lecture suivante masque ses métadonnées.

## Boundaries & Constraints

**Always** — Racine et enfant partagent la même fiche et les mêmes règles HTTP et MCP. Numéro entier stable, journal unique sans anciennes descriptions, traduction des seuls libellés de base. Vérifier les droits avant filtrage et pagination. Publier après commit.

**Never** — Aucun droit acquis par référence, aucune clôture par simple succès agentique, aucune fusion avec Objectifs. Alertes et durée estimée hors périmètre.

## I/O & Edge-Case Matrix

| Lot | Action | Résultat attendu | Refus ou reprise |
|---|---|---|---|
| 1 | Création par titre, sous-tâches, partage, temps, pièces | Assignation à soi, état Nouveau, priorité normale, aperçu personnel et ouverture directe | Double envoi sans second effet, conflit de version sans écrasement |
| 1 | Clôturer puis rouvrir la dernière feuille | Ancêtres recalculés et cause journalisée ensemble | Parent non modifiable directement, cycle refusé |
| 1 | Déplacer une branche après prévisualisation | Droits directs conservés, héritage et deux branches recalculés | Aucun ancêtre illisible exposé |
| 2 | Changer de vue et déplacer une feuille au clavier | Même branche, neuf libellés réciproques, obstacles et conflits visibles | Refuser doublons, cycles et précédences entre générations |
| 3 | Révoquer après insertion d'une carte | Libellé générique dans Discussion, Documents et exports | Aucun titre conservé dans le HTML |
| 4 | Admettre, déléguer, reprendre | Attribution conservée, coûts physiques dédupliqués, durées et temps séparés | Revérifier la visibilité et signaler les preuves manquantes |

</frozen-after-approval>

## Code Map

- `back-rust/src/modules.rs`, `main.rs`, `front/coexist-routes.conf` — registres et deux routeurs déjà en chantier. Préserver leurs modifications.
- `back-rust/src/app/share/policy.rs` — réutiliser Policy et l'annuaire agent. Étendre aussi `back/app/share/{contracts,models}.py`.
- `back/app/services/{mcp_loader,work_mcp_receipts}.py` — outils en coexistence. Le registre autonome Rust expose aussi les outils Projet autorisés sans relais.
- `front/app/goal/pages/index.vue`, `front/app/share`, `front/app/file_share/interface.ts` — éditeur, partage et pièces. `front/app/topic/richContent.ts` illustre la contribution au sélecteur.

## Tasks & Acceptance

- [x] 1. Déclarer `back-rust/src/app/project/{models,mod,router}.rs`, les dix tables DbAdmin et données initiales, les privilèges et la façade. Étendre `app/share/models.rs` et `app/work/models.rs`.
- [x] 1. Activer `back/modules.py`, `back/app/project/mcp.py` et `back-rust/src/app/services/native_capabilities.rs`. Relayer l'identité vérifiée vers Rust et tester chaque outil dès son lot.
- [x] 1. Activer `front/modules.ts`, `front/app/project/pages/{index,[id]}.vue`, navigation après Objectifs, filtres, collaboration, nomenclatures et aperçu partagé dans les trois variantes connectées de `front/app/index/pages/index.vue`.
- [x] 2. Ajouter relations dans `back-rust/src/app/project/relations.rs`, Kanban et Gantt dans `front/app/project/components/`.
- [x] 3. Relier `front/app/topic/components/TopicDetail.vue`, `front/app/project/richContent.ts` et les résolveurs de `back/app/file_share/galaris_provider.py`. Résoudre sous les droits courants.
- [x] 4. Étendre `back/app/conversation/mcp.py`, `back/app/work/{facade,work_service,cost_report}.py`, `back-rust/src/app/work/native_create.rs` et `back/app/agent/context.py` pour l'admission, les reprises et le bilan.
- [x] Couvrir la matrice dans `back-rust/src/app/project/tests.rs` et `e2e/specs/project.spec.mjs`. Actualiser `docs/{fr,en}/`, les décisions et `project/plans/README.md`.

**Critères complémentaires**
- Lorsque les feuilles valent 100, 100 et 40, la racine affiche 80 % quelle que soit la profondeur.
- Au retrait du dernier enfant actif, le parent conserve ses dernières valeurs.
- Lorsqu'une description change, le journal conserve uniquement l'indicateur de changement pour ce champ.
- Au second passage DbAdmin, un libellé personnalisé reste intact.

## Implementation Notes

Le module Rust détient le schéma DbAdmin et la transaction commune aux API HTTP, au serveur MCP et au moteur de Travaux natif. Le transport MCP public requiert un UUID de rejeu pour les commandes journalisées. Pour un travail géré, le moteur fournit l’identité de l’opération. Les fonctions qui demandent une approbation restent invisibles en l’absence de reçu autorisé.

Le relais signé, les contributions au contexte et les adaptations ORM Python servent la coexistence. Le chemin natif n’importe aucun de ces composants. La suppression de Python reste un chantier distinct.

## Plan Change Log

## Review Triage Log

| Observation | Verdict | Vérification et correction |
|---|---|---|
| Démarrage | high | La création renvoyait un brouillon. La fiche appelle désormais run et réutilise le même identifiant lors d’une reprise. |
| Outils de Travaux | high | Le catalogue interne filtrait les écritures et ignorait Projet. Les fonctions activées et le contexte autorisé sont reconstruits à l’admission. |
| Étiquette du travail | high | Le titre était recopié durablement. Le libellé générique traduit évite cette fuite. |
| Périmètre du bilan | medium | Les droits équipe et globaux de la connexion Travaux étaient ignorés. Les deux requêtes relisent le périmètre et les équipes actives. |
| Déplacement | high | L’aperçu signalait toujours un changement. Les droits hérités sont comparés et le jeton de confirmation HTTP est revérifié. |
| Relation inverse | high | La version opposée ne changeait pas. Les deux journaux sont désormais liés et les deux versions progressent. |
| Rejeu MCP | high | Le transport sans état régénérait un UUID. Il exige une identité de rejeu, fournie automatiquement par le moteur géré. |
| Métadonnées de référence | high | La normalisation du navigateur seule était insuffisante. Les normaliseurs serveur retirent les métadonnées des cartes canoniques et le navigateur convertit les URL locales. |
| Version éditoriale | medium | L’API répondait 422. Un profil incompatible déclenche maintenant 409. |

## Design Notes

Réserver la clôture explicite au propriétaire et journaliser la réaffectation administrative exceptionnelle d'un propriétaire désactivé. Pour les mutations de fiche hors Work, utiliser l'UUID de l'événement initial pour reconnaître un rejeu lié à l'acteur et à l'action. Revérifier les droits avant toute réponse.

## Verification

PostgreSQL jetable, scénarios synthétiques concurrents et refus. Ajouter une cible projet à `bin/test-back-rust.sh` et `Makefile` sur le modèle de Work. Lancer `make tests-rust-dbadmin`, `make tests-rust-project`, `make tests-e2e ARGS='project.spec.mjs --project=chromium'`, puis `make docs-prepare`, `make typecheck`, `make architecture-check` et `git diff --check`. Vérifier les vues au clavier et sur petit écran.

### Résultats de la revue rapide

Les neuf constats ont été traités. Le test Rust PostgreSQL Projet couvre les parcours du lot 1, les relations du lot 2 et les autorisations MCP sans serveur Python. Les tests de fragments et Chromium vérifient les références du lot 3. Le scénario natif de Travaux vérifie l’attribution, le coût des appels, les durées, le maintien de la tâche ouverte et la révocation. Les tests de coexistence couvrent notamment la délégation et la reprise.

Cinq scénarios Rust ciblés réussis, dix-huit tests DbAdmin réussis avec cinq ignorés et rejeu du catalogue vérifié séparément. Trois parcours Chromium réussis en coexistence avec un binaire Rust de diagnostic antérieur aux dernières corrections natives. Les tests ciblés de coexistence (218), les tests frontend (557), les catalogues (9 150 messages dans trois langues), la préparation documentaire et les contrats d’architecture ont réussi.

Les constructions de qualification standard ont rencontré des limites mémoire et des changements simultanés du dépôt. Les scénarios natifs ont été rejoués dans Docker sur un instantané de développement. Le contrôle Pyright ciblé réussit. Le contrôle global reste bloqué par une comparaison signalée dans le module Mémoire. La suppression complète de Python et la qualification de tous les harnais ne sont pas démontrées par ces essais.
