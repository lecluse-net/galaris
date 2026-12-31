# 0366 — Chiffrement partagé et dépendances de DbAdmin

Décision du 31 décembre 2026. Pour limiter les dépendances de DbAdmin,
la bibliothèque Rust `core.crypto` fournit le chiffrement et le déchiffrement
des tokens, la reconnaissance du format historique et l’authentification
par clé. Elle ne dépend d’aucun module Galaris. Les clés existantes et les
données chiffrées restent utilisables sans migration. La détection et le
masquage des secrets dans le texte restent dans [core.util](0363-text-secrets.md).

DbAdmin conserve la maîtrise de la transaction et de l’ordre des opérations.
Le serveur relie les deux points d’appel de DbAdmin aux fonctions de Params
dans `back/modules.rs`. La vérification de la clé de signature précède les
changements. La préparation de l’identité Web Push intervient après convergence
complète, avant validation de la transaction. La simulation ne fait ni l’une
ni l’autre.

Les commandes de vérification de l’installation gardent leur interface.
Le module `core.database` ouvre la connexion de prévalidation en lecture seule et applique le
délai existant. Params vérifie l’identité de l’installation et les préférences
persistées. Le serveur assemble ces opérations sans import de Params dans DbAdmin.
