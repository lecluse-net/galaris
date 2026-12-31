# 0367 — DbAdmin comme bibliothèque PostgreSQL autonome

Décision du 31 décembre 2026. Pour permettre la réutilisation dans un autre
projet, `back/core/dbadmin` est une crate Rust nommée `dbadmin`. Son manifeste
précise ses dépendances et leurs versions sans héritage du workspace.

Le programme hôte fournit à `DbAdmin::new` une configuration en mémoire et
des déclarations PostgreSQL. Chaque déclaration décrit des tables, colonnes,
contraintes, index, types, triggers, autres objets SQL et jeux de données.
Le moteur compare cette cible au catalogue de la base. Il ne maintient aucun
registre persistant de sa configuration ou de ses exécutions. Le programme
peut fournir une référence précompilée ou laisser le moteur compiler la cible
dans un schéma temporaire dont la transaction est annulée.

Dans Galaris, `back/modules.rs` assemble les déclarations, les extensions,
les privilèges, les contrôles de clés et la préparation Web Push. Le serveur
fournit le pool PostgreSQL et les variables d’exécution. Il raccorde les
notifications de Store dans la transaction et l’invalidation locale après
validation. La bibliothèque fonctionne aussi sans ces branchements.
Les données applicatives fournies aux fonctions de chargement sont typées
par le programme hôte et restent opaques pour DbAdmin.

Le module `core.database` construit les connexions et assure la prévalidation.
Le module `core.backup` fournit les paramètres des outils PostgreSQL.
Voir aussi la [décision sur le chiffrement partagé](0366-core-crypto.md).
