---
type: epic
title: "Lab IA — étalonnage, comparaisons et gardes"
status: in-progress
refined: false
documentation: true
parent: initiative-galaris
covers: ["CAP-4"]
---

# Lab IA — étalonnage, comparaisons et gardes

- [Périmètre des campagnes](../../initiative-galaris.md#périmètre-des-campagnes)

## Contrats à réutiliser

Le socle des campagnes, snapshots, répétitions/budgets et revues humaines est décrit dans
l'[architecture](../../../../docs/fr/architecture/ai-lab-evaluation.md) et le
[guide utilisateur](../../../../docs/fr/user/lab-ai.md).
Les campagnes Process et leurs Datasets natifs sont réalisées dans
[0225](../../../decisions/0225-process-lab-native-datasets.md).
Les rapports d'étalonnage, l'incertitude par cas et la répétabilité du juge sur sorties
fixes, par API et interface, relèvent de
[0230](../../../decisions/0230-lab-human-calibration-and-case-uncertainty.md)
et [0236](../../../decisions/0236-lab-fixed-output-judge-repeatability.md).
Ces fonctionnalités ne sont plus à implémenter ; les expériences réelles,
l'arbitrage et la séparation des variances restent ouverts.

## Lots restants

Pour le [parcours MCP](../../../../back/app/mcp/tests/administration/lab.rs), vérifier
la reprise après accord et la facturation d’une demande rejouée. Conserver les
jeux de données, résultats et droits lors de la réouverture de l’expérience.

Pour la comparaison des harnais, rejouer les mêmes cas synthétiques sur Rig,
Claude Agent et les points d’accès compatibles, à droits et budgets identiques.
Séparer les cas non pris en charge des échecs. Mesurer délai du premier texte,
coût, appels d’outils et reprise après accord. Les anciens résultats du serveur
Python ne constituent pas une référence de performance du serveur actuel.

| Lot | Travail | Réception |
|---|---|---|
| Étalonnage humain | Corpus annotés par mécanisme, arbitrage justifié, biais/corrélation/faux passages du juge. | Erreur de passage mesurable contre référence humaine revue, juge/corpus/date versionnés ; panne/couverture faible sans bonne note fictive. |
| Incertitude | Expériences réelles, qualification sur corpus représentatifs et séparation de la variance candidat/juge. | Répétitions d'un épisode non présentées comme observations indépendantes ; répétabilité du juge mesurée séparément. |
| Comparabilité/tendances | Campagnes réelles du protocole FR/EN ; politiques pour changement de rubrique/corpus/juge ; tendances dimensionnelles. | Aucun changement de référence présenté comme gain du candidat ; résultats liés aux snapshots et incertitude publiée. |
| Gardes | Baseline approuvée/remplaçable, seuils dimensionnels/globaux/erreurs/couverture, verdict machine et export CI. | Nouvelle défaillance critique bloquante malgré une moyenne meilleure ; verdict reconstructible, rapport narratif sans pouvoir de lever la garde. |
| Portabilité/gouvernance | Import/export versionné des datasets/résultats ; revue des références, rétention, gel/ouverture des holdouts. | Corpus/paramètres/provenance préservés, secrets et droits des sources respectés. |
| Jugement renforcé | Juges multiples/arbitrage si besoin mesuré ; biais de position, verbosité et auto-préférence. | Risque réduit et coût connu face au juge courant ; nombre de juges sans valeur probante propre. |
| Mocks Process — seconde phase | Création de mocks d'applications externes, simulation et campagnes hybrides, après l'infrastructure Process. | Mocks et configuration conservés, isolation des cas et absence de repli réel ; conformité aux vrais contrats et interprétation des mesures à qualifier à ce stade. |

Préparer étalonnage/comparabilité, puis incertitude, avant gardes décisionnelles.
Les datasets versionnés restent entièrement synthétiques. Une revue masquée ne supprime
pas l'exposition passée aux réponses.

## Extension Process : mocks d'applications

Le Lab prend en charge la génération synthétique, les tests et benchmarks des processus.
Le socle utilise déjà les accès publics, Datasets, résultats et métriques Process.
Les tests de droits, DB, reprise et runs réels conservent ces garanties ; les mocks
d'applications restent un travail distinct.

Chaque lancement Lab utilise la dernière sauvegarde courante, comme les autres appelants.
Conserver avec les résultats les cas JSON/PJ synthétiques, paramètres, harnais et références
Process des contenus réellement démarrés. Comparer les campagnes enregistrées ; aucun
pinning de dépendance ni paramètre de version Process à exécuter. Une restauration de
l'historique remet un contenu en courant avant son nouveau lancement. Les Datasets des
runs restent distincts des datasets de test du Lab.

Les mocks d'applications sont une seconde phase, sans conditionner la livraison du socle.
Ils pourront simuler état, réponses/fichiers, délais, erreurs et callbacks aux frontières
Services/Process, avec journal d'effets et bindings isolés sous droits Lab. Pas de repli
implicite vers une application réelle ni de secrets métier dans les fixtures. Qualifier
leur conformité aux vrais contrats et distinguer simulation, intégration et agents réels
quand cette extension sera réalisée ; un coût synthétique ne prouve pas une dépense réelle.

Les capacités Lab sont étendues progressivement sous droits Lab et Process. Les budgets
de campagnes déjà configurables
restent des contrats du Lab ; ils ne deviennent pas des budgets d'exécution des processus
métier, explicitement absents de la v1.

## Campagnes de modèles de décision regroupées

Les campagnes réutilisent les workflows de
[0129](../../../decisions/0129-shared-decision-model-workflows.md).
Le pilote dispatcher sans témoin texte ni répétitions suffisantes ne conclut pas la comparaison.

Comparer spécialisé/texte sur mêmes cas FR/EN, configuration figée, répétitions et holdout ;
qualifier Jev réel séparément du transport simulé.

| Usage | Mesure spécifique |
|---|---|
| Dispatcher / pairs IA | Route, effort, langue, escalades inutiles et délai jusqu'au début utile. |
| Topics messages/WorkItems | Continuité, frontières, réemploi et créations pertinentes. |
| Rétention | Aucun fait durable perdu par ignore/link, surtout mêlé, nouveau ou contradictoire. |
| Déduplication | Équivalence complète, faux rattachements et informations distinctes préservées. |
| Classement parallèle | Topic disponible sans ralentir l'admission ni les traitements concurrents. |

Séparer candidat sans repli et système avec repli ; compter aussi les appels de rédaction.
Mesurer préparation, persistance, attente, transport, inférence, validation/application,
p50/p95, coûts et taux de repli. Inclure ambiguïté, ordre d'options, contenu adversarial,
erreurs et arrêt avant repli ; réponses tardives/crash/relecture sans double effet.

Optimisations seulement après mesure : clients/connexions réutilisés, attente/concurrence
bornée, politique d'incertitude par usage/version/langue, coupe-circuit si besoin.
Pas de double appel spéculatif systématique ni cache sémantique de décision.
Préserver choix texte quand sélection vide, budgets et absence de provider implicite.

Un nouvel adaptateur direct ou local exige un besoin démontré et une qualification
de son contrat fournisseur ; il n'est pas un préalable aux campagnes existantes.
Usages supplémentaires (ressources/skills/outils, Goal/planner, booléens/ordinaux)
restent des expériences à justifier par une décision fermée évitant un travail génératif utile.

## Mesures communes et clôture

Le [protocole délai/coût/qualité](../../../../docs/fr/dev/lab-reference-corpus.md#campagne-délai-coût-et-qualité)
mesure le Lab ; son admission simulée ne qualifie pas le transport utilisateur.
Le [plan conversationnel](../../tickets/epic-fiabilisation-conversationnelle/epic-fiabilisation-conversationnelle.md) possède cette mesure complète,
et le [plan mémoire](../../tickets/epic-amelioration-globale-memoire/epic-amelioration-globale-memoire.md) les questions de rappel.

Réutiliser suites de décisions, workflows/Topics et Lab recensées dans le
[catalogue fonctionnel](../../../../docs/fr/dev/functional-tests.md).
Publier les campagnes et limites, retirer les lots démontrés ou transférés.
Une recette fournisseur ordinaire ne justifie pas de conserver un plan d'implémentation terminé.
