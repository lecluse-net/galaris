# Transformations conditionnées par un delta de schéma

Lire cette référence pour les backfills, changements de représentation, opérations volumineuses
et anciens « scripts manuels » qui doivent se lancer lorsque les modèles changent.

## Détection disponible

Le prédicat d’une `ModuleAction` reçoit le `TransitionSet` calculé avant
la première transformation. Utiliser les méthodes sur les tables, les
colonnes, les énumérations et les définitions de contraintes et d’index
dans `back/core/dbadmin/module_actions.rs`.

## Contrat d'une action

Une action déclare une clé, une phase, un prédicat sur le delta initial,
ses prérequis, un traitement et une postcondition observable. Chaque passage
doit pouvoir repartir de la base réelle après une interruption.

| Phase Rust | Usage |
|---|---|
| `BeforeExpand` | Lire les données sources ou préparer les objets existants |
| `AfterExpand` | Renseigner une colonne nouvellement créée ou encore nullable |
| `AfterDataset` | Utiliser les données de référence actualisées |
| `AfterContract` | Nettoyer après le retrait des anciennes structures |

Les actions exécutées pendant une synchronisation partagent le contexte
en mémoire de `TransitionSet`. Une nouvelle synchronisation repart sans ce
contexte. Tester le rejeu après annulation et après validation, y compris si
l’administrateur a révoqué un droit entre deux passages.

Une colonne encore nullable peut déclencher un remplissage via
`requires_backfill`. Si PostgreSQL refuse le passage à `NOT NULL`, la
synchronisation émet un avertissement et réessaie au passage suivant.

Pour un transfert volumineux, privilégier les opérations ensemblistes ou
les lots idempotents. Conserver la source tant que la destination est
incomplète. Déclarer les retraits avec `Contraction` et vérifier la
conservation des données sur PostgreSQL jetable.
