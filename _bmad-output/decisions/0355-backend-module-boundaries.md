# 0355 — Répertoires et façades des modules backend

Décision du 30 décembre 2026.

## Un module, un répertoire

Chaque module backend, y compris un module technique interne, possède son propre
répertoire directement sous l’une des trois couches. Cette règle rend les limites
des modules visibles dès la lecture de l’arborescence.

- `back/core/<module>/` contient le code générique sans logique métier.
- `back/app/<module>/` porte la logique métier de Galaris.
- `back/bridge/<module>/` isole les particularités d’un système, protocole ou concept externe.

Les fichiers isolés `back/core/backup_validation.rs` et `back/core/buffers.rs`
constituent deux écarts constatés lors de l’audit. Les répertoires attendus sont
`back/core/backup_validation/` et `back/core/buffers/`.

## Façade et routage

Un bridge ne sert jamais de façade. L’appelant passe toujours par un module
`app` ou `core` qui choisit le bridge approprié et lui délègue l’opération.
L’appelant reste ainsi indépendant des particularités du système externe.

`core` ne dépend jamais de `app` ni de `bridge`. Quand le routage relève de
`core`, la composition du serveur lui fournit les adaptateurs via un contrat
générique, sans import des implémentations concrètes dans `core`.
