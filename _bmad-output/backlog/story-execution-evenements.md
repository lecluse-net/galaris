---
type: story
title: "Événements et Dream après le pilote"
status: draft
refined: false
documentation: true
---

# Événements et Dream après le pilote

La [décision 0341](../decisions/0341-dream-event-delivery.md) décrit le registre,
les règles, les quatre niveaux de lancement et la reprise. Le registre démarre
sans règle active. Le [guide d’exploitation](../../docs/fr/architecture/flows/dream.md#event-operations)
décrit les opérations de maintenance.

Les huit vagues du pilote ont rapproché les 763 identifiants de
l’[inventaire](../initiative-galaris/catalogue-evenements.csv) et du [tableau de couverture](../initiative-galaris/couverture-evenements.csv).
Ce dernier donne le contrôle ou le motif par identifiant. Les deux fichiers sont
utilisés par la [suite événementielle](../../back/tests/events.sh).

| État | Nombre | Suite |
|---|---:|---|
| Raccordé | 298 | Vérifier le producteur et le consommateur avant d’activer une règle dans un nouveau contexte. |
| Conditionnel | 341 | Reprendre uniquement si le domaine apporte la condition technique indiquée. |
| Extension à développer | 14 | Définir avec le domaine le fait confirmé, les droits et la preuve de livraison avant toute extension. |
| Écarté | 110 | Conserver le motif d’exclusion. |

## Capacité et reprise

Le pilote local sur deux serveurs couvre la propagation du retrait d’accès à
un fichier partagé et la reprise de branches différées. Il reste à mesurer la
capacité sur une machine dédiée à la charge visée.

1. Rejouer le partage du même PDF pour 1 puis 100 bénéficiaires, registre vide,
   en observation, en direct puis avec traitement différé. Comparer les requêtes SQL,
   la latence HTTP, le délai de fermeture de l’aperçu et le coût de la transaction.
   Une commande annulée ne doit déclencher aucun traitement. Le lancement
   `immediate` ne doit ajouter ni requête SQL ni journal durable.
2. Mesurer le débit, l’âge des files `high`, `normal` et `low` en charge soutenue
   puis après le pic. Mesurer aussi la croissance des clés, des reçus et des index,
   le temps de purge et la restauration des versions de règles encore utilisées.
   La vidange d’un lot fini ne garantit aucun délai sous arrivées continues.
3. Interrompre un serveur entre validation et notification puis pendant une action.
   Vérifier les baux, la convergence du registre et la reprise de la seule branche
   en échec. Réconcilier un effet externe incertain avec son propriétaire.
   Pour revenir en arrière, suspendre les nouveaux départs, conserver les reçus
   et ne rendre à l’ancien chemin que les occurrences futures.

## Qualification progressive

- **Vues.** Avant de retirer une notification existante, tester deux comptes,
  plusieurs onglets, une perte de signal et une reconnexion. Revalider les droits
  à la lecture. Conserver saisies, filtres et pagination. Une réponse tardive
  ne doit pas restaurer des métadonnées révoquées. Étendre ce parcours aux
  dossiers, révisions, tâches et changements d’équipe, puis aux comptes distants.
- **Documents et fichiers externes.** Distinguer une suppression confirmée d’une
  observation manquante. Après interruption d’inventaire, une même révision ne
  produit qu’un traitement. Une analyse ancienne ne remplace jamais la plus récente.
- **Mail et Travaux.** Vérifier qu’un reçu et sa pièce jointe observés par deux
  chemins entraînent une seule reprise autorisée, y compris si une échéance survient
  pendant une pause. Les attentes et leurs preuves restent dans le domaine
  [Travaux](spike-travaux-et-fusion-des-objectifs.md). Les états terminaux de Process
  et des Objectifs restent immuables.
- **Alertes de projet à l’étude.** Pour un changement d’état ou d’échéance choisi
  par une personne ou un agent, vérifier les droits au départ et un seul lancement
  par événement et par alerte. Une modification produite par ce lancement ne doit
  pas le relancer.

## Contrôles existants

Ces commandes sont des points de départ ciblés. Étendre les scénarios existants aux garanties nouvelles. Vérifier les tests réellement exécutés et conserver les résultats de la révision testée.

| Parcours | Contrôles existants à compléter |
|---|---|
| Pilote complet côté serveur | [Parcours de partage et de reprise](../../back/tests/events.mjs) via `make tests ARGS=--events` |
| Administration et maintenance | [Chromium](../../back/tests/events-browser.mjs), [mise à niveau et restauration](../../back/tests/events-maintenance.sh) via `make tests ARGS=--events-admin` |
| Propriétaires des effets | [Scénarios PostgreSQL par domaine](../../bin/test-back-rust.sh) via `make tests ARGS=--events-consumers` |
| Commandes et admissions | [Parcours HTTP](../../back/tests/events-commands.mjs) via `make tests ARGS=--events-commands` |
| Émissions après validation | [Comptages par scénario Rust](../../back/tests/events-producers.sh) via `make tests ARGS=--events-producers` |
| Expiration des baux, objectifs et inventaires distants | [Parcours Dream](../../back/tests/events.sh) via `make tests ARGS=--events-files` |
| Scheduler et baux | [Test de reprise](../../back/app/dream/scheduler/tests.rs) avec `make tests ARGS=postgres_dream_scheduler_pauses_reclaims_and_projects_once` |
| Partage et mise à niveau | [Projections d’accès](../../back/tests/dbadmin/file-access.sql) via `make tests-rust-dbadmin`, puis `make tests-rust-project` |
| Téléchargement | [Lecture des octets et isolation](../../back/app/file_share/downloads/tests.rs) avec `make tests ARGS=postgres_managed_file_download_keeps_owner_scope_and_streams_existing_bytes` |
| Temps réel | [Périmètre autorisé](../../back/core/websocket/tests.rs) avec `make tests ARGS=postgres_websocket_long_work_projection_uses_a_bounded_notice_and_live_room_scope`, puis [tests du client](../../front/core/websocket.test.mjs) |
| Deux sessions | [Scénario Chromium sur application assemblée](../../back/tests/events-browser.mjs) avec `make tests ARGS=--events`. Les [tests de pièces jointes](../../front/browser-tests/project-attachments.spec.mjs) et [Fichiers](../../front/browser-tests/file-browser.spec.mjs) contrôlent séparément les réponses tardives |
| Contrats et frontières | Selon le lot, `make typecheck`, `make project-context`, `make architecture-check` et `git diff --check` |
