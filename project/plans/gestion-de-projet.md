# Gestion de projet

Statut `partial` · 12 décembre 2026. Les quatre lots initiaux sont implémentés. L’évolution vers des projets distincts est modélisée dans le [brouillon SQL](gestion-de-projet.sql) et reste à implémenter. La qualification de tous les harnais après retrait de la coexistence Python reste ouverte.

Dans **Gestion de projet**, juste sous **Objectifs**, on crée une tâche, on l’assigne et on suit son avancement. Le titre suffit pour la créer avec soi comme assigné par défaut. On ajoute des sous-tâches quand le travail le demande. Chaque tâche appartient à un projet. Son numéro et son URL restent stables quand elle change de parent ou de projet. Redmine sert de référence pour le journal, les sous-tâches, les types de tâche et les saisies de temps. [Suivi des tâches Redmine](https://www.redmine.org/projects/redmine/wiki/redmineissues), [Temps passé](https://www.redmine.org/projects/redmine/wiki/redminetimetracking)

## Préalable réalisé · Renommage en `work`

Le domaine agentique `task` a été renommé en [`work`](../../back/app/work/). Le terme **Tâche** est réservé à la gestion de projet. Le premier lot porte désormais sur la fiche, la liste, l’accueil et la collaboration. [Cycle de vie des travaux](../../docs/fr/architecture/state-machines.md#travaux)

## Projets et sélection personnelle

L’onglet **Projets** présente les projets accessibles dans un tableau Quasar simple. Le bouton de création et le crayon ouvrent une modale. La fiche comporte le libellé obligatoire, une icône choisie avec le sélecteur des documents, une description et le panneau de partage standard. Tous les lecteurs du projet voient la même icône. Les six champs de création, de modification et de suppression logique sont portés par `projects`.

Dans **Liste**, **Kanban** et **Gantt**, un sélecteur commun affiche le projet courant. Le serveur mémorise le choix dans `user_project_preferences` pour l’utilisateur connecté. À la réouverture, il vérifie que le projet est toujours actif et accessible. Si l’accès a été retiré, le sélecteur propose les projets encore autorisés sans exposer l’ancien libellé. Une sélection ne confère aucun droit. Un lien direct vers une tâche ne modifie pas ce choix.

La modale **Nouvelle tâche** présélectionne le projet courant. Pour une sous-tâche, elle propose le projet du parent. L’utilisateur peut choisir un autre projet dans lequel il peut écrire. Le titre reste le premier champ actif. Sans projet accessible en écriture, proposer la création d’un projet aux personnes habilitées.

## Fiche, arborescence et partage

La fiche montre d’abord le titre, le propriétaire assigné, l’état, l’avancement et les dates. La priorité vaut **Normale** par défaut, avec **Basse** et **Haute** comme alternatives. Le tracker vaut **Tâche** par défaut. Les personnes habilitées gèrent un catalogue commun de trackers et de catégories, par exemple **Assistance** pour le type et **Infrastructure** pour la catégorie. Une valeur archivée reste lisible sur les fiches existantes. Les descriptions et le fil de discussion utilisent l’éditeur HTML des Objectifs. On peut joindre un fichier à la description ou à un message. Les pièces utilisent les URI de File Share et conservent les droits applicables à leur source. [Contrat HTML éditorial](../../docs/fr/dev/editorial-html.md), [Ressources et pièces jointes](../../docs/fr/architecture/flows/media-resources.md)

| État | Feuille | Parent, calculé sur les enfants directs non archivés |
|---|---|---|
| Nouveau | 0 % à la création. | Tous les enfants sont nouveaux. |
| En cours | Démarrage explicite ou saisie d’un progrès inférieur à 100 %. | Au moins un enfant est en cours, ou des enfants nouveaux coexistent avec des enfants terminés ou clôturés. |
| Terminé | L’action Terminer ou une saisie à 100 % amène la feuille à 100 %. | Tous les enfants sont terminés ou clôturés, avec au moins un enfant terminé. |
| Clôturé | Validation explicite après Terminé. | Tous les enfants sont clôturés. |

L’état et l’avancement d’un parent sont entièrement calculés. La clôture du dernier enfant clôture le parent immédiatement et se propage jusqu’à la racine si les mêmes conditions sont remplies. Rouvrir une feuille la ramène à **Terminé**. Reprendre le travail sur une feuille la remet **En cours** avec un progrès inférieur à 100 %. Les ancêtres sont recalculés dans la même transaction, y compris si un ancêtre jusque-là clôturé redevient **Terminé** ou **En cours**. Le journal enregistre la transition automatique et l’action qui l’a causée.

Le pourcentage d’un parent est la moyenne des feuilles non archivées, avec un poids égal pour chaque feuille. Par exemple, deux feuilles à 100 % et une à 40 % donnent 80 %, même si les deux premières sont regroupées dans une branche. L’affichage réserve 100 % au travail effectivement terminé. Le déplacement d’une branche conserve ses numéros, prévient les cycles et recalcule les agrégats des branches touchées sans changer le projet des tâches. La création du premier enfant affiche l’impact sur l’avancement. Au retrait du dernier enfant, conserver le dernier état et pourcentage valides comme valeurs de feuille.

Le partage standard entre utilisateurs, agents et équipes s’applique uniquement au projet. L’assigné reste responsable de sa tâche. Une assignation, un lien ou une parenté n’accordent aucun accès. Le contrôle porte sur le projet de chaque tâche et les privilèges du module, avant pagination, y compris via MCP, l’accueil, les références et les exports. Le fil d’Ariane et les liens ne révèlent que les fiches autorisées. Le privilège de commentaire permet à un lecteur de répondre. Un éditeur peut également saisir du temps.

La clé obligatoire `project_tasks.project_id` est indépendante de `parent_id`. Changer le projet d’une tâche nécessite les droits d’écriture dans les deux projets et laisse ses descendants dans leurs projets respectifs. Conserver les protections contre les cycles entre projets.

## Accueil, Liste, Kanban et Gantt

- **Mes tâches sur l’accueil.** Afficher aux personnes connectées qui ont accès à Gestion de projet un aperçu court de leurs tâches ouvertes, avec l’état et l’échéance. Le clic ouvre la fiche. **Voir toutes mes tâches** ouvre la Liste avec le filtre d’assignation actif. Réutiliser la lecture autorisée de Gestion de projet sur les variantes connectées de l’accueil. [Accueil Galaris](../../front/app/index/pages/index.vue), [Parcours d’accueil](../../docs/fr/dev/functional-tests.md#accueil-et-première-mission)
- **Liste arborescente.** C’est la vue d’entrée. On déplie les branches, on ouvre une fiche et on peut retrouver **Mes tâches** ou filtrer par état, assigné, priorité, tracker, catégorie, sujet et échéance. Appliquer la pagination standard de Galaris.
- **Kanban.** Les quatre colonnes montrent les tâches qui ont le même parent. À la racine, le tableau montre les tâches racines. Déplacer une carte de feuille ou utiliser son menu clavier applique les transitions de la fiche. Une carte de parent change de colonne lorsque l’état calculé change et donne accès à ses enfants.
- **Gantt.** Une tâche avec un début et une échéance apparaît comme une barre. Une tâche avec une échéance seule apparaît comme un repère. Les relations **Précède / Suit** tracent les flèches entre les tâches visibles. Les tâches sans dates restent accessibles dans la vue. Le Gantt signale une tâche qui commence avant la fin prévue de son prédécesseur. L’utilisateur garde la main sur les dates dans la fiche.

La vue conserve le contexte de la branche quand on passe de la liste au Kanban ou au Gantt. L’interface reprend les composants de la Référence graphique, les traductions FR/EN et les actions accessibles au clavier, y compris sur petit écran.

### Relations entre tâches

La fiche propose les neuf libellés de Redmine dans un seul sélecteur. **Lié à** est sélectionné par défaut. Chaque lien est enregistré une fois et prend le libellé approprié sur chaque fiche. [Relations entre tâches dans Redmine](https://www.redmine.org/projects/redmine/wiki/redmineissues#Related-issues)

| Choix | Libellé sur l’autre fiche | Effet proposé dans Galaris |
|---|---|---|
| Lié à | Lié à | Retrouver un travail associé. |
| Duplique | Dupliqué par | Indiquer la fiche de référence. Chaque tâche suit les règles de clôture de sa propre branche. |
| Bloque | Bloqué par | Signaler un obstacle ouvert sur la fiche et lors de la clôture explicite d’une feuille. |
| Précède | Suit | Indiquer l’ordre de réalisation, tracer la flèche et signaler un conflit de dates dans le Gantt. |
| Copié vers | Copié depuis | Indiquer la provenance d’une copie. |

Valider chaque ajout sous les droits des deux tâches. Refuser les doublons et les liens vers soi. Pour **Précède / Suit**, refuser aussi les cycles et les dépendances entre un ancêtre et un descendant. Les listes et les flèches affichent les deux cibles seulement aux personnes qui peuvent lire les deux.

## Temps, journal et rattachements

- **Temps saisi.** Ajouter une durée, une date et un commentaire facultatif. Enregistrer chaque saisie avec son auteur. Montrer le temps propre à la fiche et le total du sous-arbre.
- **Journal.** Montrer qui a fait quoi et quand, depuis la création jusqu’aux clôtures et réouvertures, avec les réaffectations, déplacements, changements de projet et de liens. Le journal conserve les versions des propriétés de la fiche. Pour la description, seul un indicateur de changement est enregistré. Le fil garde ses messages et leurs dates séparément.
- **Exécutions d’agents.** Depuis la fiche ou via une URI de tâche dans le nouvel outil d’admission, rattacher l’exécution à une tâche principale dès sa création. Une délégation reprend cette attribution. Le rattachement ultérieur est possible sous les droits des deux ressources et apparaît dans le journal. Relancer une exécution conserve l’attribution. Son succès peut éclairer le suivi de la fiche. La validation métier se fait par les mêmes transitions que dans l’interface.
- **Bilan.** Afficher le temps saisi, la durée d’exécution agentique mesurée et le coût d’inférence comme trois valeurs distinctes. Réutiliser les preuves d’exécution et d’inférence. Compter une fois chaque appel physique, tentatives comprises, et signaler les données manquantes ou estimées. Afficher des totaux limités aux preuves que le lecteur est autorisé à voir. [Bilan actuel](../../back/app/work/cost_report.py), [Tests de comptabilité](../../back/app/work/tests/test_cost_report.py)
- **Sujets et objets Galaris.** Relier les Sujets par leurs références publiques. Depuis un Sujet, retrouver les tâches associées que l’on peut lire. Proposer `galaris://project_task/<numéro>` et `/project/<numéro>` comme références stables. Étendre le sélecteur d’objets et les cartes de Discussion et Documents. Le titre et l’état sont résolus sous les droits actuels du lecteur. Enregistrer une référence et afficher un libellé générique lorsque l’accès est révoqué ou la fiche indisponible. Appliquer aussi cette règle aux exports. [Sujets](../../back/app/topic/resource_facade.py), [Objets métier](../../docs/fr/dev/editorial-html.md#références-aux-objets-métier)

### Alertes, à étudier après la première livraison

Une personne pourrait créer une alerte sur une tâche et choisir les changements qui l’intéressent, par exemple un changement d’état ou une nouvelle échéance. Un agent autorisé pourrait créer une alerte analogue et lui associer une consigne. À la modification, l’événement confirmé pourrait admettre une exécution d’agent liée à la tâche. Commencer par qualifier un événement et un traitement via Dream et l’admission existante, avec les droits courants, un seul lancement par événement et par alerte, et une protection contre les relances causées par ses propres modifications. La première livraison donne accès aux changements dans le journal. [Déclencheurs événementiels et Dream](declencheurs-evenementiels-et-dream.md)

## Implémentation

Créer `app.project` et `front/app/project`. Proposer un noyau métier Rust avec façade commune à HTTP et MCP, dans la trajectoire du backend. Le schéma embarqué de DbAdmin porte `project_tasks` avec numéro entier stable et clés étrangères vers le projet et le parent, les nomenclatures et le journal unique, les commentaires et leurs références de pièces, les saisies de temps, et les liens typés avec leurs contraintes d’unicité. S’appuyer sur `app.share` pour le partage. Rattacher le travail agentique à la tâche au moment de l’admission, par le contrat public de `work`. Appliquer les ACL avant filtrage et pagination, versionner les écritures concurrentes, publier après commit et rendre les mutations rejouables via les reçus existants. [DbAdmin](../../docs/fr/dev/dbadmin.md), [Migration Rust](migration-progressive-rust.md), [Flux d’exécution](../../docs/fr/architecture/flows/agent-execution.md)

Le Service interne **Gestion de projet** (code proposé `project`) expose aux agents les mêmes opérations que la fiche et ses réglages habilités. Les outils couvrent la lecture et la recherche, la création, les transitions, le déplacement, la réaffectation, le partage des projets, les commentaires et pièces, le temps, les nomenclatures, l’historique, les liens et les rattachements. Les politiques de connexion et les droits des ressources s’appliquent à chaque appel. Dans le contexte commun aux harnais, ajouter un bref bloc de tâches ouvertes assignées à l’agent (titre, URI, état, échéance). Inclure la tâche projet de l’exécution courante lorsqu’elle est autorisée, et revérifier la visibilité à la reprise. [Outils et processus](../../docs/fr/architecture/flows/process.md), [Contexte agentique](../../back/app/agent/context.py)

## Ordre de livraison

| Lot | Critère de réception |
|---|---|
| 1. Fiche, liste, accueil et collaboration | Créer « Préparer un atelier » et ses sous-tâches, assigner, retrouver sa tâche depuis l’accueil, partager le projet, commenter, joindre un fichier et saisir du temps. Clôturer la dernière feuille puis la rouvrir et vérifier les transitions immédiates sur plusieurs ancêtres, le journal et la révocation de droits. |
| 2. Kanban, Gantt et liens | Afficher les enfants d’un nœud dans le Kanban, changer un état au clavier puis ouvrir la même fiche dans le Gantt. Vérifier les neuf choix, le libellé réciproque, l’avertissement d’un obstacle et, pour **Précède / Suit**, la flèche, le conflit de dates et le refus d’un cycle. |
| 3. Intégration dans Galaris | Retrouver la tâche depuis un Sujet et afficher la même carte dans Discussion et Documents. Après déplacement, le lien fonctionne. Après révocation, la carte ne révèle plus les métadonnées. |
| 4. Pilotage agentique et bilan | Un agent retrouve ses tâches, modifie une fiche par le Service, lance une exécution liée et délègue. Après reprise, le journal, les liens et les coûts restent cohérents. Qualifier les premiers outils MCP dès les lots qui livrent leurs opérations. |

Utiliser des données synthétiques, vérifier les transitions et la concurrence sur PostgreSQL éphémère, puis rejouer ces parcours dans l’application assemblée. À la livraison, documenter les parcours FR/EN et régénérer la cartographie.

## Reprise et vérification des projets

Avant toute conversion, comparer les droits effectifs de chaque tâche avec ceux de son futur projet. Tenir compte des propriétaires, des droits directs et hérités, des équipes et des accès globaux. Une simple union des droits d’une branche pourrait ouvrir une fiche confidentielle. Signaler les écarts avant de retirer les partages historiques. Préserver les numéros, les liens, le journal et les rattachements aux travaux.

Vérifier sur deux comptes et deux projets que chaque compte retrouve sa propre sélection après reconnexion. Créer une tâche dans A avec une sous-tâche dans B. Vérifier que la sous-tâche reste accessible depuis B si le parent devient inaccessible, et que la révocation de B masque ses métadonnées dans A. Contrôler les mêmes refus via les liens directs et les outils MCP.

## Décisions à valider

- Déterminer le regroupement initial des tâches dont les droits diffèrent au sein d’une branche.
- Préciser si l’arborescence de A inclut les sous-tâches lisibles de B ou si seule la fiche du parent les affiche.

- Prévoir le traitement d’un propriétaire désactivé et confirmer qui peut clore une feuille terminée.
- Confirmer les effets des relations sur le Gantt lors des premiers parcours.
- Aligner ce chantier avec [Travaux et fusion des Objectifs](travaux-et-fusion-des-objectifs.md). La tâche projet est le candidat au suivi durable commun. La reprise éventuelle des cycles d’Objectifs et le besoin d’un pilote distinct demandent leur propre arbitrage.
