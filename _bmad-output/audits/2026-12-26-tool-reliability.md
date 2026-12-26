# Fiabilité des appels d’outils Galaris

## Demande du 26 décembre 2026

« tu peux finir de fiabiliser tous les appels de tous les tools présents dans Galaris ? »

Repartir du [cinquième rejeu](rejeu-claude-agent-outils-5.csv) et du catalogue
actuel. Vérifier les contrats réellement montés pour les agents, les appels
MCP publics, les refus corrigibles et la restitution des reçus. Séparer
l’exposition, le résultat technique, le résultat métier, les droits et les
effets persistants. Utiliser uniquement des ressources synthétiques et des
services simulés en environnement isolé.

Points d’avancement demandés deux fois par « où en es-tu ? » puis par
« où en es-tu ? qu'as-tu fait ? ».

Précision de périmètre du 26 décembre 2026

« surtout ne rajoute pas de fonctionnalité sans me demander, là tu tests & tu corriges les bugs exclusivement »

Demande de délai en cours de vérification, « en as-tu pour longtemps ? ».

Demande de synthèse, « résume moi tout ce que tu as fait ».

Consigne finale du 26 décembre 2026, « commit ».

## Sixième rejeu

Le [tableau des 304 noms](rejeu-claude-agent-outils-6.csv) reprend les 303 entrées
de l’inventaire et l’outil d’un guide synthétique. Les registres statiques natif
et MCP public comportent respectivement 293 et 250 outils et se recoupent.
Les droits, le moteur, le type de conversation, les comptes et les modèles
configurés déterminent lesquels sont appelables à un moment donné.

Le client Claude épinglé par le projet a été exécuté dans Docker. Un fournisseur
local pilote ses choix. Les essais utilisent des bases PostgreSQL jetables,
des agents synthétiques et des services externes simulés. Les tests Console
utilisent aussi un serveur OpenSSH jetable. Aucun compte de production n’est
intervenu.

| Campagne | Résultat et interprétation |
|---|---|
| Work avec Claude, mêmes agents et arguments que la référence | 243 outils exposés, 64 retours et 179 refus transmis au modèle. Les 243 Work ont abouti. La sonde a aussi demandé les 61 noms absents du catalogue. Ces Work se sont arrêtés avant tout appel au service. |
| Variation du même catalogue | 205 premiers champs obligatoires omis et 38 appels avec un champ inconnu. Le modèle a reçu 243 refus. Chaque omission indique le nom du champ. |
| MCP public | 239 outils dans chaque version du protocole, 2025-11-25 et 2026-07-28. Les mêmes cas sont soumis aux deux versions, y compris les arguments qui ne sont pas un objet JSON. |
| Profil MCP avec modèles spécialisés | Quatre outils, deux protocoles et six cas par outil. À identifiant d’opération constant, passer du texte au type déclaré conserve la même approbation. Changer le contenu de la demande est refusé. Huit demandes en attente et aucune génération lancée. |

Un **retour** décrit la réponse du service. Un **refus** peut être la bonne réponse
à une cible synthétique inexistante, à un champ manquant, à des droits insuffisants
ou à une approbation nécessaire. « Hors contexte » indique que la demande n’a pas
été envoyée au service. Les colonnes vides correspondent aux essais non applicables.

Dans le cinquième rejeu, la lecture `lab_dataset_list` était enregistrée puis le
Work échouait. Son reçu est désormais restitué quand la page change et que
les données restent autorisées. Au dernier passage, `calendar_find_free_slots`
a signalé une fraîcheur insuffisante avant l’initialisation de l’agenda.
L’essai ciblé vérifie ce refus puis les créneaux obtenus après `calendar_list`.
Aucune disponibilité n’est inventée.

Sur les **304 noms**, 273 sont appelés directement dans les campagnes CLI
et MCP, profils spécialisés compris. Les 31 autres sont détaillés dans la
dernière colonne. Pour 24 d’entre eux, les tests Rust exercent le contexte
nécessaire, notamment la Console, les conversations, les processus, les bilans
d’objectifs et le compte REST. Les sept actions Lab suivantes passent par
des traitements internes et ne sont enregistrées dans aucun des deux
registres d’appels directs.

- `lab_dataset_generate`, `lab_expected_generate`, `lab_run_analyze`
  et `lab_work_analyze` relèvent des opérations Lab.
- `lab_run_start`, `lab_run_resume` et `lab_run_rejudge` relèvent du
  lancement ou de la reprise des évaluations.

La campagne standard utilise exactement les clés obligatoires pour 236 des
243 outils. Les parcours complémentaires couvrent 101 noms et 353 appels.
On compte 290 retours, 62 refus transmis et un blocage d’autorisation avant
l’envoi d’un fichier à un destinataire non autorisé. Dans ce cas, le Work
échoue, l’appel reste marqué `pending` et aucun message, fichier, courrier ou
demande d’approbation n’est émis. Le contrôle de propriété est conservé.
Les compteurs complémentaires incluent les étapes de découverte et de reprise.

### Détail MCP

