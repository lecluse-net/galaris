# 0346 — Pilotage de Galaris dans BMAD

Décision acceptée le 19 décembre 2026.

L’[initiative Galaris](../initiative-galaris/initiative-galaris.md) rassemble les
chantiers engagés. Son fichier `tickets/tickets.toml` rattache les épopées aux
capacités. Chaque épopée décrit ses prochaines vérifications dans son propre
découpage. Les extensions et études indépendantes rejoignent le backlog.
Le statut appartient à chaque fiche. Lorsqu’un chantier est terminé, ses
garanties durables restent dans les tests, les guides et les décisions.

Le [dossier BMAD](../README.md) regroupe aussi les décisions, les audits, les
régressions et les observations différées. La méthode installée reste dans
`_bmad/` et les guides produit bilingues dans `docs/`.

## Compatibilité du corpus documentaire

Le serveur et la préparation hors ligne conservent les URI déjà distribuées.
Les chemins sous `galaris://documentation/project/` sont des identifiants du
manifeste. Les décisions gardent leur nom. L’initiative occupe `plans/README.md`.
Pour une épopée, une extension ou une étude publiée, le nom sans préfixe
`epic-`, `story-` ou `spike-` identifie la fiche sous `plans/`. Deux fiches
publiées ne peuvent donc pas partager le même nom. Le schéma et les exemples
JSON du contrat d’exécution conservent aussi leurs identifiants.

Une fiche entre dans le corpus si son en-tête porte `documentation: true`
et un statut BMAD valide. Les notes de travail, plans de construction, audits,
régressions et observations différées restent hors de l’index. Les droits
de consultation du corpus s’appliquent toujours.
