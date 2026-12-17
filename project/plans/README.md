# Plans actifs de Galaris

Tri du **14 novembre 2026**, à partir du code, des contrats, des tests et des décisions.
Ce répertoire conserve les travaux et conceptions encore ouverts. Les lots réalisés
et leurs historiques sont retirés des plans ; leurs preuves restent dans les
[décisions](../decisions/README.md), les [audits](../audits/) et la
[documentation](../../docs/fr/README.md).
Cette revue ne rejoue ni les parcours applicatifs ni les benchmarks.

Un plan ne vaut ni ordre d'implémentation ni nouvelle priorité produit.

## TODO du 15 décembre 2026 — Visibilité des pièces jointes

- [ ] Cumuler les droits de lecture issus des ressources qui partagent un fichier
  (tâches, notes, documents et conversations). Une seule ressource accessible suffit.
- [ ] Calculer deux tables de cache reconstructibles, une par couple fichier–utilisateur
  et une par couple fichier–agent. Les ressources et leurs droits restent la source de vérité.
- [ ] Vérifier le droit de partager lors de l’ajout d’une référence. La connaissance
  d’une URI seule ne doit ouvrir aucun accès.
- [ ] Actualiser le cache lors des ajouts, retraits, suppressions et changements de droits
  ou de membres. Tester que retirer une source conserve les autres accès et que retirer
  la dernière révoque immédiatement la visibilité, l’aperçu et le téléchargement,
  pour les utilisateurs comme pour les agents.

## Essai sur deux chantiers indépendants

À l’ouverture de chacune des deux prochaines demandes pouvant être livrées séparément,
inscrire ici son intitulé et le résultat attendu. À la réception, relier son compte rendu
habituel et y répondre brièvement à trois questions.

- A-t-on pu accepter ce résultat alors que l’autre chantier restait ouvert ? En cas
  de blocage, quelle dépendance a imposé d’attendre ?
- Quelle vérification a changé la décision de livrer ou levé une incertitude précise ?
- Quelle étape a demandé de refaire du travail, et pour quelle raison ?

Après la seconde réception, comparer les deux retours. Conserver les pratiques qui ont
aidé à décider, alléger les doublons et choisir en priorité une difficulté qui s’est
répétée. Consigner la décision dans le second compte rendu, puis retirer ce suivi temporaire.

## Campagne engagée le 15 novembre 2026

Les cinq chantiers demandés sont repris dans les suivis existants :

