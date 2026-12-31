---
type: spike
title: "Travaux et fusion des Objectifs"
status: draft
refined: false
documentation: true
---

# Travaux et fusion des Objectifs

Les [tâches Projet](../decisions/0338-project-tasks.md) portent déjà un suivi
arborescent, un journal et des liens vers les [exécutions](../../back/app/orchestration/work/project.rs).
Déterminer ce qui peut réutiliser cette fiche avant de retenir un suivi distinct.
Les cycles d’Objectifs et le suivi métier proposé ci-dessous restent à arbitrer.

Un **Travail** (`Work`) porte le suivi d’une affaire concrète depuis sa création jusqu’à son résultat. Un humain le pilote et un agent principal le fait avancer. Le Travail garde son identité entre deux conversations, pendant une attente et à travers plusieurs exécutions. À terme, il absorbe les Objectifs comme entité métier. Leurs capacités utiles de suivi automatique deviennent des fonctions du Travail. Le périmètre des relances et les modalités de reprise des Objectifs existants restent à qualifier.

## Identité, rôles et arborescence

- **Sujet** (`Topic`). Chaque Travail est lié à un Sujet qui permet de le retrouver et de le regrouper. « Achats de matériel » regroupe les travaux « Commander une souris pour l’accueil » et « Commander une souris pour l’atelier ». Chacune de ces commandes a sa propre identité et ses propres pièces. Le classement par Sujet et l’arborescence des Travaux répondent à des besoins distincts. [Modèle des Sujets](../../back/app/topic/models.rs)
- **Pilote et exécuteur.** Un humain pilote précise le résultat attendu, arbitre, valide selon les règles applicables et peut réaffecter le Travail. Un agent principal organise les actions, signale les blocages et tient le suivi à jour. D’autres humains et agents peuvent intervenir selon leur rôle. Les contacts associés, tels que le fournisseur, restent des références issues du carnet de contacts. La sélection des intervenants et les droits de partage s’appuient sur les annuaires et les mécanismes d’autorisation existants. [Contrats de partage](../../back/app/share/mod.rs)
- **Sous-travaux.** Un Travail peut avoir un parent et plusieurs enfants, avec une arborescence acyclique. « Écrire un livre » peut avoir pour sous-travail « Rechercher l’histoire du sujet », avec un responsable et un dossier de sources comme résultat. Une recherche ponctuelle reste un travail d’exécution. Le parent affiche l’état de ses enfants et garde ses propres critères de fin. L’arborescence représente la décomposition du résultat. L’ordre de déclenchement des actions relève d’une règle explicite.

## Fiche de suivi et interface de gestion

L’entrée **Travaux** propose une liste filtrable par Sujet, pilote, agent et état, avec une vue des travaux en cours et récents et un accès aux archives. Le détail donne accès à l’arborescence, aux pièces, à la chronologie et aux commandes permises par le rôle. Le parcours initial commence avec la création d’une fiche, l’affectation des responsables et le rattachement d’un travail ou d’une pièce existante.

La fiche conserve ce qui doit survivre à un changement de conversation ou d’exécution : résultat attendu et preuves de clôture, état métier, prochaine action, personne ou agent attendu et, si elle existe, date de reprise. Une courte note peut expliquer un arbitrage ou un blocage. La chronologie assemble les événements utiles issus des ressources liées et les décisions prises sur le Travail. Les travaux et processus fournissent leur état réel, la fiche indique ce qui compte maintenant. La vue actuelle des travaux actifs fournit déjà une partie de ces données. [Projection des travaux et processus actifs](../../back/app/conversation/mod.rs)

La première proposition de cycle distingue **En cours**, **En attente**, **Terminé** et **Archivé**, avec réouverture explicite. L’état **En attente** s’applique lorsque la prochaine action utile dépend d’une condition externe. Une attente locale peut coexister avec d’autres actions possibles. La **pause** représente une décision du pilote de suspendre les départs automatiques. Il reste à décider si elle se présente comme un état ou comme une commande indépendante, par exemple pour mettre en pause un Travail déjà en attente. La clôture s’appuie sur le résultat attendu et sa preuve. L’archivage sort le Travail du contexte courant de l’agent et conserve la consultation par recherche. Les règles de classement parmi les travaux récents et l’éventuel archivage automatique restent à définir. Un Travail en attente reste visible pendant une longue période sans activité.

