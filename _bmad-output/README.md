# Pilotage de Galaris avec BMAD

L’[initiative Galaris](initiative-galaris/initiative-galaris.md) rassemble les
chantiers en cours et renvoie aux [fiches autonomes](backlog/). BMAD découvre
cette initiative dans le dossier configuré par [le dépôt](../_bmad/config.toml).

- Le [découpage de l’initiative](initiative-galaris/tickets/tickets.toml)
  associe chaque capacité à une épopée. Dans chaque épopée, `tickets/tickets.toml`
  porte les résultats attendus et les vérifications. Affiner les tickets avant
  de les engager. Le statut d’exécution suit le plan de construction BMAD.
- Les fiches `story-*` et `spike-*` du backlog décrivent les extensions et
  études indépendantes. Les [points différés](deferred-work.md) conservent les
  observations à instruire avant de les transformer en tickets.
- Les [décisions](decisions/README.md) expliquent les choix durables. Les
  [audits](audits/) et le [registre des régressions](regressions.json)
  relient les incidents aux preuves et aux tests.

Pour publier une fiche, ajouter `documentation: true` dans son en-tête et
la relier à l’initiative. Garder son statut dans la fiche. Quand un chantier
est livré ou remplacé, retirer le plan devenu inutile et ses liens après avoir
reporté les garanties durables dans les guides, les décisions et les tests.
La [décision 0346](decisions/0346-bmad-project-governance.md) précise comment
les agents retrouvent les fiches publiées.

La documentation produit reste dans [docs/](../docs/README.md). Les décisions
et les fiches explicitement publiées dans le corpus documentaire y restent
consultables par les agents autorisés. Les comptes rendus internes et les
plans de construction restent hors du corpus.

## Documents de travail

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
