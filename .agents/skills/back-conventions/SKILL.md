---
name: back-conventions
description: Modifier le serveur Rust de Galaris dans back/core, back/app et back/bridge avec Axum, SQLx, les contrats de domaine et le RBAC.
---

# Serveur Galaris

Repérer le domaine dans `back/modules.rs`, puis suivre le montage dans
`back/main.rs`. Vérifier les contrats et les tests du consommateur. Les
routes Axum extraient les entrées, vérifient l’identité et les droits puis
délèguent la décision métier. Garder les contrôles de portée dans les
opérations SQLx, y compris les listes, comptages et écritures concurrentes.

Suivre les [directives d’architecture](../general/references/directives.md#architecture)
et, pour les autorisations, les [règles de portée](../general/references/directives.md#services).
Lors d’une modification des jetons ou des rôles, vérifier les droits effectifs après
révocation et la conservation du dernier administrateur selon le parcours concerné.

- Réutiliser les interfaces exportées par le domaine dans `mod.rs`.
  La couche `core` reste indépendante de `app` et de `bridge`.
- Utiliser `core::authorize`, les acteurs et les erreurs HTTP existants.
  Tester le refus, la perte d’accès et le succès sur les mêmes données.
- Déclarer les privilèges dans le module et les exposer dans `Module`.
  Régénérer les accès clients en développement avec `make generate-accessors`.
- Pour les écritures liées, transmettre la même transaction. Examiner les
  accès concurrents, le rejeu et les erreurs avant et après validation.
  Consulter `database` pour le schéma et `core-dbadmin` pour les migrations.
- Utiliser `tracing` avec des champs techniques bornés. Ne jamais journaliser
  secrets, en-têtes d’authentification ou corps privés.

Exécuter les contrôles dans Docker. Utiliser `make tests-rust ARGS='core::release'`
comme exemple de sélection par chemin Rust. Pour la persistance, retenir la
cible PostgreSQL jetable du domaine dans `tooling/make/dev.mk`. Vérifier que le
filtre a réellement exécuté le scénario prévu.
