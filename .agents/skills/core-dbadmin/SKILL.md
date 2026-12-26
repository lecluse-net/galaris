---
name: core-dbadmin
description: Concevoir des migrations idempotentes, des données permanentes et des contrôles de convergence dans DbAdmin Rust.
---

# Contributions à DbAdmin

Lire [le guide DbAdmin](../../../docs/fr/dev/dbadmin.md), les types de
`back/core/dbadmin/module_actions.rs` et les scénarios de `back/tests/dbadmin/`.
Rechercher une contribution voisine dans les modules déclarés dans `back/modules.rs`.
Utiliser `database` pour la modélisation et `back-conventions` pour le code Rust.

| Effet recherché | Contribution du domaine |
|---|---|
| Décrire la cible | Modèles, objets et projections du schéma |
| Initialiser ou synchroniser des lignes par clé | `Dataset` ou `ModuleDataset` |
| Recalculer une projection dérivée | `ModuleReconciler` |
| Transformer des données à une phase déterminée | `ModuleAction` |

## Actions et compatibilité

Définir une clé stable, la phase, les prérequis `requires_schema`, le prédicat
sur les transitions, le traitement et la postcondition observable. Déclarer explicitement
les retraits protégés. La reprise dépend des données et du schéma réels.
Aucune table, colonne ou archive SQL ne doit servir de journal DbAdmin.
Pour transmettre des données entre deux phases d’une même transaction,
utiliser le contexte en mémoire de `TransitionSet`.

Les phases sont `BeforeExpand`, `AfterExpand`, `AfterDataset` et
`AfterContract`. Une action avant expansion ne dépend jamais des colonnes à
créer. Pour une opération volumineuse, borner le travail et les verrous, puis
tester la reprise après interruption. Conserver la source tant que la
postcondition de transfert n’est pas acquise. Préserver la propriété des
colonnes et les valeurs modifiables par l’opérateur lors du rejeu des données.

Le verrou consultatif PostgreSQL couvre la synchronisation. Ne pas supposer
une transaction globale. Un aperçu DDL ne prouve pas l’exécution des actions.
Vérifier le verdict `converged` et le schéma final. Les erreurs indispensables
doivent bloquer le démarrage et laisser des diagnostics expurgés.

## Vérification

Exercer sur base jetable les deux branches du prédicat, le rollback, les
dépendances, une reprise et deux synchronisations successives. Utiliser
`make tests-rust-dbadmin`, `make tests-rust-upgrade` et les scénarios du domaine.
Pour une qualification entre versions, lancer `make tests-upgrade` avec une
version Rust précédente et vérifier aussi la restauration indépendante.
