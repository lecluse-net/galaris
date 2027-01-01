---
name: modules
description: Architecture modulaire back et front de Galaris — couches core/app/bridge, activation, surfaces publiques, bootstrap et contrôles de dépendances. À utiliser pour créer, déplacer, relier ou diagnostiquer un module.
---

# Naviguer dans les modules Galaris

Consulter les [directives d’architecture](../general/references/directives.md#architecture)
pour la propriété des contrats, les adaptateurs et la compatibilité des consommateurs.

## Identifier la couche

| Couche | Rôle | Dépendances autorisées |
|---|---|---|
| `back/core` | Infrastructure réutilisable | `core`, bibliothèques externes ; jamais `app` ou `bridge` |
| `back/app` | Domaine métier Galaris | `core`, façades des autres domaines et capacités de bridge dont il est gestionnaire |
| `back/bridge` | Adaptateur d’un système externe | Contrats nécessaires sans dépendance de retour vers le gestionnaire |
| `back/plugins` | Modules Rust de plugins | Même règle de découpage que les autres modules Rust |
| `front/core` | Shell, API, auth, navigation, i18n | Infrastructure frontend |
| `front/app` | Pages et états métier | `front/core` et surfaces publiques frontend |
| `front/bridge` | Configuration et guides des systèmes externes | Contributions aux écrans génériques sans dupliquer les domaines métier |

Choisir `app` par défaut pour un nouveau métier. Choisir `bridge` si le package traduit un
protocole ou gère le cycle de vie d’un système autonome externe.

## Vérifier le sens des dépendances

Appliquer la [décision 0368](../../../_bmad-output/decisions/0368-module-dependencies.md).
Sur le backend et le frontend, suivre les dépendances transitives, y compris les
réexports, les inclusions de fichiers et les découvertes automatiques. Aucun chemin
ne doit revenir au module de départ. Vérifier que `core` peut se construire,
démarrer et fonctionner en l’absence de `app` et de `bridge`.

Identifier le gestionnaire unique de chaque capacité externe. Lui seul peut
utiliser directement l’adaptateur depuis `app`. Les autres appelants passent par
sa façade. Si le gestionnaire relève de `core`, la composition externe lui fournit
l’adaptateur via un contrat générique de `core`.

Dans `back/{core,app,bridge,plugins}/`, viser une correspondance exacte entre
un sous-répertoire direct, un module Galaris et une crate bibliothèque Rust.
Le `Cargo.toml` du module se trouve dans ce sous-répertoire. Les dossiers plus
profonds restent internes au module. Résoudre les cycles avant l’extraction.

## Vérifier l’activation

- Backend : `back/modules.rs`, avec des noms comme `app.agent`.
- Frontend : `front/modules.ts`, avec des chemins comme `app/agent`.
- Cartographie : `docs/fr/architecture/generated/project-map.md`.

Un package sur disque n’est pas nécessairement actif. Inversement, toute entrée active doit
résoudre vers un package existant. Après une modification, exécuter `make project-context` et
`make architecture-check`.

## Utiliser des surfaces publiques

Préférer, dans cet ordre :

1. les exports intentionnels du package racine ;
2. un module public explicite tel que `contracts.rs` ou `facade.rs` ;
3. un port enregistré au bootstrap lorsque la dépendance doit être inversée.

Ne pas importer arbitrairement le service interne ou les modèles privés d’un autre domaine. Une
composition dans `back/modules.rs` ou le bootstrap n’autorise pas le même couplage dans le
métier.

Quand plusieurs entrées portent la même opération (HTTP, MCP ou bridge), identifier le
domaine qui possède l'état modifié. Suivre chaque entrée concernée jusqu'à la décision
métier et réutiliser la façade de ce domaine pour appliquer la règle commune. Conserver
les contrôles propres au canal et transmettre l'identité et la portée de l'appelant.
Vérifier l'effet durable partagé au niveau du domaine et les différences de droits ou de
contexte au niveau des entrées concernées.

## Composer un module backend

Déclarer la surface publique Rust dans `mod.rs`. Réutiliser les contrats de domaine,
déclarer les modèles et les privilèges dans le module et l’inscrire dans
`back/modules.rs`. Suivre le montage Axum des routes et le démarrage des traitements
depuis `back/main.rs`. Tester le parcours complet avec les consommateurs existants.

## Composer un module frontend

```text
app/<module>/
├── pages/            routes basées sur les fichiers
├── components/       composants du domaine
├── services/         contrats TypeScript et appels API
├── stores/           état Pinia partagé si nécessaire
├── navigation.ts     contribution à la navigation
├── i18n.ts           catalogues anglais, français et chinois simplifié
└── presentation.ts   métadonnées de présentation éventuelles
```

Ne pas créer de store pour un état purement local et ne pas maintenir une table de routes
manuelle en parallèle du routage par fichiers.

## Modifier ou ajouter un module

1. Choisir un module voisin actuel comme référence, guidé par la cartographie générée.
2. Définir la surface publique et les dépendances avant l’implémentation.
3. Ajouter les fichiers strictement nécessaires et leurs tests.
4. Déclarer le module backend et/ou frontend.
5. Si un modèle change, suivre `database`. Une synchronisation locale avec
   `make sync-db` reste soumise à l’[accord préalable R177](../general/references/directives.md#collaboration).
6. Régénérer la cartographie et lancer les contrôles d’architecture.

Pour générer un CRUD complet, utiliser aussi le skill `create-module`.
