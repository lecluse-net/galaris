---
name: create-module
description: Créer un module Galaris ou un CRUD de bout en bout avec Rust, Axum, SQLx, RBAC, Vue, navigation et traductions selon les couches concernées.
---

# Créer un module Galaris

Utiliser d’abord le skill `modules` pour choisir la couche et les dépendances. Ajouter
`back-conventions`, `database` et les skills frontend selon la portée réelle.

## Choisir la référence

1. Ouvrir `docs/fr/architecture/generated/project-map.md`.
2. Choisir un module actif proche par capacités : modèle, router, MCP, pages, store, bridge.
3. Lire sa surface publique et ses tests, pas seulement son arborescence.
4. Pour un exemple actif, suivre [Topic côté serveur](../../../back/app/topic/mod.rs)
   et [son interface](../../../front/app/topic/). Le squelette `exemple-album/` date de
   l’ancien serveur Python. Les [directives d’architecture](../general/references/directives.md#architecture)
   et les contrats Rust actuels s’appliquent.

## Définir avant de générer

Préciser :

- la couche (`core`, `app` ou `bridge`) et le propriétaire métier ;
- le contrat public et les dépendances autorisées ;
- les entités persistées, règles de suppression et invariants ;
- les endpoints, privilèges et outils MCP éventuels ;
- les pages, navigation et traductions ;
- les événements temps réel réellement nécessaires.

## Construire le backend

1. Déclarer le module Rust dans sa couche et exposer ses contrats depuis `mod.rs`.
2. Garder la logique métier dans le domaine, les accès SQLx dans sa persistance
   et les vérifications d’identité et de droits dans le parcours serveur.
3. Enregistrer les contributions nécessaires dans `ACTIVE` de `back/modules.rs`
   et monter les routes Axum concernées depuis `back/main.rs`.
4. Pour le schéma et les privilèges suivre `database`. Pour les reprises de données,
   suivre `core-dbadmin`. Réserver `make sync-db` à la synchronisation en développement.
5. Tester en Rust le comportement métier, les accès autorisés et refusés et la
   persistance sur PostgreSQL jetable.

## Construire le frontend

1. Créer `front/app/<module>/` ou la couche choisie.
2. Ajouter les pages, composants, services et éventuellement un store.
3. Ajouter `navigation.ts`, `presentation.ts` ou `i18n.ts` seulement si le module les utilise.
4. Déclarer le module dans `front/modules.ts`.
5. Vérifier les privilèges de navigation et la parité des catalogues `en`, `fr` et `zh`.

## Temps réel

Ne pas ajouter un websocket par réflexe. Réutiliser l’infrastructure et les sujets existants
si une modification externe doit être reflétée sans rechargement. Définir le payload, la
portée de la room, l’autorisation et le nettoyage de l’abonnement dans les tests.

## Terminer

Régénérer la cartographie, lancer les tests ciblés, `make typecheck`,
`make architecture-check` et `git diff --check`. Mettre à jour un flux ou une décision si le
module introduit une nouvelle frontière architecturale.