Les deux séries totalisent 1 599 requêtes, auxquelles s’ajoutent 48 contrôles
des profils spécialisés. Chaque version refuse les 239 appels dont les
arguments ne forment pas un objet JSON et les 205 appels auxquels il manque
un champ obligatoire. Parmi les 34 outils sans
champ obligatoire, 14 refusent le champ superflu et 20 lectures le signalent
par un avertissement. Les 139 écritures testées avec une option inconnue
sont toutes refusées.

Dans les deux séries concurrentes, 238 cas sur 239 ont le même statut.
`skill_set_category_authorization` est indisponible dans l’une des séries
concurrentes. En isolation, le même appel aboutit dans les deux protocoles.
Le tableau conserve les résultats des deux séries concurrentes.

Le montage initial des compétences en lecture seule provoquait une erreur
HTTP 500 sur `skill_release_ownership`. Le test isolé la reproduit dans les
deux versions et constate l’absence de transfert. Avec un volume jetable
accessible en écriture, le même appel effectue exactement un transfert,
passe de la révision 1 à 2 et retire les anciens droits. Un second appel
ne transfère rien. Le serveur continue de signaler les erreurs de stockage.

## Défauts reproduits et vérifications

- **Arguments et reprise.** Certains entiers transmis sous forme de texte
  devenaient des nombres dans le client Claude. La comparaison de la proposition
  et de l’appel échouait, notamment sur les projets, Lab et l’édition de fichiers.
  Les mêmes types déclarés sont pris en compte avant la validation, l’autorisation
  et le journal. Les identifiants opaques, les unions ambiguës et les nombres
  qui perdraient de la précision restent intacts. Les options inconnues pouvant
  modifier une écriture sont refusées avant tout effet.
- **Erreurs avant exécution.** Des appels invalides de recherche web, de
  messagerie, de courrier ou de lecture de média restaient en attente.
  Les refus récupérables parviennent au modèle avec une indication de correction.
  Les droits, les annulations et les erreurs après une émission incertaine
  conservent leur traitement propre. Les prérequis réels de création de contact
  et de tâche sont indiqués. Les tests de reprise conservent la même opération
  et contrôlent les effets persistants.
- **Reçus de lecture.** La comparaison d’une nouvelle page avec l’ancienne
  confondait les changements ordinaires et les pertes d’accès. Les tests qui
  imposaient la même page, le même ordre ou le même libellé ont été remplacés
  par des contrôles sur les références effectivement lues. Renommer, modifier
  un profil ou décaler une page conserve le résultat initial. La suppression,
  le changement de compte, la réaffectation du moteur ou le retrait des droits
  bloquent la restitution concernée. Les lectures CardDAV ne sont pas rejouées
  pour valider un reçu. Après un PUT, la carte rendue est celle soumise et
  l’ETag peut être absent si le serveur ne l’a pas renvoyé.
- **Écritures consécutives.** Une édition suivie d’un ajout ou d’un renommage,
  une mise à jour après création d’un événement et la projection automatique
  d’un objectif pouvaient invalider un premier reçu déjà confirmé. Les contrôles
  d’origine, de propriétaire et d’autorisation sont maintenus. Une révision
  périmée reste refusée avant écriture. Les tests vérifient les révisions,
  les contenus et l’absence de doublon après reprise.
- **Concurrence.** La consultation du catalogue réservait un modèle d’image.
  La vérification d’une approbation terminée verrouillait à nouveau le quota
  du responsable. Des transactions concurrentes se bloquaient mutuellement.
  Ces réservations restent effectuées pour les exécutions qui en ont besoin.
  Les tests contrôlent les verrous depuis une seconde transaction et les appels
  simultanés sur les images, les projets, les objectifs et l’agenda.
- **Tests du client.** Le CLI peut ajouter un rappel système après le cinquième
  appel. Les tests d’agenda et de Console vérifient le dernier échange hors
  rappel, le rôle, l’identifiant du reçu et son contenu. Le traitement des
  messages n’a pas été modifié pour ce cas. Le scénario historique de médias
  utilise explicitement son moteur d’origine.

## Portée de la vérification

**212 tests Rust ciblés ont réussi**, dont sept avec OpenSSH. Chaque test
est compté une seule fois, même après une reprise. Le test
`postgres_work_tools_fence_mutations_across_attempts` a été rejoué avec
les contrôles de changement de moteur, de modification du profil, de retrait
des droits et de suppression de l’agent. Trois essais successifs ont réalisé
40 appels chacun sans interblocage PostgreSQL. Chaque essai lance cinq
parcours en parallèle sur les médias, les projets, les objectifs et l’agenda,
puis extrait la première page du PDF produit.

Les essais Rust ont utilisé les cibles Docker du dépôt et des images de test
isolées avec compilation accélérée du serveur. Le contrôle de types Rust
a aussi été exécuté via `bash bin/check-rust.sh check`. Le tableau distingue
les appels directs, les refus, les contrôles de contexte et les opérations
internes. Il ne garantit pas la disponibilité des fournisseurs réels ni
un succès métier pour les jeux d’arguments volontairement invalides.
La validation complète `make validate` reste réservée à l’utilisateur.
