# 0361 — Exploitation et sauvegarde des données d’une instance

Décision du 30 décembre 2026. La séparation des responsabilités précise les
décisions 0355 et 0358 pour les opérations de maintenance.

Les scripts d’exploitation pilotent le cycle de vie de l’instance. Les contrôles
Compose, la préparation des volumes et la qualification des images résident dans
`tooling/instance`. Les scripts exécutent cet outil hors du processus applicatif.
L’image actuelle livre les deux exécutables pour pouvoir intervenir hors ligne
avec la version installée. Le serveur ne lie aucun code de cet outil.

Pour `make save` et `make restore`, `bin/instance-maintenance.sh` vérifie
l’identité de l’instance, prépare l’accès à ses ressources et suspend les écritures.
Il relance les services après une sauvegarde et laisse l’instance arrêtée après
une restauration. Le script `bin/backup.sh` choisit les entrées de la racine de
données à préserver. Il peut aussi appeler directement le binaire d’une instance
déjà arrêtée depuis son répertoire de travail.

`core.backup` coordonne les archives, les contrôles d’intégrité, la copie de
sécurité, la bascule des fichiers et la reprise. La sélection des fichiers
s’applique également à la restauration et doit correspondre au manifeste.
Les formats existants restent lisibles. Le champ historique `image` contient
un identifiant de révision opaque fourni par l’appelant.

`core.dbadmin` réalise les opérations PostgreSQL, y compris le dump, l’import
dans une base temporaire et la permutation des bases. `core.storage` garde
le stockage applicatif. Aucun des trois modules ne pilote le déploiement.
