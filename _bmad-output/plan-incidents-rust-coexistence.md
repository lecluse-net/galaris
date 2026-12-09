---
title: 'Servir les six routes HTTP du Journal des incidents avec Rust'
type: feature
ticket: ''
created: '2026-12-09'
status: built
baseline_revision: 'f6dc3bda27754ff5bbcba89309817350cc08ee49'
route: oneshot
route_source: auto
risk: medium
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem.** Le Journal des incidents possède six routes HTTP déjà portées vers Rust dans le runtime complet, mais aucune ne passe par Rust dans le pilote de coexistence.

**Approach.** Réutiliser le routeur et ses contrôles d’accès, avec une sélection Nginx propre aux six contrats. Maintenir les producteurs et outils MCP Python sur le journal PostgreSQL commun. Ne pas modifier le démarrage standard ni le routage Dashboard et Onboarding. Aucun test de purge sur les bases héritées de recette ou de développement.

**Success.** Les quatre lectures et la revue sont exercées côté Rust sur `fresh` et `upgrade`. Une base jetable et synthétique prouve le refus d'une purge sans privilège, son absence de rejeu en panne, puis la suppression effective des incidents, motifs et traces avec le droit dédié. Un repli explicite réutilise la session et lit le même état persistant depuis Python.

</frozen-after-approval>

## Implementation Notes

Oneshot. Le routeur complet `app::incident::routes` existe, ne requiert ni worker, ni WebSocket pour ses contrats HTTP, ni sidecar. Les Équipes attendent une preuve de mise à jour des droits hérités et d’invalidation inter-runtime. La purge du journal motive le risque moyen et une preuve sur une base séparée.

Le témoin HTTP sur une base neuve reproduit le défaut des liens vers Travaux et leurs tentatives. À base et instance identiques, Python renvoie `work_id` et `work_attempt_id`, Rust renvoie `task_id` et `task_attempt_id`. Le frontend consomme le contrat Python. La correction retire ces alias dans la projection commune et étend le test existant avec des identifiants non nuls. La recette de purge vérifiera aussi que le Work et sa tentative restent présents.

L’image de recette finale `sha256:36c0dbd5ebc27cb27b6e72c9586e5bd8dd717b453e5ff95e5e9c387d01df383f` passe via Nginx sur `fresh`, `upgrade` et une nouvelle pile synthétique. Les quatre lectures ont la parité JSON après normalisation des dates. Le PATCH est visible côté Python après repli. La recette jetable vérifie les droits séparés, le `502/504` sans rejeu et la purge `204` avec les trois tables du journal vides et le Work et sa tentative conservés. Les deux piles existantes gardent Incidents/Onboarding sur Rust et Dashboard sur Python. `cargo check --tests --locked --offline --jobs 1` passe. Le binaire de tests Rust n’a pas été exécuté, les parcours HTTP l’ont été sur le binaire du pilote.

## Plan Change Log

## Review Triage Log

- 0 high en version finale, 1 medium différé, 4 constats corrigés ou vérifiés. Revue indépendante par `incidents_review`.
- Garde de purge du scénario (high, corrigé). Les premiers essais ont reçu `403` sur les deux piles, mais le DELETE ne doit pas y être envoyé même pour vérifier un refus. Le scénario final n’en émet aucun sur les piles réutilisées.
- Preuve de purge manquante (medium, vérifié). Un incident supplémentaire provenait du runtime de la pile synthétique initialement vide. La recette finale suspend uniquement le producteur Python jetable durant la mesure, prouve le `204`, les trois tables vides et les liens Work conservés.
- Préfixes voisins et identifiants invalides (medium, corrigé). Les règles de détail et de revue reconnaissent les UUID canoniques ou compacts. Les requêtes à chemins voisins, aux UUID non valides et à `GET /cleanup` restent sur Python pendant l’arrêt de Rust.
- Limite HTTP (medium, différé). Le pilote Rust ne branche pas la politique par IP de Python. La documentation précise qu’elle reste à qualifier avant d’ouvrir les routes au-delà du pilote local.
- Procédure de repli (medium, corrigé). La documentation demande de désactiver toutes les règles du fichier du module avant le rechargement. La recette fait cette bascule complète et relit le motif avec la même session.

## Verification

- Compiler `serve-pilot` en Docker, vérifier les guides avec `APP_ENV=dev make docs-prepare` et le diff avec `git diff --check`.
- Comparer les lectures Rust/Python sur des fixtures synthétiques, vérifier le refus sans droit et la persistance de la revue après repli. Tester la purge autorisée et l’absence de rejeu des écritures sur une nouvelle pile au journal synthétique et jetable.