| Chantier | Suivi | Première réception |
|---|---|---|
| Réussite des missions | Lab IA | Campagne synthétique avec modèle réel, revue des échecs et de la cohérence des références. |
| Arrêt et reprise | Fiabilisation conversationnelle | Contrats durables puis qualification des runtimes isolés, sans arrêter de travaux utilisateurs. |
| Précision mémoire | Amélioration globale de la mémoire | Pièces jointes, droits vivants et recherche dans des PDF synthétiques, dont les pages scannées. |
| Performance | [Travaux ouverts de l’audit d’optimisation](../audits/optimisation-generalisee/README.md#travaux-ouverts) | Lectures SQL Process/MCP jusqu'à 500 résultats, permissions Services ciblées et annuaires canoniques de 501/1 001 destinataires ; contenu, droits et fraîcheur préservés. |
| Première mission | [Observation de la première mission](#observation-de-la-première-mission) | Accueil, édition, partage et réouverture dans l'application assemblée. Prochaine étape ouverte : observer une personne qui découvre Galaris. |

L'autorisation porte sur les qualifications, les corrections démontrées et les
simplifications des mécanismes existants. **Tout nouveau mécanisme applicatif exige
l'accord explicite de l'utilisateur.** Les propositions de gardes ou de contrôle de
dérive présentes dans les plans ne sont pas autorisées par cette reprise. Réutiliser
les outils et tests existants ; ne pas ajouter de dispositif de supervision automatique.
Les qualifications ciblées ne clôturent ni les plans entiers ni les essais de charge,
les comptes distants réels ou la réserve indépendante encore manquants.

### Observation de la première mission

Sur une instance de développement avec un compte de démonstration, proposer à la personne
une consigne avec un résultat reconnaissable : « Demandez à un agent de préparer une liste
pour un pique-nique. Quittez la conversation, puis retrouvez sa réponse. » La laisser choisir
son chemin. Si elle hésite, lui demander ce qu’elle pense que l’application est en train de
faire. Noter à quelle étape une aide a été nécessaire, le cas échéant.

Critère de réussite de cette séance : la personne retrouve la réponse à sa demande initiale
sans guidage. Consigner ici le résultat, la première difficulté observable et le moyen de
vérifier sa cause, sous forme anonymisée. En cas de relance, par exemple, relever l’état
affiché avant le second envoi et tenter de le reproduire avec la même demande synthétique.
Si le parcours aboutit directement, consigner la réussite. La fréquence d’une difficulté
se vérifie lors d’autres séances.

## Statuts

| Statut | Signification |
|---|---|
| `design` | Conception conservée ; réalisation non engagée ou non démontrée. |
| `approved` | Périmètre accepté ; implémentation non commencée ou non démontrée. |
| `in-progress` | Implémentation en cours. |
| `partial` | Socle réalisé ; extensions ou expériences spécifiques ouvertes. |

## Extensions et expériences

| Plan | Statut | Reste à faire |
|---|---|---|
| [amelioration-globale-memoire.md](amelioration-globale-memoire.md) | `in-progress` | Embeddings réels, analyses partielles/échouées, recherche précise dans les pièces jointes, campagnes générales de rappel/acquisition et organisation des Topics après preuve de gain. |
| [graphe-memoire-multiechelle.md](graphe-memoire-multiechelle.md) | `partial` | Générations serveur, occurrences de fichiers, placement préparé, lecture régionale et qualification des très grands volumes. |
| [fiabilisation-conversationnelle.md](fiabilisation-conversationnelle.md) | `in-progress` | Identité sémantique, réserve indépendante, qualification multi-contextes/harnais, comptes externes, coordination de l'arrêt des Goals et parcours natifs restants. |
| [lab-evaluation-mecanismes-ia.md](lab-evaluation-mecanismes-ia.md) | `in-progress` | Campagnes annotées réelles, séparation des variances, comparabilité/tendances, gardes, portabilité, campagnes de modèles de décision et mocks d'applications Process. |
| [ordonnancement-llm-par-fournisseur.md](ordonnancement-llm-par-fournisseur.md) | `partial` | Provenance exhaustive en amont, priorités par opération, transports non tracés, coordination multi-backend et qualification fournisseur/charge. |
| [programmes-documentaires-json.md](programmes-documentaires-json.md) | `partial` | Parcours d'autorisation des nouvelles applications avec données et qualification création/utilisation/persistance/partage/amélioration par un agent. |
| [infrastructure-plugins-galaris.md](infrastructure-plugins-galaris.md) | `partial` | Archives signées, formats binaires, profils IA, aperçus, modèles Données, protocoles File Share et catalogue HTTPS administré. Autres protocoles, isolation tierce, schéma propre et publication officielle restent ouverts. |

## Conceptions

| Plan | Statut | Portée |
|---|---|---|
| [facade-execution-agentique.md](facade-execution-agentique.md) | `in-progress` | Façade v1 pour Work et Conversation. Adaptateurs de Process, Goal, Lab, des traitements de fond, des API HTTP et des médias spécialisés. Qualification transversale en cours. |
| [deux-harnais-internes.md](deux-harnais-internes.md) | `in-progress` | Pydantic AI gère les conversations standard. Le choix du harnais détermine l’exécution des travaux et les sessions directes `@deep`. Filiation des appels LLM, parité et benchmark des travaux embarquées. |
| [fluidite-droits-et-montee-en-charge.md](fluidite-droits-et-montee-en-charge.md) | `in-progress` | Montage MCP, streaming et contrôle des droits de dialogue. Admission Chat testée avec une seule connexion SQL, charge mixte à 30 et 50 comptes avec mesure dans Chromium. Restauration des ressources et endurance à qualifier. |
| [gestion-de-projet.md](gestion-de-projet.md) | `partial` | Tâches arborescentes, partage, accueil, vues Liste, Kanban et Gantt et rattachement des travaux agentiques. |
| [travaux-et-fusion-des-objectifs.md](travaux-et-fusion-des-objectifs.md) | `design` | Pilotage des Travaux, orientation des entrées, reprise des attentes, articulation avec Process, coûts et fusion des Objectifs. |
| [execution-evenements.md](execution-evenements.md) | `partial` | Pilote sur deux serveurs, statistiques par branche, restauration et reprise. [Contrôles par identifiant](couverture-evenements.csv) pour les 298 types raccordés. Les 763 décisions incluent aussi 341 cas conditionnels, 110 exclusions et 14 extensions. Aucune règle par défaut. Qualification de capacité et extensions hors pilote. |
| [architecture-evenementielle.md](architecture-evenementielle.md) | `partial` | Registre Rust, lancement `immediate` en mémoire et file Dream `high`, `normal`, `low`. Les effets externes restent chez leurs propriétaires. Mesures de capacité sur machine dédiée avant extension. |
| [declencheurs-evenementiels-et-dream.md](declencheurs-evenementiels-et-dream.md) | `partial` | Administration, catalogue, graphe des règles, simulation, supervision et reprise ciblée dans Dream. Les attentes Work et leurs preuves restent dans le moteur Work. |
| [evenements-application.md](evenements-application.md) | `design` | [Catalogue par domaine](catalogue-evenements.md) et [CSV filtrable](catalogue-evenements.csv), triggers de partage, file durable, ordonnancement Dream et actualisation des vues. Premier parcours Fichiers et droits effectifs. |
| [catalogue-evenements.md](catalogue-evenements.md) | `design` | Inventaire des 763 candidats par domaine et liens vers les producteurs à examiner. La couverture active est suivie dans le plan d’exécution. |
| [conversations-deep.md](conversations-deep.md) | `partial` | Basculement, reprise du flux, rattachement LLM et redirection Codex implémentés. Intégration du terminal natif sur le checkout Code et attachement à un terminal existant à compléter. |
| [cartes-mentales-documentaires.md](cartes-mentales-documentaires.md) | `partial` | Type Document, édition de branches, MCP et échanges disponibles. Contenus riches, thèmes, intégration Texte et qualifications externes restent ouverts. |
| [affichage-des-references-documentaires.md](affichage-des-references-documentaires.md) | `partial` | Socle Lien, Carte et Intégré dans Texte et Carte mentale. Lecteurs des autres formats et couverture des exports par format à étendre. |
| [actualisation-nomenclatures-frontend.md](actualisation-nomenclatures-frontend.md) | `design` | Invalidation Pinia entre onglets, événements WebSocket existants et rattrapage à l’usage, sans changement backend pendant la migration Rust. |
| [migration-progressive-rust.md](migration-progressive-rust.md) | `in-progress` | Backend Rust indépendant, convergence DbAdmin depuis les modèles des modules et qualification Docker de la bascule. |
| [persistance-agentique-async-native.md](persistance-agentique-async-native.md) | `design` | Retrait progressif de Greenlet, pilote du journal d’inférence à huit flux et contrats réutilisables pour le portage Rust. |
| [supervision-execution-llm.md](supervision-execution-llm.md) | `design` | Pilote petit/gros exécuteur, vérification métier indépendante, attente fournisseur, parcours persistant, puis supervision et escalade expérimentales. |
| [controle-distant-vnc.md](controle-distant-vnc.md) | `design` | Connexion VNC, captures MCP, simulation clavier/souris, sessions isolées et reprise humaine ; client RFB et compatibilité OS/serveurs à qualifier. |
| [consolidation-parametrique-lora.md](consolidation-parametrique-lora.md) | `design` | Gain à mesurer, corpus gouverné, trainer/serving à qualifier, invalidation et promotion dépendant des gardes du Lab. |
| [cible.md](cible.md) | `design` | Distribution publique, gouvernance d'effets, releases d'agents, autonomie événementielle, collaboration, interopérabilité, flotte et écosystème. |

## Maintenance

Chaque plan possède une seule entrée et un statut cohérent. Garder le manque actuel,
ses dépendances et ses critères de réception ; retirer les acquis vers leurs sources
canoniques, sans journal d'implémentation.
Supprimer un plan réalisé/absorbé et corriger ses liens entrants.
Regrouper les mesures communes ; une recette usuelle avant publication ne suffit pas
à maintenir un ancien plan. Préserver intentions non réalisées et blocages explicites.
