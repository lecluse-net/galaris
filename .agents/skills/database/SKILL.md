---
name: database
description: Modifier le schéma PostgreSQL de Galaris, les modèles déclaratifs Rust et les privilèges synchronisés par DbAdmin.
---

# Schéma PostgreSQL de Galaris

Le serveur Rust porte la définition du schéma `public`. Lire les déclarations
du domaine propriétaire et les types de `back/core/dbadmin/model.rs`. Suivre
les contributions du module jusqu’à `ACTIVE` dans `back/modules.rs`.
Consulter [le guide DbAdmin](../../../docs/fr/dev/dbadmin.md) pour le cycle de convergence.

- Déclarer tables, types, objets, contraintes, index et règles de sécurité dans
  le module propriétaire. Vérifier la clé primaire et les types de ses références.
  Le suffixe `_id` désigne une clé étrangère réelle. Distinguer les identifiants
  externes par leur nom explicite.
- Respecter les colonnes d’historique et les filtres SQL de suppression logique
  du domaine. Vérifier la restauration et les dépendances avant suppression.
- Suivre le contrat de stockage des vecteurs du domaine et vérifier les
  extensions PostgreSQL nécessaires à l’installation et à la restauration.
- Déclarer les privilèges sur le module. Conserver leurs codes persistés.
  Utiliser `make generate-accessors` pour les clients en développement.
- Pour chaque transformation de données ou ajout initial obligatoire,
  consulter `core-dbadmin`. Préserver les valeurs opérateur et les anciennes
  identités. Vérifier les préconditions de retrait et le rejeu.

Exercer la convergence et la persistance avec PostgreSQL jetable via les cibles
`make tests-rust-dbadmin` et les tests du domaine. En développement,
`make sync-db` applique les changements au site local. Une installation
active vérifie la compatibilité avant le basculement de `make update`.
La convergence hors ligne exige une installation déjà arrêtée.
