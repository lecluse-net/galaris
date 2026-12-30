# 0357 — Un répertoire de tests par module backend

Décision du 30 décembre 2026. Complète la [décision 0355](0355-backend-module-boundaries.md).

Chaque module de `back/core`, `back/app` ou `back/bridge` possède un répertoire
`tests/` à sa racine. Il regroupe les tests Rust, les suites et les données de
test dédiées du module. Un fichier `.gitkeep` conserve le répertoire vide dans Git.

Les sous-répertoires de `tests/` peuvent reprendre les domaines du module.
Dans une crate autonome, placer les tests unitaires sous `tests/unit/` évite
que Cargo les découvre aussi comme des binaires d’intégration indépendants.
Les déclarations sous `#[cfg(test)]` conservent les chemins Rust, la visibilité
privée et les filtres de sélection existants.

`back/tests/` accueille les tests du serveur dans son ensemble et les moyens
communs d’exécution, notamment les environnements PostgreSQL jetables.
