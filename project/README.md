# Pilotage du projet Galaris

Ce répertoire contient les artefacts internes qui expliquent ou gouvernent l’évolution du projet,
sans faire partie de la documentation utilisateur, administrateur ou développeur publiée sous
[`docs/`](../docs/README.md).

## Décisions

Les [décisions d’architecture](decisions/README.md) enregistrent les choix structurels acceptés,
leur contexte et leurs conséquences. Elles expliquent pourquoi une frontière existe ; les contrats,
modèles, implémentations et tests restent l’autorité sur le comportement courant.

Les intentions qui ne sont pas encore nécessairement livrées restent dans l’index des
[plans](plans/README.md). Un plan terminé ou remplacé est supprimé : les décisions, contrats,
tests et documents canoniques en conservent la connaissance durable utile.

Le [dossier Architecture dans Galaris](https://galaris.lecluse.net/documents/folders/574753ab-735a-4a5c-88c4-66804e4f7716)
est le dossier racine de tous les documents de travail sur l’architecture du projet.
Les nouveaux documents et leurs mises à jour se rédigent directement dans Galaris,
sans copie Markdown dans le dépôt. Le [sous-dossier Harnais](https://galaris.lecluse.net/documents/folders/66832c3a-824b-4fdf-9c49-59989c67afea)
accueille le chantier sur l’architecture agentique Rust.

Les agents créent autant de documents Galaris que nécessaire et transmettent leurs liens
à Laurent. Laurent se charge de les classer dans les dossiers. Les agents ne les déplacent pas.

## Fiabilisation transversale

La [matrice des contrats et preuves](audits/2026-09-19-fiabilisation-transversale.md)
relie les corrections conversationnelles aux garanties de persistance, d'arrêt, de
capacité, de recherche et de ressources à préserver dans les travaux suivants.

## Documentation

La [revue documentaire du 20 octobre 2026](audits/2026-10-20-documentation.md) décrit les
écarts corrigés dans les guides, catalogues, skills et plans, leur couverture et les limites
des vérifications effectuées.

## Performances SQL

L'[audit SQL du 17 octobre 2026](audits/2026-10-17-sql-optimizations.md) décrit les
lectures répétées, les agrégations et les index à optimiser, avec quatre
comparaisons sur données synthétiques et les garanties à préserver.