Les pièces sont des références aux ressources de leurs domaines : travaux, documents, fichiers, mails, événements d’Agenda, contacts, compétences et processus métier. Une exécution de processus apporte un état et des résultats, une définition peut indiquer la procédure à suivre. Une compétence associée est une indication de contexte, son utilisation reste soumise aux attributions de l’agent. Le Travail vérifie les droits sur sa propre fiche et chaque lecture de ressource respecte également les droits à la source. Les projections et totaux visibles tiennent compte des droits sur les enfants. Une référence Mail reste liée au compte d’origine et peut devenir périmée, par exemple après un déplacement. [URI des ressources](../../docs/fr/architecture/flows/media-resources.md#uri-de-ressources), [Contrat Mail](../../back/bridge/mail/mod.rs)

## Orientation des entrées et reprise des attentes

Les discussions restent dans la messagerie. Un tour peut utiliser un Travail comme contexte. Dans le Chat, le premier parcours permet de désigner explicitement le Travail pour le prochain message ou d’ouvrir la conversation depuis sa fiche avec ce contexte. Les travaux et exécutions de processus lancées pour ce Travail en héritent lors de leur admission.

L’agent reçoit une liste courte de Travaux accessibles, en cours, en attente ou récemment terminés, avec ouverture de la fiche complète à la demande. Pour chaque entrée, la décision proposée distingue **rattacher à un Travail existant**, **ouvrir un Travail**, **poursuivre sans effet sur les Travaux** et **demander une précision**. Une demande explicite ou une règle autorisée peut ouvrir un Travail. Un résultat ambigu propose une clarification dans le Chat ou une décision du pilote en arrière-plan. Il reste à définir les critères pour reconnaître une nouvelle affaire qui mérite un suivi durable.

Chercher d’abord une référence exacte, une réponse à une interaction connue ou un identifiant métier, comme le numéro de commande. La continuité récente du fil et le Sujet aident à départager les candidats autorisés. Un changement de sujet dans la discussion peut changer le contexte du tour suivant. Le rattachement est corrigeable et sa provenance est consultable. Le dispatcher conversationnel est un point d’intégration pour les rounds. Le traitement Mail s’appuie sur le reçu canonique et son autorisation de lecture. Documents, fichiers et résultats de processus passent par les observations de leurs domaines. Ces entrées peuvent partager un contrat de décision Travail tout en gardant leurs permissions et la responsabilité de leur admission. [Analyse de continuité existante](../../back/app/conversation/routing.rs), [Admission des conversations](../../docs/fr/architecture/flows/messaging.md#admission-des-conversations-humaines), [Réception Mail](../../back/bridge/mail/admission.rs)

**Rattacher, satisfaire une attente et reprendre sont trois décisions.** L’attente indique ce qui est attendu, la référence métier à vérifier, la preuve suffisante et, éventuellement, une échéance de relance. Un accusé de réception du fournisseur enrichit la commande et laisse ouverte l’attente de livraison. Un avis d’expédition peut mettre à jour la date prévue. Une preuve de réception correspondant à la commande peut satisfaire l’attente de livraison et rendre l’étape suivante éligible. Si le pilote a mis le Travail en pause, la preuve peut être conservée et signalée. La reprise d’actions attend la décision du pilote. Une échéance déclenche une vérification ou une relance et l’attente reste ouverte jusqu’à satisfaction.

Au moment d’appliquer une décision, relire les droits, l’état et la version de l’attente. Un message rejoué, une pièce jointe découverte par deux voies ou une course entre la réception et l’échéance doivent converger vers une seule reprise pour la même étape. Le premier parcours à qualifier associe deux commandes du même Sujet, un courriel informatif, une preuve valide pendant l’attente et la même preuve pendant une pause manuelle. L’arrivée de fichiers et de documents relève aussi du [plan de déclencheurs événementiels](story-execution-evenements.md).

## Articulation avec les processus métier

Le lien reste une question de conception à éprouver sur le même achat, avec et sans circuit BPMN. Galaris sait déjà conserver un `ProcessRun` en attente de ses entrées, recueillir des réponses humaines par la messagerie et libérer le run après validation. Process conserve la définition, les activités, les attentes internes, les variables et les résultats de cette exécution. Le Travail conserve le résultat de l’affaire et les étapes qui l’entourent. [Préparation des entrées Process](../../docs/fr/architecture/flows/process.md#découverte-par-lagent), [Activités humaines](../../docs/fr/dev/native-processes.md#acteurs-et-activités-humaines)

Trois liens sont à comparer sur ce parcours.

- **Rattacher un run existant.** La fiche projette l’état d’un circuit d’approbation déjà lancé et peut utiliser son résultat comme preuve. C’est le premier lien à qualifier.
- **Lancer un processus depuis un Travail.** Une étape de la commande peut démarrer un circuit d’approbation. Process reste propriétaire de ses autorisations et de la collecte de ses entrées. Son résultat peut satisfaire une attente du Travail. Par exemple, l’accord permet de passer à la commande, puis la livraison et la facture gardent leur propre suivi métier.
- **Ouvrir un Travail sur un événement de processus.** Une règle explicite pourrait créer un Travail de suivi à un point précis d’un workflow. Étudier le cas qui le justifie et la corrélation stable avec le run avant de le généraliser.

Décider où réside chaque attente. Pour « l’acheteur doit approuver », l’activité Process reçoit la réponse et le Travail en projette l’issue. Pour « la souris doit être réceptionnée » après la fin du circuit d’approbation, le Travail peut porter l’attente. Un résultat tardif de Process reste une observation du run et la reprise du Travail suit son état courant. Il reste à qualifier les effets d’une pause du Travail sur un run déjà engagé, la remontée des erreurs et l’utilité d’un lien avec la définition du processus en plus du run.

## Attribution des tokens et du coût

Afficher les tokens d’entrée et de sortie et le coût LLM, avec un total propre au Travail et un total cumulé de la branche. Partir des appels physiques et de l’usage canonique déjà enregistrés. Figer une attribution unique à l’exécution, y compris pour une relance automatique ou un travail délégué. Une même inférence peut avoir plusieurs chemins de corrélation, par exemple travail, processus et tour. Son identité canonique évite le double comptage. Un lien documentaire ou le rattachement tardif d’un travail renseigne la fiche sans déplacer les dépenses historiques. Qualifier séparément la couverture des appels conversationnels et des harnais avec télémétrie partielle. [Usage et coût](../../docs/fr/architecture/flows/agent-execution.md#usage-et-coût), [Attribution des appels LLM](../decisions/0304-runtime-llm-call-attribution.md)

## Relances automatiques et fusion des Objectifs

Le Travail devient la surface de gestion du résultat attendu, de l’agent, de l’historique et du suivi. Une **relance** est un passage planifié ou demandé explicitement qui demande à l’agent de vérifier la situation, d’effectuer la prochaine action autorisée, puis de conserver son résultat. Exemple pour la commande de souris : contrôler si la facture est arrivée vendredi, relancer le fournisseur si les conditions sont réunies, arrêter les vérifications une fois la facture enregistrée. L’Agenda peut présenter l’échéance et l’état de la relance.

Le moteur d’Objectifs possède déjà des passages durables, des fenêtres horaires, la pause, le lancement manuel, des cycles qui créent des travaux et un jugement facultatif de fin. Étudier leur réemploi derrière Travail. Qualifier d’abord une date de reprise, une cadence régulière et une pause explicite. Inventorier les autres comportements à reprendre avant de retirer Objectifs, dont le délai après un cycle, les séries à dates fixes, le déclenchement par un parent et la rétrospective système. Le déclenchement relationnel historique est distinct du lien d’arborescence. [Machines d’état des Objectifs](../../docs/fr/architecture/state-machines.md#objectifs), [Passages durables dans l’Agenda](../decisions/0283-goal-agenda-passages.md), [Jugement de fin de cycle](../decisions/0296-decision-only-goal-monitoring.md)

Une relance doit rester identifiable après un redémarrage ou une livraison répétée et retrouver le travail déjà admis. Il faut définir ce qui se passe lorsqu’une version du suivi change alors qu’un passage est engagé. Une attente métier peut garder sa date de vérification. Une pause volontaire, une clôture ou un archivage bloque les nouvelles relances. Les effets déjà engagés gardent leur reçu et suivent les commandes de leur domaine propriétaire. Une fin de travail fournit un résultat d’exécution. Pour clôturer le Travail, l’agent ou le pilote doit constater la preuve métier attendue, avec la validation humaine requise le cas échéant.

La fusion finale retire l’entité Objectif de l’usage courant après vérification des parcours existants. Préparer une correspondance stable entre chaque Objectif historique et son Travail cible, y compris une correspondance de Sujet à valider puisque les Objectifs ont aujourd’hui leur propre catégorie. Conserver les agents, l’identité du pilote ou la provenance du référent, les relations, les documents de suivi, les cycles, les travaux, les coûts, les pauses et les échéances. Prévoir un traitement explicite lorsque le pilote humain ne peut pas être résolu depuis des données historiques, ainsi qu’un régime de compatibilité pour les URI, API et outils existants pendant la transition. La reprise d’un cycle déjà engagé doit avoir une seule autorité de planification à tout instant. Qualifier la migration et sa réexécution sur un jeu synthétique avant toute bascule. [Modèles des Objectifs](../../back/app/goal/models.rs), [Tests des cycles](../../back/app/goal/calendar/tests.rs)

## Lots et critères de réception

La qualification du [pilote événementiel Mail et Fichier](story-execution-evenements.md#qualification-progressive) précède l’ouverture, le rattachement et la reprise automatiques des Travaux à partir d’entrées externes. La fiche pilote et le rattachement explicite restent des parcours indépendants. La reprise automatique ajoute ensuite la décision propre au Travail sur les faits déjà observés.

| Lot | Périmètre proposé | Réception observable |
|---|---|---|
| 1. Fiche pilote | Ressource Travail, Sujet, rôles, suivi, interface, premiers liens Work et Document, archives. | Une commande de souris garde son état et sa prochaine action pendant une attente sans exécution. Le pilote la retrouve et la clôt sur une référence comptable vérifiable. Un lecteur non habilité ne voit ni fiche privée ni métadonnées de pièces. |
| 2. Orientation des entrées et pièces | Contexte explicite, suggestion de rattachement, choix entre reprise, ouverture ou aucun effet, liste agent et références Mail, Fichiers, Agenda, Contacts, Compétences et Process. | Deux commandes partagent le même Sujet. Une référence exacte sélectionne la bonne commande, une demande ambiguë appelle une précision et un échange ordinaire garde son parcours habituel. Les pièces révoquées ou périmées restent protégées. |
| 3. Arbre et coûts | Sous-travaux, délégation, attribution des usages et cumul visible. | Sur « Écrire un livre », la recherche déléguée garde ses pièces et son résultat. Un appel lié à un travail issu d’un processus est compté une fois. Les accès et les totaux restent corrects après réaffectation ou réorganisation de l’arbre. |
| 4. Attentes et relances | Preuve de satisfaction, reprise autorisée, relances durables et parcours comparé avec un Process. | Une mise à jour informative laisse l’attente ouverte. Une preuve valide et son échéance concurrente admettent une seule prochaine action. En pause, la preuve est visible et la reprise attend le pilote. L’approbation BPMN est résolue par son run. |
| 5. Fusion des Objectifs | Traitement des suivis récurrents, reprise des données et retrait progressif de l’ancienne surface. | La reprise d’un Objectif conserve sa pause, sa prochaine échéance, son historique et ses données. Un cycle déjà engagé conserve son travail et poursuit son suivi sous une autorité unique. |

Les deux premiers parcours de qualification sont synthétiques : une commande de souris jusqu’à l’enregistrement comptable, puis un livre avec plusieurs sous-travaux. Avant la fusion, ajouter un Objectif récurrent, un Objectif lié à un parent et un cycle déjà en cours pour vérifier les cas de migration et de coexistence.

## Décisions à instruire

- Déterminer les modes de relance à présenter, la cadence, les fenêtres et le traitement d’une échéance manquée. Définir pour chaque attente qui peut la satisfaire, sur quelle preuve, et à quelles conditions une action repart automatiquement.
- Fixer la politique de création face à une entrée nouvelle. Qualifier les cas d’ambiguïté, d’entrées multiples dans un round et de preuves contradictoires ou tardives.
- Comparer les liens Travail et Process sur un circuit réel de test, y compris attente d’une réponse, échec du run et clôture du Travail.
- Définir qui peut clore, rouvrir, déléguer, réaffecter ou modifier une cadence, et comment sont traités les héritages de rôle dans l’arbre.
- Décider si un suivi récurrent sans fin, tel que la rétrospective hebdomadaire, reste un Travail durable ou si chaque période donne lieu à un Travail distinct.
- Préciser la source des faits de clôture, la forme du suivi libre et la durée de la vue des travaux récents. Qualifier les données de coût partielles et la présentation des agrégats selon les droits.
- Inventorier les dépendances à Objectifs et le cycle de vie de leurs documents de suivi. Choisir le régime de compatibilité puis les conditions de retrait après qualification.
