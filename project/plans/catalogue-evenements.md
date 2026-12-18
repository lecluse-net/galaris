# Catalogue des événements de Galaris

Statut `partial` · 17 décembre 2026 · [Inventaire CSV](catalogue-evenements.csv) · [Disponibilité par identifiant](couverture-evenements.csv) · [Règles dans Dream](../../docs/fr/admin/README.md)

Les 763 entrées décrivent des situations qui peuvent survenir dans Galaris.
Un événement peut correspondre à un dépôt de fichier, à un changement de
droits ou à la fin d’un traitement. Le catalogue recense les types de faits
envisagés. Il ne contient aucun historique d’utilisation.

Dans **Dream → Événements**, 298 types sont disponibles pour créer une règle.
Aucune règle n’est active à l’installation. Parmi les 465 autres types, 341
restent soumis à une condition technique, 110 sont écartés avec un motif et
14 demandent une extension. Le [tableau de couverture](couverture-evenements.csv)
donne les sources raccordées, les niveaux compatibles et le contrôle ou le
motif pour chaque identifiant. Les filtres et actions du catalogue initial
sont des propositions. Le serveur indique les choix réellement disponibles.

## Actions proposées par Dream

Une même action peut servir à de nombreux événements. Sur le registre de
développement du 17 décembre, les 298 types configurables se répartissent
en quatre groupes. Le [catalogue du serveur](../../back/app/dream/events/api.rs)
décrit les actions compatibles avec chaque niveau.

| Types | Ce qu’une règle peut faire |
|---:|---|
| 283 | Réveiller Dream immédiatement ou demander une actualisation différée du suivi. Le réveil laisse le planificateur vérifier ses conditions. |
| 11 | Revalider les fichiers pour les sessions d’un destinataire humain. Selon le type, Dream propose aussi le réveil ou le suivi. Seul `file.access_gained` propose le classement, le résumé et la miniature d’un PDF pour un lecteur humain autorisé. |
| 3 | Réveiller Dream immédiatement à l’ouverture d’un créneau, à l’arrivée d’un candidat ou à l’échéance d’une reprise. |
| 1 | Actualiser le suivi en priorité haute après admission d’un mail sur la connexion choisie. Le journal Mail conserve la responsabilité de l’admission. |

## Répartition par domaine

| Domaine | Types recensés | Configurables | Périmètre |
|---|---:|---:|---|
| [Agenda et Mail](#d1) | 73 | 31 | Calendriers, séries, invitations, rappels, boîtes et acheminement |
| [Projets, tâches et objectifs](#d2) | 108 | 58 | Projets, tâches, cycles, décisions et travaux d’agents |
| [Agents, Skills et services](#d3) | 94 | 50 | Administration, apprentissage, connexions, OAuth et autorisations |
| [Dream et disponibilité](#d4) | 30 | 14 | Créneaux, sélection, exécution et résultats |
| [Documents, fichiers et partage](#d5) | 109 | 68 | Révisions, stockage, pièces jointes, droits directs et hérités |
| [Conversations, messagerie et voix](#d6) | 90 | 16 | Chat standard et intégré, canaux externes, appels |
| [Processus](#d7) | 60 | 8 | Définitions, exécutions, étapes, attentes et moteurs |
| [Personnes, sécurité et administration](#d8) | 68 | 28 | Comptes, équipes, contacts, paramètres et incidents |
| [Mémoire, IA et contenus](#d9) | 80 | 21 | Mémoires, modèles, appels, budgets, Lab et médias |
| [Extensions, environnements et intégrations](#d10) | 51 | 4 | Plugins, MCP, webhooks, console, code et navigateur |
| **Total** | **763** | **298** | |

## Comment lire les propositions

- **Métier** (559) désigne un fait intéressant pour l'utilisateur ou une règle métier. **Technique** (63) concerne l'exploitation, les erreurs, les reprises ou les traitements internes.
- **Échéance** (28) suppose une horloge et une occurrence identifiable. Une modification de date doit invalider l'ancienne échéance.
- **Audit facultatif** (44) couvre notamment le R du CRUD. Compter une consultation autorisée explicite, sans transformer chaque rechargement, prélecture ou requête de liste en consultation.
- **Selon capacité** (55) exige une preuve du fournisseur ou une fonction prise en charge. **Extension** (14) indique une opération supplémentaire à prévoir, par exemple la suppression individuelle d'une tâche de projet. La nature classe le déclencheur et ne mesure pas son niveau d'implémentation.

Dans le CSV, le signe `+` sépare des exemples d'actions sélectionnables indépendamment, à adapter au résultat et aux droits. Un type peut rester sans règle. Une règle publiée contient au moins une action. Le [niveau de lancement](architecture-evenementielle.md#quatre-niveaux-de-lancement) se configure sur la règle. `immediate` lance directement en mémoire sans accès SQL pour le lancement ni reprise. Chaque action mise en file Dream (`high`, `normal`, `low`) doit avoir son propre suivi par occurrence et par règle. Si une notification différée échoue après création d’une tâche, seule la notification est à reprendre. Une lecture d'audit ou une actualisation ne doit pas relancer sa propre règle. Garder les secrets, corps de mail et contenus privés hors du catalogue et des journaux de routage.

## Dream peut déclencher son propre lancement

Exemple de règle proposée pour **un créneau qui se libère**.

1. Le [scheduler Dream](../../back/app/dream/scheduler.rs) constate que Dream est activé, qu'aucun appel vocal ni travail actif ne bloque la sélection et qu'aucun bail valide n'occupe les mécanismes gérés. Publier `dream.slot_available` au passage à cet état ou au premier constat au démarrage. Détecter la transition en mémoire. Après redémarrage, la sélection revérifie les réservations existantes.
2. Associer deux actions `immediate` à cette occurrence. La première réveille le scheduler en mémoire. La seconde actualise l’indicateur local. Le scheduler effectue ensuite sa propre sélection, sans réservation SQL dans les appels directs. La fin d'un appel, la fin d'un travail et la libération d'un bail sont des causes possibles d'une même ouverture.
3. Sous le verrou de sélection existant, revérifier la disponibilité, les délais de reprise et l'éligibilité du sujet. Réserver au plus un traitement. Distinguer la réservation `dream.run.claimed` du début réel `dream.run.started`. Si un travail a repris entre-temps, abandonner cette tentative.
4. Si la file est vide, attendre `dream.candidate_ready` ou `dream.retry_due` sans republier le créneau à chaque tour. Les réveils concurrents passent par la même sélection. Une plage horaire configurée ou un créneau d’agenda libre (`calendar.slot_available`) peuvent demander une vérification, sans garantir que le serveur est libre.

Le scheduler autonome actuel couvre `memory.document_structure` et `memory.project_process`. La [classification des messages](../../back/app/dream/live/scheduler.rs) a son propre ordonnancement.

## Où compter une seule occurrence

| Cas | Point de décision et exemple de règle |
|---|---|
| Agenda | Distinguer la série et son occurrence. Pour un rappel, filtrer sur l'occurrence d'origine et le délai. Une occurrence déplacée doit conserver une seule alerte valide. |
| Mail | À la réception, actualiser la boîte. Attendre l'admission avant de confier le mail à un agent. Pour l'envoi, filtrer sur envoi initial, réponse ou transfert. L'acceptation SMTP ne prouve pas la livraison. Réconcilier un résultat incertain avant toute nouvelle tentative. |
| Chat | Compter le message canonique une fois, que le Chat soit autonome ou intégré à un projet, document ou autre vue. Le canal, le contexte et le sens sont des filtres. Un accusé de lecture dépend du canal. |
| Objectifs | `goal.run_requested` exprime la demande. Déclencher `goal.cycle.started` quand le [nouveau cycle](../../back/app/goal/manual_run.rs) est enregistré en état RUNNING. Une reprise du même cycle conserve son identité. |
| Tâches et agents | Séparer la tâche de projet du travail d'exécution lié. L'[archivage d'une tâche](../../back/app/project/write.rs) est réversible. La [suppression d'un agent](../../back/app/agent/archive.rs) est un archivage logique. Réserver les événements de purge à une suppression physique confirmée. |
| Modifications | Une même mutation peut satisfaire une règle générale et une règle spécialisée, par exemple tâche modifiée et priorité changée. Corréler les deux par la mutation d'origine et regrouper les actions identiques d’une même règle. En `immediate`, ce regroupement reste limité à l’émission courante en mémoire. |
| Connexions et intégrations | Filtrer par service, compte autorisé, agent et protocole. Les passerelles de messagerie, les fournisseurs de modèles et les moteurs externes alimentent les familles correspondantes. Un changement de paramètre peut signaler sa clé, jamais sa valeur secrète. |
| Processus | Une attente BPMN reçoit un signal corrélé au bon run. Un callback répété ne doit pas terminer deux fois une étape. |
| Temps réel | Les [messages WebSocket](../../back/app/realtime.rs) comme `document.update`, `project.invalidate` et `dream.update` aident à rafraîchir les écrans. Leur réception par plusieurs clients ne doit pas multiplier les actions serveur. |

### Partages à décliner par ressource

| Ressource filtrée | Événements à proposer |
|---|---|
| Document Texte ou Données, dossier, projet, tâche autonome, définition de processus | Pour chaque ressource, `share.granted`, `share.changed`, `share.revoked` et, si applicables, `share.policy_changed` et `resource.owner_changed`. Filtrer par bénéficiaire, équipe et niveau. |
| Ressource accessible directement ou par héritage, notamment tâche d'un projet | `access.gained`, `access.changed`, `access.lost` après comparaison des droits effectifs. Un changement d'équipe ne crée pas une attribution directe. |
| Fichier accessible par plusieurs parents | `file.access_gained`, `file.access_changed`, `file.access_lost`. Le retrait d'un partage laisse le fichier visible tant qu'un autre chemin valide subsiste. |
| Mémoire personnelle | Aucun partage. Les événements restent privés à l'agent et aux traitements autorisés. |

Les [triggers de cache](../../back/app/share/cache.rs) maintiennent les droits dans la transaction. Consolider les changements par ressource et bénéficiaire avant publication. Un recalcul identique ne déclenche aucune action.

## Liste détaillée

<a id="d1"></a>

## Agenda et Mail

### Calendriers

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Calendrier créé | [`calendar.created`](catalogue-evenements.csv#L2) | Métier |
| Calendrier consulté | [`calendar.viewed`](catalogue-evenements.csv#L3) | Audit facultatif |
| Calendrier modifié | [`calendar.updated`](catalogue-evenements.csv#L4) | Métier |
| Calendrier supprimé | [`calendar.deleted`](catalogue-evenements.csv#L5) | Métier |
| Calendrier activé | [`calendar.enabled`](catalogue-evenements.csv#L6) | Métier |
| Calendrier désactivé | [`calendar.disabled`](catalogue-evenements.csv#L7) | Métier |
| Fréquence de synchronisation modifiée | [`calendar.sync_interval_changed`](catalogue-evenements.csv#L8) | Métier |

### Événements d’agenda

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Événement créé | [`calendar.event.created`](catalogue-evenements.csv#L9) | Métier |
| Fiche consultée | [`calendar.event.viewed`](catalogue-evenements.csv#L10) | Audit facultatif |
| Événement modifié | [`calendar.event.updated`](catalogue-evenements.csv#L11) | Métier |
| Événement supprimé | [`calendar.event.deleted`](catalogue-evenements.csv#L12) | Métier |
| Date ou heure décalée | [`calendar.event.rescheduled`](catalogue-evenements.csv#L13) | Métier |
| Durée modifiée | [`calendar.event.duration_changed`](catalogue-evenements.csv#L14) | Métier |
| Lieu modifié | [`calendar.event.location_changed`](catalogue-evenements.csv#L15) | Métier |
| Récurrence modifiée | [`calendar.event.recurrence_changed`](catalogue-evenements.csv#L16) | Métier |
| Participant ajouté | [`calendar.event.attendee_added`](catalogue-evenements.csv#L17) | Selon capacité |
| Participant retiré | [`calendar.event.attendee_removed`](catalogue-evenements.csv#L18) | Selon capacité |
| Réponse du participant modifiée | [`calendar.event.response_changed`](catalogue-evenements.csv#L19) | Selon capacité |
| Annulation confirmée par la source | [`calendar.event.cancelled`](catalogue-evenements.csv#L20) | Selon capacité |

### Occurrences

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Exception à la série créée | [`calendar.occurrence.exception_created`](catalogue-evenements.csv#L21) | Métier |
| Occurrence déplacée | [`calendar.occurrence.rescheduled`](catalogue-evenements.csv#L22) | Métier |
| Occurrence exclue | [`calendar.occurrence.excluded`](catalogue-evenements.csv#L23) | Métier |
| Délai avant début atteint | [`calendar.occurrence.before_start`](catalogue-evenements.csv#L24) | Échéance |
| Début prévu atteint | [`calendar.occurrence.started`](catalogue-evenements.csv#L25) | Échéance |
| Fin prévue atteinte | [`calendar.occurrence.ended`](catalogue-evenements.csv#L26) | Échéance |
| Délai après fin atteint | [`calendar.occurrence.after_end`](catalogue-evenements.csv#L27) | Échéance |
| Rappel arrivé à échéance | [`calendar.occurrence.reminder_due`](catalogue-evenements.csv#L28) | Échéance |

### Disponibilité de l’agenda

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Créneau libre de durée suffisante ouvert ou libéré par un déplacement ou une annulation | [`calendar.slot_available`](catalogue-evenements.csv#L29) | Extension |
| Créneau libre terminé ou occupé par une nouvelle réservation | [`calendar.slot_closed`](catalogue-evenements.csv#L30) | Extension |

### Actions d’agenda

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Action associée | [`calendar.action.created`](catalogue-evenements.csv#L31) | Métier |
| Règle modifiée | [`calendar.action.updated`](catalogue-evenements.csv#L32) | Métier |
| Action retirée | [`calendar.action.deleted`](catalogue-evenements.csv#L33) | Métier |
| Exécution programmée | [`calendar.action.scheduled`](catalogue-evenements.csv#L34) | Métier |
| Exécution en attente de soumission | [`calendar.action.due`](catalogue-evenements.csv#L35) | Métier |
| Exécution transmise | [`calendar.action.submitted`](catalogue-evenements.csv#L36) | Métier |
| Occurrence ignorée | [`calendar.action.skipped`](catalogue-evenements.csv#L37) | Métier |
| Exécution annulée | [`calendar.action.cancelled`](catalogue-evenements.csv#L38) | Métier |
| Soumission en erreur | [`calendar.action.failed`](catalogue-evenements.csv#L39) | Métier |
| Relance demandée | [`calendar.action.relaunched`](catalogue-evenements.csv#L40) | Métier |

### Synchronisation Agenda

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Synchronisation commencée | [`calendar.sync.started`](catalogue-evenements.csv#L41) | Métier |
| Synchronisation réussie | [`calendar.sync.succeeded`](catalogue-evenements.csv#L42) | Métier |
| Synchronisation échouée | [`calendar.sync.failed`](catalogue-evenements.csv#L43) | Métier |
| Conflit distant détecté | [`calendar.sync.conflict_detected`](catalogue-evenements.csv#L44) | Métier |
| Conflit résolu | [`calendar.sync.conflict_resolved`](catalogue-evenements.csv#L45) | Métier |

### Mail entrant

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Réception journalisée une fois par message et compte | [`mail.inbound.received`](catalogue-evenements.csv#L46) | Métier |
| Réception en attente de validation | [`mail.inbound.approval_requested`](catalogue-evenements.csv#L47) | Métier |
| Message bloqué | [`mail.inbound.blocked`](catalogue-evenements.csv#L48) | Métier |
| Réception refusée | [`mail.inbound.rejected`](catalogue-evenements.csv#L49) | Métier |
| Traitement entrant échoué | [`mail.inbound.failed`](catalogue-evenements.csv#L50) | Métier |

### Mail autorisé

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Traitement du mail autorisé | [`mail.inbound.authorized`](catalogue-evenements.csv#L51) | Métier |
| Mail admis dans le flux de travail | [`mail.inbound.admitted`](catalogue-evenements.csv#L52) | Métier |
| Pièce jointe autorisée disponible | [`mail.inbound.attachment_available`](catalogue-evenements.csv#L53) | Métier |

### Boîte mail

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Mail ouvert | [`mail.message.viewed`](catalogue-evenements.csv#L54) | Audit facultatif |
| Indicateur lu ou non lu modifié | [`mail.message.read_changed`](catalogue-evenements.csv#L55) | Selon capacité |
| Marqueur modifié | [`mail.message.flag_changed`](catalogue-evenements.csv#L56) | Selon capacité |
| Message déplacé | [`mail.message.moved`](catalogue-evenements.csv#L57) | Selon capacité |
| Suppression confirmée | [`mail.message.deleted`](catalogue-evenements.csv#L58) | Selon capacité |
| Message restauré | [`mail.message.restored`](catalogue-evenements.csv#L59) | Selon capacité |

### Mail sortant

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Envoi demandé | [`mail.outbound.requested`](catalogue-evenements.csv#L60) | Métier |
| Validation demandée | [`mail.outbound.approval_requested`](catalogue-evenements.csv#L61) | Métier |
| Envoi autorisé | [`mail.outbound.approved`](catalogue-evenements.csv#L62) | Métier |
| Envoi refusé | [`mail.outbound.rejected`](catalogue-evenements.csv#L63) | Métier |
| Envoi réservé par un worker | [`mail.outbound.claimed`](catalogue-evenements.csv#L64) | Technique |
| Soumission SMTP commencée | [`mail.outbound.submitting`](catalogue-evenements.csv#L65) | Métier |
| Envoi accepté par le serveur SMTP | [`mail.outbound.sent`](catalogue-evenements.csv#L66) | Métier |
| Certains destinataires refusés | [`mail.outbound.partially_accepted`](catalogue-evenements.csv#L67) | Métier |
| Résultat de soumission inconnu | [`mail.outbound.uncertain`](catalogue-evenements.csv#L68) | Métier |
| Échec confirmé | [`mail.outbound.failed`](catalogue-evenements.csv#L69) | Métier |
| Retour de non-remise reçu | [`mail.outbound.bounced`](catalogue-evenements.csv#L70) | Selon capacité |
| Livraison finale confirmée | [`mail.outbound.delivered`](catalogue-evenements.csv#L71) | Selon capacité |

### Surveillance Mail

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Test du compte terminé | [`mail.account.test_completed`](catalogue-evenements.csv#L72) | Technique |
| Lecture de la boîte échouée | [`mail.account.sync_failed`](catalogue-evenements.csv#L73) | Technique |
| Reprise de la lecture | [`mail.account.sync_resumed`](catalogue-evenements.csv#L74) | Technique |

<a id="d2"></a>

## Projets, tâches et objectifs

### Projets

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Projet créé | [`project.created`](catalogue-evenements.csv#L75) | Métier |
| Projet ouvert | [`project.viewed`](catalogue-evenements.csv#L76) | Audit facultatif |
| Projet modifié | [`project.updated`](catalogue-evenements.csv#L77) | Métier |
| Projet supprimé | [`project.deleted`](catalogue-evenements.csv#L78) | Métier |
| Projet courant sélectionné | [`project.selected`](catalogue-evenements.csv#L79) | Audit facultatif |

### Tâches de projet

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Tâche créée | [`project.task.created`](catalogue-evenements.csv#L80) | Métier |
| Détail de tâche consulté | [`project.task.viewed`](catalogue-evenements.csv#L81) | Audit facultatif |
| Tâche modifiée | [`project.task.updated`](catalogue-evenements.csv#L82) | Métier |
| Tâche archivée | [`project.task.archived`](catalogue-evenements.csv#L83) | Métier |
| Tâche désarchivée | [`project.task.unarchived`](catalogue-evenements.csv#L84) | Métier |
| Suppression individuelle si une commande dédiée est ajoutée | [`project.task.deleted`](catalogue-evenements.csv#L85) | Extension |
| Responsabilité transférée | [`project.task.owner_changed`](catalogue-evenements.csv#L86) | Métier |
| Tâche déplacée dans l’arbre | [`project.task.parent_changed`](catalogue-evenements.csv#L87) | Métier |
| Projet de rattachement modifié | [`project.task.project_changed`](catalogue-evenements.csv#L88) | Métier |
| Transition d’état validée | [`project.task.status_changed`](catalogue-evenements.csv#L89) | Métier |
| Avancement modifié | [`project.task.progress_changed`](catalogue-evenements.csv#L90) | Métier |
| Entrée dans un état terminé | [`project.task.completed`](catalogue-evenements.csv#L91) | Métier |
| Sortie d’un état terminé | [`project.task.reopened`](catalogue-evenements.csv#L92) | Métier |
| Échéance modifiée | [`project.task.due_date_changed`](catalogue-evenements.csv#L93) | Selon capacité |
| Échéance atteinte si renseignée | [`project.task.due`](catalogue-evenements.csv#L94) | Échéance |
| Tâche encore ouverte après échéance | [`project.task.overdue`](catalogue-evenements.csv#L95) | Échéance |

### Activité des tâches

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Commentaire publié | [`project.task.comment_added`](catalogue-evenements.csv#L96) | Métier |
| Temps saisi | [`project.task.time_logged`](catalogue-evenements.csv#L97) | Métier |
| Pièce ajoutée directement ou via un commentaire | [`project.task.attachment_added`](catalogue-evenements.csv#L98) | Métier |
| Pièce détachée | [`project.task.attachment_removed`](catalogue-evenements.csv#L99) | Métier |
| Pièce renommée | [`project.task.attachment_renamed`](catalogue-evenements.csv#L100) | Métier |
| Dépendance ou relation ajoutée | [`project.task.relation_added`](catalogue-evenements.csv#L101) | Métier |
| Relation retirée | [`project.task.relation_removed`](catalogue-evenements.csv#L102) | Métier |
| Sujet associé | [`project.task.topic_added`](catalogue-evenements.csv#L103) | Métier |
| Sujet dissocié | [`project.task.topic_removed`](catalogue-evenements.csv#L104) | Métier |
| Travail rattaché | [`project.task.work_linked`](catalogue-evenements.csv#L105) | Métier |
| Travail détaché | [`project.task.work_unlinked`](catalogue-evenements.csv#L106) | Selon capacité |

### Paramétrage des tâches

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Valeur créée | [`project.config.created`](catalogue-evenements.csv#L107) | Métier |
| Valeur modifiée | [`project.config.updated`](catalogue-evenements.csv#L108) | Métier |
| Valeur retirée | [`project.config.deleted`](catalogue-evenements.csv#L109) | Selon capacité |
| Ordre modifié | [`project.config.reordered`](catalogue-evenements.csv#L110) | Métier |

### Objectifs

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Objectif créé | [`goal.created`](catalogue-evenements.csv#L111) | Métier |
| Objectif consulté | [`goal.viewed`](catalogue-evenements.csv#L112) | Audit facultatif |
| Objectif modifié | [`goal.updated`](catalogue-evenements.csv#L113) | Métier |
| Objectif supprimé | [`goal.deleted`](catalogue-evenements.csv#L114) | Métier |
| Objectif mis en pause | [`goal.paused`](catalogue-evenements.csv#L115) | Métier |
| Objectif repris | [`goal.resumed`](catalogue-evenements.csv#L116) | Métier |
| Objectif déclaré accompli | [`goal.completed`](catalogue-evenements.csv#L117) | Métier |
| Référent modifié | [`goal.referrer_changed`](catalogue-evenements.csv#L118) | Métier |
| Cadence modifiée | [`goal.cadence_changed`](catalogue-evenements.csv#L119) | Métier |
| Lancement immédiat demandé | [`goal.run_requested`](catalogue-evenements.csv#L120) | Métier |
| Occurrence planifiée arrivée à échéance | [`goal.occurrence_due`](catalogue-evenements.csv#L121) | Échéance |

### Cycles d’objectif

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Cycle planifié | [`goal.cycle.scheduled`](catalogue-evenements.csv#L122) | Métier |
| Nouveau cycle effectivement créé en état RUNNING | [`goal.cycle.started`](catalogue-evenements.csv#L123) | Métier |
| Cycle existant remis en état RUNNING | [`goal.cycle.resumed`](catalogue-evenements.csv#L124) | Métier |
| Travail du cycle admis | [`goal.cycle.work_admitted`](catalogue-evenements.csv#L125) | Métier |
| Exécution Process du cycle démarrée | [`goal.cycle.process_started`](catalogue-evenements.csv#L126) | Métier |
| Délai de poursuite écoulé | [`goal.cycle.delay_elapsed`](catalogue-evenements.csv#L127) | Échéance |
| Cycle source déclencheur terminé | [`goal.cycle.dependency_met`](catalogue-evenements.csv#L128) | Métier |

### Décisions de cycle

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Exécution support terminée | [`goal.cycle.execution_finished`](catalogue-evenements.csv#L129) | Métier |
| Évaluation du cycle commencée | [`goal.cycle.judging`](catalogue-evenements.csv#L130) | Métier |
| Évaluation échouée | [`goal.cycle.judgement_failed`](catalogue-evenements.csv#L131) | Métier |
| Verdict enregistré | [`goal.cycle.decided`](catalogue-evenements.csv#L132) | Métier |
| Poursuite décidée | [`goal.cycle.continued`](catalogue-evenements.csv#L133) | Métier |
| Arrêt décidé | [`goal.cycle.stopped`](catalogue-evenements.csv#L134) | Métier |
| Cycle en erreur | [`goal.cycle.failed`](catalogue-evenements.csv#L135) | Métier |
| Rétrospective disponible | [`goal.cycle.retrospective_ready`](catalogue-evenements.csv#L136) | Métier |

### Catégories d’objectifs

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Catégorie créée | [`goal.category.created`](catalogue-evenements.csv#L137) | Métier |
| Catégorie modifiée | [`goal.category.updated`](catalogue-evenements.csv#L138) | Métier |
| Catégorie supprimée | [`goal.category.deleted`](catalogue-evenements.csv#L139) | Métier |

### Travaux des agents

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Travail enregistré | [`work.created`](catalogue-evenements.csv#L140) | Métier |
| Travail consulté | [`work.viewed`](catalogue-evenements.csv#L141) | Audit facultatif |
| Travail modifié | [`work.updated`](catalogue-evenements.csv#L142) | Métier |
| Amendement soumis | [`work.amended`](catalogue-evenements.csv#L143) | Métier |
| Travail en pause | [`work.paused`](catalogue-evenements.csv#L144) | Métier |
| Travail repris | [`work.resumed`](catalogue-evenements.csv#L145) | Métier |
| Annulation demandée | [`work.cancel_requested`](catalogue-evenements.csv#L146) | Métier |
| Annulation confirmée | [`work.cancelled`](catalogue-evenements.csv#L147) | Métier |
| Budget modifié | [`work.budget_changed`](catalogue-evenements.csv#L148) | Métier |
| Travail retiré | [`work.deleted`](catalogue-evenements.csv#L149) | Métier |

### Exécution des travaux

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Travail programmé | [`work.scheduled`](catalogue-evenements.csv#L150) | Métier |
| Travail arrivé à échéance | [`work.due`](catalogue-evenements.csv#L151) | Échéance |
| Mise en file | [`work.queued`](catalogue-evenements.csv#L152) | Métier |
| Exécution démarrée | [`work.started`](catalogue-evenements.csv#L153) | Métier |
| Plan disponible | [`work.plan_ready`](catalogue-evenements.csv#L154) | Métier |
| Étape de progression enregistrée | [`work.milestone`](catalogue-evenements.csv#L155) | Métier |
| Travail délégué | [`work.delegated`](catalogue-evenements.csv#L156) | Métier |
| Attente ouverte | [`work.waiting`](catalogue-evenements.csv#L157) | Métier |
| Réponse reçue | [`work.answer_received`](catalogue-evenements.csv#L158) | Métier |
| Nouvelle tentative prévue | [`work.retry_scheduled`](catalogue-evenements.csv#L159) | Métier |
| Bail expiré | [`work.lease_expired`](catalogue-evenements.csv#L160) | Technique |
| Travail repris après interruption | [`work.recovered`](catalogue-evenements.csv#L161) | Métier |
| Travail réussi | [`work.succeeded`](catalogue-evenements.csv#L162) | Métier |
| Travail échoué | [`work.failed`](catalogue-evenements.csv#L163) | Métier |
| Délai dépassé | [`work.timed_out`](catalogue-evenements.csv#L164) | Métier |
| Budget atteint | [`work.budget_exhausted`](catalogue-evenements.csv#L165) | Métier |
| Résultat disponible | [`work.result_available`](catalogue-evenements.csv#L166) | Métier |

### Objectifs et relations

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Objectif en erreur | [`goal.failed`](catalogue-evenements.csv#L167) | Métier |
| Fenêtre d’exécution ouverte | [`goal.window_opened`](catalogue-evenements.csv#L168) | Échéance |
| Fenêtre refermée | [`goal.window_closed`](catalogue-evenements.csv#L169) | Échéance |
| Occurrence ignorée | [`goal.occurrence_skipped`](catalogue-evenements.csv#L170) | Métier |
| Occurrence annulée | [`goal.occurrence_cancelled`](catalogue-evenements.csv#L171) | Métier |
| Occurrence rattachée à un cycle | [`goal.occurrence_linked`](catalogue-evenements.csv#L172) | Métier |

### Tâches et notes

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Titre modifié | [`project.task.title_changed`](catalogue-evenements.csv#L173) | Métier |
| Description modifiée | [`project.task.description_changed`](catalogue-evenements.csv#L174) | Métier |
| Type de tâche modifié | [`project.task.tracker_changed`](catalogue-evenements.csv#L175) | Métier |
| Catégorie modifiée | [`project.task.category_changed`](catalogue-evenements.csv#L176) | Métier |
| Priorité modifiée | [`project.task.priority_changed`](catalogue-evenements.csv#L177) | Selon capacité |
| Commentaire modifié | [`project.task.comment_edited`](catalogue-evenements.csv#L178) | Selon capacité |
| Commentaire supprimé | [`project.task.comment_removed`](catalogue-evenements.csv#L179) | Selon capacité |

### Travaux en attente

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Arrêt forcé effectué | [`work.forced_termination`](catalogue-evenements.csv#L180) | Métier |
| Attente prolongée | [`work.waiting_too_long`](catalogue-evenements.csv#L181) | Échéance |
| Seuil de budget anticipé atteint | [`work.budget_warning`](catalogue-evenements.csv#L182) | Échéance |

<a id="d3"></a>

## Agents, Skills et services

### Agents

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Agent créé | [`agent.created`](catalogue-evenements.csv#L183) | Métier |
| Fiche agent consultée | [`agent.viewed`](catalogue-evenements.csv#L184) | Audit facultatif |
| Agent modifié | [`agent.updated`](catalogue-evenements.csv#L185) | Métier |
| Agent supprimé logiquement via DELETE | [`agent.archived`](catalogue-evenements.csv#L186) | Métier |
| Purge physique si un cycle de purge est instauré | [`agent.purged`](catalogue-evenements.csv#L187) | Extension |
| Profil de modèle modifié | [`agent.profile_changed`](catalogue-evenements.csv#L188) | Métier |
| Mission ou personnalité modifiée | [`agent.instructions_changed`](catalogue-evenements.csv#L189) | Métier |
| Mode d’exécution changé | [`agent.driver_changed`](catalogue-evenements.csv#L190) | Métier |

### Gestion des agents

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Responsable transféré | [`agent.manager_changed`](catalogue-evenements.csv#L191) | Métier |
| Portrait modifié | [`agent.avatar_changed`](catalogue-evenements.csv#L192) | Métier |
| Portrait retiré | [`agent.avatar_removed`](catalogue-evenements.csv#L193) | Métier |
| Génération du portrait terminée | [`agent.avatar_generated`](catalogue-evenements.csv#L194) | Métier |
| Agent ajouté à une équipe | [`agent.team_joined`](catalogue-evenements.csv#L195) | Métier |
| Agent retiré d’une équipe | [`agent.team_left`](catalogue-evenements.csv#L196) | Métier |
| Autorisation de dialogue modifiée | [`agent.dialogue_changed`](catalogue-evenements.csv#L197) | Métier |

### Skills

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Skill créé | [`skill.created`](catalogue-evenements.csv#L198) | Métier |
| Fiche du Skill consultée | [`skill.viewed`](catalogue-evenements.csv#L199) | Audit facultatif |
| Contenu du Skill lu | [`skill.content_read`](catalogue-evenements.csv#L200) | Audit facultatif |
| Skill modifié | [`skill.updated`](catalogue-evenements.csv#L201) | Métier |
| Skill supprimé | [`skill.deleted`](catalogue-evenements.csv#L202) | Métier |
| Paquet importé | [`skill.imported`](catalogue-evenements.csv#L203) | Métier |
| Archive téléchargée | [`skill.downloaded`](catalogue-evenements.csv#L204) | Audit facultatif |
| Skill activé | [`skill.enabled`](catalogue-evenements.csv#L205) | Métier |
| Skill désactivé | [`skill.disabled`](catalogue-evenements.csv#L206) | Métier |
| Catégorie modifiée | [`skill.category_changed`](catalogue-evenements.csv#L207) | Métier |
| Nouvelle analyse du catalogue terminée | [`skill.rescan_completed`](catalogue-evenements.csv#L208) | Technique |

### Contenu et droits des Skills

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Fichier auxiliaire créé | [`skill.file_created`](catalogue-evenements.csv#L209) | Métier |
| Fichier auxiliaire consulté | [`skill.file_read`](catalogue-evenements.csv#L210) | Audit facultatif |
| Fichier auxiliaire modifié | [`skill.file_updated`](catalogue-evenements.csv#L211) | Métier |
| Fichier auxiliaire supprimé | [`skill.file_deleted`](catalogue-evenements.csv#L212) | Métier |
| Fichier renommé ou déplacé | [`skill.file_moved`](catalogue-evenements.csv#L213) | Métier |
| Propriété attribuée | [`skill.ownership_assigned`](catalogue-evenements.csv#L214) | Métier |
| Propriété libérée | [`skill.ownership_released`](catalogue-evenements.csv#L215) | Métier |
| Propriété transférée | [`skill.ownership_transferred`](catalogue-evenements.csv#L216) | Métier |
| Autorisation globale ou individuelle modifiée | [`skill.permission_changed`](catalogue-evenements.csv#L217) | Métier |
| Proposition d’apprentissage créée | [`skill.learning_proposed`](catalogue-evenements.csv#L218) | Selon capacité |

### Catégories de Skills

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Catégorie créée | [`skill.category.created`](catalogue-evenements.csv#L219) | Métier |
| Catégorie renommée | [`skill.category.updated`](catalogue-evenements.csv#L220) | Métier |
| Catégorie supprimée | [`skill.category.deleted`](catalogue-evenements.csv#L221) | Métier |
| Accès d’un agent modifié | [`skill.category.permission_changed`](catalogue-evenements.csv#L222) | Métier |

### Services

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Service créé | [`service.created`](catalogue-evenements.csv#L223) | Métier |
| Détail consulté | [`service.viewed`](catalogue-evenements.csv#L224) | Audit facultatif |
| Définition modifiée | [`service.updated`](catalogue-evenements.csv#L225) | Métier |
| Service supprimé | [`service.deleted`](catalogue-evenements.csv#L226) | Métier |
| Service importé | [`service.imported`](catalogue-evenements.csv#L227) | Métier |
| Service exporté | [`service.exported`](catalogue-evenements.csv#L228) | Audit facultatif |
| Service activé | [`service.enabled`](catalogue-evenements.csv#L229) | Métier |
| Service désactivé | [`service.disabled`](catalogue-evenements.csv#L230) | Métier |
| Paramètres globaux modifiés | [`service.global_parameters_changed`](catalogue-evenements.csv#L231) | Métier |
| Catalogue actualisé | [`service.catalogue_refreshed`](catalogue-evenements.csv#L232) | Métier |
| Outils découverts | [`service.tools_discovered`](catalogue-evenements.csv#L233) | Métier |
| Génération de Skill demandée | [`service.skill_requested`](catalogue-evenements.csv#L234) | Métier |

### Connexions des services

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Connexion créée | [`connection.created`](catalogue-evenements.csv#L235) | Métier |
| Détail de connexion consulté | [`connection.viewed`](catalogue-evenements.csv#L236) | Audit facultatif |
| Connexion modifiée | [`connection.updated`](catalogue-evenements.csv#L237) | Métier |
| Connexion supprimée | [`connection.deleted`](catalogue-evenements.csv#L238) | Métier |
| Connexion activée | [`connection.enabled`](catalogue-evenements.csv#L239) | Métier |
| Connexion désactivée | [`connection.disabled`](catalogue-evenements.csv#L240) | Métier |
| Paramètre ajouté ou modifié sans exposer la valeur | [`connection.parameter_set`](catalogue-evenements.csv#L241) | Métier |
| Paramètre retiré | [`connection.parameter_removed`](catalogue-evenements.csv#L242) | Métier |
| Lot de paramètres mis à jour | [`connection.parameters_updated`](catalogue-evenements.csv#L243) | Métier |
| Connexion intégrée synchronisée | [`connection.integrated_synced`](catalogue-evenements.csv#L244) | Métier |

### Droits et capacités

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Périmètre de gestion modifié | [`connection.scope_changed`](catalogue-evenements.csv#L245) | Métier |
| Portée de délégation des travaux modifiée | [`connection.delegation_changed`](catalogue-evenements.csv#L246) | Métier |
| Droit local sur une fonction modifié | [`connection.function_policy_changed`](catalogue-evenements.csv#L247) | Métier |
| Héritage global modifié | [`connection.inheritance_changed`](catalogue-evenements.csv#L248) | Métier |
| Capacités effectives modifiées | [`connection.capabilities_changed`](catalogue-evenements.csv#L249) | Métier |
| Outils actualisés | [`connection.tools_refreshed`](catalogue-evenements.csv#L250) | Métier |
| Réponse vocale automatique modifiée | [`connection.auto_answer_changed`](catalogue-evenements.csv#L251) | Métier |

### Authentification et santé

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Autorisation OAuth initiée | [`connection.oauth_started`](catalogue-evenements.csv#L252) | Métier |
| Autorisation obtenue | [`connection.oauth_authorized`](catalogue-evenements.csv#L253) | Métier |
| Autorisation échouée | [`connection.oauth_failed`](catalogue-evenements.csv#L254) | Métier |
| Autorisation retirée | [`connection.oauth_revoked`](catalogue-evenements.csv#L255) | Métier |
| Expiration proche si connue | [`connection.credentials_expiring`](catalogue-evenements.csv#L256) | Échéance |
| Renouvellement réussi | [`connection.token_refreshed`](catalogue-evenements.csv#L257) | Technique |
| Test réussi | [`connection.test_passed`](catalogue-evenements.csv#L258) | Technique |
| Test échoué | [`connection.test_failed`](catalogue-evenements.csv#L259) | Technique |
| Indisponibilité détectée | [`connection.unavailable`](catalogue-evenements.csv#L260) | Technique |
| Connexion rétablie | [`connection.recovered`](catalogue-evenements.csv#L261) | Technique |

### Autorisations d’action

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Approbation demandée | [`service.action.requested`](catalogue-evenements.csv#L262) | Métier |
| Approbation donnée | [`service.action.approved`](catalogue-evenements.csv#L263) | Métier |
| Approbation refusée | [`service.action.rejected`](catalogue-evenements.csv#L264) | Métier |
| Demande annulée | [`service.action.cancelled`](catalogue-evenements.csv#L265) | Métier |
| Demande expirée | [`service.action.expired`](catalogue-evenements.csv#L266) | Échéance |
| Contexte invalidé | [`service.action.invalidated`](catalogue-evenements.csv#L267) | Métier |
| Exécution engagée | [`service.action.started`](catalogue-evenements.csv#L268) | Métier |
| Effet confirmé | [`service.action.completed`](catalogue-evenements.csv#L269) | Métier |
| Exécution échouée | [`service.action.failed`](catalogue-evenements.csv#L270) | Métier |
| Effet incertain à réconcilier | [`service.action.uncertain`](catalogue-evenements.csv#L271) | Métier |

### Titres des agents

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Titre créé | [`agent.title.created`](catalogue-evenements.csv#L272) | Métier |
| Titre modifié | [`agent.title.updated`](catalogue-evenements.csv#L273) | Métier |
| Titre retiré | [`agent.title.deleted`](catalogue-evenements.csv#L274) | Métier |

### Apprentissage de Skills

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Jugement d’apprentissage enregistré | [`skill.learning.judged`](catalogue-evenements.csv#L275) | Métier |
| Apprentissage appliqué | [`skill.learning.applied`](catalogue-evenements.csv#L276) | Selon capacité |

<a id="d4"></a>

## Dream et disponibilité

### Disponibilité du scheduler

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Passage de bloqué à disponible ou premier constat au démarrage | [`dream.slot_available`](catalogue-evenements.csv#L277) | Métier |
| Créneau refermé avant réservation | [`dream.slot_closed`](catalogue-evenements.csv#L278) | Métier |
| Réactivation du scheduler | [`dream.enabled`](catalogue-evenements.csv#L279) | Métier |
| Dernier travail bloquant terminé | [`dream.work_cleared`](catalogue-evenements.csv#L280) | Métier |
| Dernier appel vocal bloquant terminé | [`dream.voice_cleared`](catalogue-evenements.csv#L281) | Métier |
| Dernier bail bloquant libéré | [`dream.capacity_released`](catalogue-evenements.csv#L282) | Métier |

### Sélection

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Un nouveau sujet devient éligible | [`dream.candidate_ready`](catalogue-evenements.csv#L283) | Métier |
| Exécution manuelle demandée | [`dream.manual_requested`](catalogue-evenements.csv#L284) | Métier |
| Délai de reprise atteint | [`dream.retry_due`](catalogue-evenements.csv#L285) | Échéance |
| Ouverture d’une plage horaire si configurée | [`dream.window_opened`](catalogue-evenements.csv#L286) | Échéance |

### Surveillance

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Scheduler désactivé | [`dream.disabled`](catalogue-evenements.csv#L287) | Métier |
| Créneau bloqué par la voix | [`dream.blocked_by_voice`](catalogue-evenements.csv#L288) | Métier |
| Créneau bloqué par un travail | [`dream.blocked_by_work`](catalogue-evenements.csv#L289) | Métier |
| File éligible devenue vide | [`dream.idle`](catalogue-evenements.csv#L290) | Technique |
| Attente maximale franchie | [`dream.backlog_overdue`](catalogue-evenements.csv#L291) | Échéance |
| Échec de sélection | [`dream.selection_failed`](catalogue-evenements.csv#L292) | Technique |

### Exécution Dream

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Réservation confirmée | [`dream.run.claimed`](catalogue-evenements.csv#L293) | Métier |
| Traitement commencé | [`dream.run.started`](catalogue-evenements.csv#L294) | Métier |
| Résultat intermédiaire préparé | [`dream.run.prepared`](catalogue-evenements.csv#L295) | Métier |
| Résultat appliqué | [`dream.run.applied`](catalogue-evenements.csv#L296) | Métier |
| Traitement terminé avec succès | [`dream.run.succeeded`](catalogue-evenements.csv#L297) | Métier |
| Reprise planifiée | [`dream.run.retry_scheduled`](catalogue-evenements.csv#L298) | Métier |
| Bail arrivé à expiration | [`dream.run.lease_expired`](catalogue-evenements.csv#L299) | Technique |
| Réservation reprise | [`dream.run.recovered`](catalogue-evenements.csv#L300) | Métier |
| Échec définitif | [`dream.run.failed`](catalogue-evenements.csv#L301) | Métier |
| Sujet obsolète ou devenu inaccessible | [`dream.run.skipped`](catalogue-evenements.csv#L302) | Selon capacité |

### Résultats Dream

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Résultat à examiner disponible | [`dream.finding.created`](catalogue-evenements.csv#L303) | Métier |
| Proposition acceptée | [`dream.finding.accepted`](catalogue-evenements.csv#L304) | Métier |
| Proposition rejetée | [`dream.finding.rejected`](catalogue-evenements.csv#L305) | Métier |
| Résultats rapprochés | [`dream.finding.merged`](catalogue-evenements.csv#L306) | Selon capacité |

<a id="d5"></a>

## Documents, fichiers et partage

### Documents Texte et Données

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Document créé | [`document.created`](catalogue-evenements.csv#L307) | Métier |
| Document ouvert | [`document.viewed`](catalogue-evenements.csv#L308) | Audit facultatif |
| Document modifié une fois par commande | [`document.updated`](catalogue-evenements.csv#L309) | Métier |
| Nouvelle révision de contenu | [`document.content_revised`](catalogue-evenements.csv#L310) | Métier |
| Métadonnées modifiées | [`document.metadata_changed`](catalogue-evenements.csv#L311) | Métier |
| Titre modifié | [`document.renamed`](catalogue-evenements.csv#L312) | Métier |
| Suppression logique confirmée | [`document.deleted`](catalogue-evenements.csv#L313) | Métier |
| Document supprimé remis en service | [`document.restored`](catalogue-evenements.csv#L314) | Selon capacité |
| Ancienne révision rétablie | [`document.revision_restored`](catalogue-evenements.csv#L315) | Métier |
| Droit d’édition du support modifié | [`document.read_only_changed`](catalogue-evenements.csv#L316) | Métier |
| Période de validité modifiée | [`document.validity_changed`](catalogue-evenements.csv#L317) | Métier |
| Début de validité atteint | [`document.became_valid`](catalogue-evenements.csv#L318) | Échéance |
| Fin de validité atteinte | [`document.expired`](catalogue-evenements.csv#L319) | Échéance |

### Import, révisions et export

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Import unitaire terminé | [`document.imported`](catalogue-evenements.csv#L320) | Métier |
| Import d’archive terminé | [`document.archive_imported`](catalogue-evenements.csv#L321) | Métier |
| Import échoué | [`document.import_failed`](catalogue-evenements.csv#L322) | Métier |
| Révision consultée | [`document.revision_read`](catalogue-evenements.csv#L323) | Audit facultatif |
| Données interrogées | [`document.data_queried`](catalogue-evenements.csv#L324) | Audit facultatif |
| PDF exporté | [`document.pdf_exported`](catalogue-evenements.csv#L325) | Audit facultatif |
| Document et dépendances exportés | [`document.bundle_exported`](catalogue-evenements.csv#L326) | Audit facultatif |

### Classement et relations

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Propriété transférée | [`document.owner_changed`](catalogue-evenements.csv#L327) | Métier |
| Dossier logique modifié | [`document.folder_changed`](catalogue-evenements.csv#L328) | Métier |
| Parent modifié | [`document.parent_changed`](catalogue-evenements.csv#L329) | Métier |
| Classement ajouté | [`document.tag_added`](catalogue-evenements.csv#L330) | Métier |
| Classement retiré | [`document.tag_removed`](catalogue-evenements.csv#L331) | Métier |
| Mots-clés modifiés | [`document.keywords_changed`](catalogue-evenements.csv#L332) | Métier |
| Sujet rattaché ou remplacé | [`document.topic_changed`](catalogue-evenements.csv#L333) | Métier |
| Sujet retiré | [`document.topic_removed`](catalogue-evenements.csv#L334) | Métier |
| Référence créée | [`document.reference_added`](catalogue-evenements.csv#L335) | Métier |
| Référence retirée | [`document.reference_removed`](catalogue-evenements.csv#L336) | Métier |
| Icône modifiée | [`document.icon_changed`](catalogue-evenements.csv#L337) | Métier |
| Position modifiée | [`document.order_changed`](catalogue-evenements.csv#L338) | Métier |

### Contenus associés

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Fichier joint | [`document.attachment_added`](catalogue-evenements.csv#L339) | Métier |
| Fichier détaché | [`document.attachment_removed`](catalogue-evenements.csv#L340) | Métier |
| Image intégrée | [`document.image_imported`](catalogue-evenements.csv#L341) | Métier |
| Données associées | [`document.data_linked`](catalogue-evenements.csv#L342) | Métier |
| Données dissociées | [`document.data_unlinked`](catalogue-evenements.csv#L343) | Métier |
| Processus associé | [`document.process_linked`](catalogue-evenements.csv#L344) | Métier |
| Processus dissocié | [`document.process_unlinked`](catalogue-evenements.csv#L345) | Métier |
| Accès de l’application documentaire accordé | [`document.app_permission_granted`](catalogue-evenements.csv#L346) | Métier |
| Accès de l’application retiré | [`document.app_permission_revoked`](catalogue-evenements.csv#L347) | Métier |

### Résumés et aperçus

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Régénération demandée | [`document.summary_requested`](catalogue-evenements.csv#L348) | Métier |
| Résumé devenu obsolète | [`document.summary_outdated`](catalogue-evenements.csv#L349) | Métier |
| Résumé publié | [`document.summary_updated`](catalogue-evenements.csv#L350) | Métier |
| Production du résumé en erreur | [`document.summary_failed`](catalogue-evenements.csv#L351) | Métier |
| Miniature prête | [`document.thumbnail_ready`](catalogue-evenements.csv#L352) | Technique |
| Aperçu de lien prêt | [`document.link_preview_ready`](catalogue-evenements.csv#L353) | Technique |

### Dossiers de documents

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Dossier créé | [`folder.created`](catalogue-evenements.csv#L354) | Métier |
| Dossier ouvert | [`folder.viewed`](catalogue-evenements.csv#L355) | Audit facultatif |
| Dossier modifié | [`folder.updated`](catalogue-evenements.csv#L356) | Métier |
| Dossier supprimé | [`folder.deleted`](catalogue-evenements.csv#L357) | Métier |
| Dossier renommé | [`folder.renamed`](catalogue-evenements.csv#L358) | Métier |
| Dossier déplacé | [`folder.moved`](catalogue-evenements.csv#L359) | Métier |
| Ordre modifié | [`folder.reordered`](catalogue-evenements.csv#L360) | Métier |
| Icône modifiée | [`folder.icon_changed`](catalogue-evenements.csv#L361) | Métier |

### Sujets

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Sujet créé | [`topic.created`](catalogue-evenements.csv#L362) | Métier |
| Sujet consulté | [`topic.viewed`](catalogue-evenements.csv#L363) | Audit facultatif |
| Sujet modifié | [`topic.updated`](catalogue-evenements.csv#L364) | Métier |
| Sujet retiré | [`topic.deleted`](catalogue-evenements.csv#L365) | Métier |
| Sujet fusionné | [`topic.merged`](catalogue-evenements.csv#L366) | Selon capacité |
| Ressource classée | [`topic.item_added`](catalogue-evenements.csv#L367) | Métier |
| Ressource déclassée | [`topic.item_removed`](catalogue-evenements.csv#L368) | Métier |

### Fichiers gérés

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Premier dépôt durable | [`file.created`](catalogue-evenements.csv#L369) | Métier |
| Aperçu consulté | [`file.viewed`](catalogue-evenements.csv#L370) | Audit facultatif |
| Téléchargement autorisé servi | [`file.downloaded`](catalogue-evenements.csv#L371) | Audit facultatif |
| Contenu remplacé par une nouvelle version | [`file.content_replaced`](catalogue-evenements.csv#L372) | Métier |
| Métadonnées modifiées | [`file.metadata_changed`](catalogue-evenements.csv#L373) | Métier |
| Fichier renommé | [`file.renamed`](catalogue-evenements.csv#L374) | Métier |
| Fichier déplacé | [`file.moved`](catalogue-evenements.csv#L375) | Métier |
| Copie confirmée | [`file.copied`](catalogue-evenements.csv#L376) | Métier |
| Dernière référence logique retirée | [`file.deleted`](catalogue-evenements.csv#L377) | Métier |
| Fichier restauré | [`file.restored`](catalogue-evenements.csv#L378) | Selon capacité |
| Octets physiquement purgés | [`file.purged`](catalogue-evenements.csv#L379) | Métier |

### Fournisseurs externes

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Première observation fiable | [`file.observed`](catalogue-evenements.csv#L380) | Métier |
| Nouvelle version observée | [`file.external_change_confirmed`](catalogue-evenements.csv#L381) | Métier |
| Déplacement confirmé | [`file.external_move_confirmed`](catalogue-evenements.csv#L382) | Selon capacité |
| Suppression distante confirmée | [`file.external_deletion_confirmed`](catalogue-evenements.csv#L383) | Selon capacité |
| Observation incomplète | [`file.observation_failed`](catalogue-evenements.csv#L384) | Technique |
| Source inaccessible | [`file.source_unreachable`](catalogue-evenements.csv#L385) | Technique |
| Source de nouveau joignable | [`file.source_recovered`](catalogue-evenements.csv#L386) | Technique |

### Liens de pièces jointes

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Nouveau lien validé | [`attachment.linked`](catalogue-evenements.csv#L387) | Métier |
| Lien supprimé | [`attachment.unlinked`](catalogue-evenements.csv#L388) | Métier |
| Fichier de référence remplacé | [`attachment.replaced`](catalogue-evenements.csv#L389) | Selon capacité |

### Recherche et dérivés

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Indexation commencée | [`file.index.started`](catalogue-evenements.csv#L390) | Technique |
| Indexation terminée | [`file.index.completed`](catalogue-evenements.csv#L391) | Technique |
| Indexation échouée | [`file.index.failed`](catalogue-evenements.csv#L392) | Technique |
| Indexation annulée | [`file.index.cancelled`](catalogue-evenements.csv#L393) | Technique |
| Index devenu obsolète | [`file.index.stale`](catalogue-evenements.csv#L394) | Technique |
| Dérivé disponible | [`file.index.derivative_ready`](catalogue-evenements.csv#L395) | Technique |

### Attributions explicites

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Nouveau destinataire explicite | [`share.granted`](catalogue-evenements.csv#L396) | Métier |
| Droit explicite modifié | [`share.changed`](catalogue-evenements.csv#L397) | Métier |
| Attribution retirée | [`share.revoked`](catalogue-evenements.csv#L398) | Métier |
| Visibilité ou héritage modifié | [`share.policy_changed`](catalogue-evenements.csv#L399) | Métier |

### Propriété

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Transfert de propriété confirmé | [`resource.owner_changed`](catalogue-evenements.csv#L400) | Métier |

### Accès effectifs

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Premier accès effectif | [`access.gained`](catalogue-evenements.csv#L401) | Métier |
| Niveau effectif modifié | [`access.changed`](catalogue-evenements.csv#L402) | Métier |
| Dernier accès effectif perdu | [`access.lost`](catalogue-evenements.csv#L403) | Métier |

### Accès effectifs aux fichiers

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Premier chemin de lecture autorisé | [`file.access_gained`](catalogue-evenements.csv#L404) | Métier |
| Chemins ou portée de lecture modifiés | [`file.access_changed`](catalogue-evenements.csv#L405) | Métier |
| Dernier chemin de lecture perdu | [`file.access_lost`](catalogue-evenements.csv#L406) | Métier |

### Répertoires de fichiers

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Répertoire créé | [`file.folder.created`](catalogue-evenements.csv#L407) | Selon capacité |
| Contenu consulté | [`file.folder.listed`](catalogue-evenements.csv#L408) | Audit facultatif |
| Répertoire renommé | [`file.folder.renamed`](catalogue-evenements.csv#L409) | Selon capacité |
| Répertoire déplacé | [`file.folder.moved`](catalogue-evenements.csv#L410) | Selon capacité |
| Répertoire supprimé | [`file.folder.deleted`](catalogue-evenements.csv#L411) | Selon capacité |

### Données structurées

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Élément ajouté si le différentiel est connu | [`document.data.entry_added`](catalogue-evenements.csv#L412) | Selon capacité |
| Élément modifié si identifiable | [`document.data.entry_changed`](catalogue-evenements.csv#L413) | Selon capacité |
| Élément retiré si identifiable | [`document.data.entry_removed`](catalogue-evenements.csv#L414) | Selon capacité |
| Structure des données modifiée | [`document.data.schema_changed`](catalogue-evenements.csv#L415) | Selon capacité |

<a id="d6"></a>

## Conversations, messagerie et voix

### Conversations Chat, y compris intégrées

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Conversation créée | [`chat.room.created`](catalogue-evenements.csv#L416) | Métier |
| Conversation ouverte | [`chat.room.viewed`](catalogue-evenements.csv#L417) | Audit facultatif |
| Paramètres modifiés | [`chat.room.updated`](catalogue-evenements.csv#L418) | Métier |
| Conversation renommée | [`chat.room.renamed`](catalogue-evenements.csv#L419) | Métier |
| Conversation archivée | [`chat.room.archived`](catalogue-evenements.csv#L420) | Métier |
| Conversation désarchivée | [`chat.room.unarchived`](catalogue-evenements.csv#L421) | Selon capacité |
| Conversation supprimée | [`chat.room.deleted`](catalogue-evenements.csv#L422) | Selon capacité |
| Branche créée | [`chat.room.forked`](catalogue-evenements.csv#L423) | Métier |
| Conversation liée à une ressource | [`chat.room.linked`](catalogue-evenements.csv#L424) | Métier |
| Conversation dissociée | [`chat.room.unlinked`](catalogue-evenements.csv#L425) | Selon capacité |
| Participant ajouté | [`chat.room.participant_added`](catalogue-evenements.csv#L426) | Métier |
| Participant retiré | [`chat.room.participant_removed`](catalogue-evenements.csv#L427) | Métier |
| Notifications coupées | [`chat.room.muted`](catalogue-evenements.csv#L428) | Métier |
| Notifications réactivées | [`chat.room.unmuted`](catalogue-evenements.csv#L429) | Métier |

### Messages entrants

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Message entrant unique journalisé | [`message.received`](catalogue-evenements.csv#L430) | Métier |
| Message admis pour traitement | [`message.admitted`](catalogue-evenements.csv#L431) | Métier |
| Message refusé | [`message.rejected`](catalogue-evenements.csv#L432) | Métier |
| Rediffusion détectée | [`message.duplicate_ignored`](catalogue-evenements.csv#L433) | Technique |
| Mention détectée | [`message.mentioned`](catalogue-evenements.csv#L434) | Selon capacité |
| Pièce jointe entrante disponible | [`message.attachment_received`](catalogue-evenements.csv#L435) | Métier |
| Réponse à un message identifiée | [`message.reply_received`](catalogue-evenements.csv#L436) | Selon capacité |

### Messages sortants

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Envoi demandé | [`message.send_requested`](catalogue-evenements.csv#L437) | Métier |
| Message mis en attente | [`message.queued`](catalogue-evenements.csv#L438) | Métier |
| Envoi confirmé par le transport ou publication interne | [`message.sent`](catalogue-evenements.csv#L439) | Métier |
| Livraison au destinataire attestée | [`message.delivered`](catalogue-evenements.csv#L440) | Selon capacité |
| Lecture individuelle confirmée | [`message.read`](catalogue-evenements.csv#L441) | Selon capacité |
| Échec d’envoi confirmé | [`message.send_failed`](catalogue-evenements.csv#L442) | Métier |
| Envoi au résultat incertain | [`message.send_uncertain`](catalogue-evenements.csv#L443) | Métier |
| Pièce transmise | [`message.attachment_sent`](catalogue-evenements.csv#L444) | Selon capacité |

### Vie du message

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Message consulté | [`message.viewed`](catalogue-evenements.csv#L445) | Audit facultatif |
| Modification confirmée | [`message.edited`](catalogue-evenements.csv#L446) | Selon capacité |
| Retrait confirmé | [`message.deleted`](catalogue-evenements.csv#L447) | Selon capacité |
| Réaction ajoutée | [`message.reaction_added`](catalogue-evenements.csv#L448) | Selon capacité |
| Réaction retirée | [`message.reaction_removed`](catalogue-evenements.csv#L449) | Selon capacité |
| Sujet du message modifié | [`message.topic_changed`](catalogue-evenements.csv#L450) | Métier |
| Marqueur de lecture avancé | [`message.read_marker_advanced`](catalogue-evenements.csv#L451) | Métier |

### Brouillons Chat

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Brouillon enregistré | [`chat.draft.saved`](catalogue-evenements.csv#L452) | Technique |
| Brouillon effacé | [`chat.draft.cleared`](catalogue-evenements.csv#L453) | Technique |
| Fichier en attente ajouté | [`chat.draft.file_added`](catalogue-evenements.csv#L454) | Technique |
| Fichier en attente retiré | [`chat.draft.file_removed`](catalogue-evenements.csv#L455) | Technique |

### Tours de conversation

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Tour admis | [`conversation.round.admitted`](catalogue-evenements.csv#L456) | Métier |
| Exécution commencée | [`conversation.round.started`](catalogue-evenements.csv#L457) | Métier |
| Outil sollicité | [`conversation.round.tool_requested`](catalogue-evenements.csv#L458) | Métier |
| Résultat d’outil disponible | [`conversation.round.tool_completed`](catalogue-evenements.csv#L459) | Métier |
| Attente ouverte | [`conversation.round.waiting`](catalogue-evenements.csv#L460) | Métier |
| Tour repris | [`conversation.round.resumed`](catalogue-evenements.csv#L461) | Métier |
| Arrêt demandé | [`conversation.round.cancel_requested`](catalogue-evenements.csv#L462) | Métier |
| Tour annulé | [`conversation.round.cancelled`](catalogue-evenements.csv#L463) | Métier |
| Tour interrompu | [`conversation.round.interrupted`](catalogue-evenements.csv#L464) | Métier |
| Tour terminé avec succès | [`conversation.round.succeeded`](catalogue-evenements.csv#L465) | Métier |
| Tour en erreur | [`conversation.round.failed`](catalogue-evenements.csv#L466) | Métier |

### Choix et présentations

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Choix ou question présenté | [`chat.interaction.requested`](catalogue-evenements.csv#L467) | Métier |
| Réponse acceptée | [`chat.interaction.answered`](catalogue-evenements.csv#L468) | Métier |
| Demande expirée | [`chat.interaction.expired`](catalogue-evenements.csv#L469) | Échéance |
| Document présenté | [`chat.interaction.document_shown`](catalogue-evenements.csv#L470) | Métier |
| Dépôt présenté | [`chat.interaction.repository_shown`](catalogue-evenements.csv#L471) | Métier |
| Capture sollicitée | [`chat.interaction.screen_requested`](catalogue-evenements.csv#L472) | Métier |
| Capture autorisée | [`chat.interaction.screen_accepted`](catalogue-evenements.csv#L473) | Métier |
| Capture refusée | [`chat.interaction.screen_refused`](catalogue-evenements.csv#L474) | Métier |

### Chat Deep

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Soumission enregistrée | [`chat.deep.submitted`](catalogue-evenements.csv#L475) | Métier |
| Exécution commencée | [`chat.deep.started`](catalogue-evenements.csv#L476) | Métier |
| Session dérivée | [`chat.deep.forked`](catalogue-evenements.csv#L477) | Métier |
| Arrêt demandé | [`chat.deep.stop_requested`](catalogue-evenements.csv#L478) | Métier |
| Arrêt confirmé | [`chat.deep.stopped`](catalogue-evenements.csv#L479) | Métier |
| Résultat disponible | [`chat.deep.completed`](catalogue-evenements.csv#L480) | Métier |
| Exécution échouée | [`chat.deep.failed`](catalogue-evenements.csv#L481) | Métier |

### Appels et tours vocaux

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Appel reçu | [`voice.incoming`](catalogue-evenements.csv#L482) | Métier |
| Appel émis | [`voice.outgoing`](catalogue-evenements.csv#L483) | Métier |
| Appel accepté | [`voice.answered`](catalogue-evenements.csv#L484) | Métier |
| Appel refusé | [`voice.declined`](catalogue-evenements.csv#L485) | Métier |
| Appel manqué | [`voice.missed`](catalogue-evenements.csv#L486) | Selon capacité |
| Session établie | [`voice.started`](catalogue-evenements.csv#L487) | Métier |
| Tour vocal commencé | [`voice.turn_started`](catalogue-evenements.csv#L488) | Métier |
| Tour vocal terminé | [`voice.turn_finished`](catalogue-evenements.csv#L489) | Métier |
| Transcription prête | [`voice.transcript_ready`](catalogue-evenements.csv#L490) | Métier |
| Session interrompue | [`voice.interrupted`](catalogue-evenements.csv#L491) | Métier |
| Appel terminé | [`voice.ended`](catalogue-evenements.csv#L492) | Métier |
| Appel échoué | [`voice.failed`](catalogue-evenements.csv#L493) | Métier |
| Historique supprimé | [`voice.history_deleted`](catalogue-evenements.csv#L494) | Métier |

### Notifications Chat

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Abonnement créé | [`chat.push.subscribed`](catalogue-evenements.csv#L495) | Métier |
| Abonnement retiré | [`chat.push.unsubscribed`](catalogue-evenements.csv#L496) | Métier |
| Notification envoyée | [`chat.push.sent`](catalogue-evenements.csv#L497) | Technique |
| Livraison échouée | [`chat.push.failed`](catalogue-evenements.csv#L498) | Technique |
| Abonnement invalide | [`chat.push.expired`](catalogue-evenements.csv#L499) | Technique |

### Canaux de messagerie

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Canal activé | [`messenger.channel.enabled`](catalogue-evenements.csv#L500) | Métier |
| Canal désactivé | [`messenger.channel.disabled`](catalogue-evenements.csv#L501) | Métier |
| Écoute connectée | [`messenger.channel.connected`](catalogue-evenements.csv#L502) | Technique |
| Écoute interrompue | [`messenger.channel.disconnected`](catalogue-evenements.csv#L503) | Technique |
| Écoute rétablie | [`messenger.channel.recovered`](catalogue-evenements.csv#L504) | Technique |
| Compte archivé | [`messenger.channel.account_archived`](catalogue-evenements.csv#L505) | Métier |

<a id="d7"></a>

## Processus

### Définitions de processus

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Processus créé | [`process.definition.created`](catalogue-evenements.csv#L506) | Métier |
| Définition consultée | [`process.definition.viewed`](catalogue-evenements.csv#L507) | Audit facultatif |
| Définition modifiée | [`process.definition.updated`](catalogue-evenements.csv#L508) | Métier |
| Nouvelle révision BPMN | [`process.definition.revised`](catalogue-evenements.csv#L509) | Métier |
| Révision restaurée | [`process.definition.revision_restored`](catalogue-evenements.csv#L510) | Métier |
| Processus archivé | [`process.definition.archived`](catalogue-evenements.csv#L511) | Métier |
| Processus désarchivé | [`process.definition.restored`](catalogue-evenements.csv#L512) | Métier |
| Propriété transférée | [`process.definition.owner_changed`](catalogue-evenements.csv#L513) | Métier |
| Suppression confirmée par le moteur | [`process.definition.deleted`](catalogue-evenements.csv#L514) | Selon capacité |

### Préparation et synchronisation

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Validation réussie | [`process.design.validated`](catalogue-evenements.csv#L515) | Métier |
| Définition invalide | [`process.design.validation_failed`](catalogue-evenements.csv#L516) | Métier |
| Simulation terminée | [`process.design.simulated`](catalogue-evenements.csv#L517) | Métier |
| Collaboration liée | [`process.design.collaboration_linked`](catalogue-evenements.csv#L518) | Métier |
| Collaboration retirée | [`process.design.collaboration_unlinked`](catalogue-evenements.csv#L519) | Métier |
| Catalogue externe synchronisé | [`process.design.synced`](catalogue-evenements.csv#L520) | Technique |
| Synchronisation échouée | [`process.design.sync_failed`](catalogue-evenements.csv#L521) | Technique |

### Exécutions de processus

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Lancement demandé | [`process.run.requested`](catalogue-evenements.csv#L522) | Métier |
| Exécution planifiée | [`process.run.scheduled`](catalogue-evenements.csv#L523) | Métier |
| Heure de lancement atteinte | [`process.run.due`](catalogue-evenements.csv#L524) | Échéance |
| Instance démarrée | [`process.run.started`](catalogue-evenements.csv#L525) | Métier |
| Instance consultée | [`process.run.viewed`](catalogue-evenements.csv#L526) | Audit facultatif |
| Instance suspendue | [`process.run.paused`](catalogue-evenements.csv#L527) | Métier |
| Instance reprise | [`process.run.resumed`](catalogue-evenements.csv#L528) | Métier |
| Attente enregistrée | [`process.run.waiting`](catalogue-evenements.csv#L529) | Métier |
| Relance demandée | [`process.run.retry_requested`](catalogue-evenements.csv#L530) | Métier |
| Nouvelle tentative lancée | [`process.run.retried`](catalogue-evenements.csv#L531) | Métier |
| Annulation demandée | [`process.run.cancel_requested`](catalogue-evenements.csv#L532) | Métier |
| Instance annulée | [`process.run.cancelled`](catalogue-evenements.csv#L533) | Métier |
| Instance terminée avec succès | [`process.run.completed`](catalogue-evenements.csv#L534) | Métier |
| Instance terminée en erreur | [`process.run.failed`](catalogue-evenements.csv#L535) | Métier |
| Délai dépassé | [`process.run.timed_out`](catalogue-evenements.csv#L536) | Métier |
| Historique retiré | [`process.run.deleted`](catalogue-evenements.csv#L537) | Métier |

### Étapes BPMN

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Nœud atteint | [`process.node.entered`](catalogue-evenements.csv#L538) | Métier |
| Activité commencée | [`process.node.started`](catalogue-evenements.csv#L539) | Métier |
| Branche choisie | [`process.node.decision_made`](catalogue-evenements.csv#L540) | Métier |
| Sous-processus lancé | [`process.node.child_started`](catalogue-evenements.csv#L541) | Métier |
| Sous-processus terminé | [`process.node.child_completed`](catalogue-evenements.csv#L542) | Métier |
| Étape achevée | [`process.node.completed`](catalogue-evenements.csv#L543) | Métier |
| Étape en erreur | [`process.node.failed`](catalogue-evenements.csv#L544) | Métier |
| Étape relancée | [`process.node.retried`](catalogue-evenements.csv#L545) | Métier |
| Étape ignorée | [`process.node.skipped`](catalogue-evenements.csv#L546) | Selon capacité |

### Attentes et messages BPMN

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Attente armée | [`process.wait.opened`](catalogue-evenements.csv#L547) | Métier |
| Intervention humaine requise | [`process.wait.human_requested`](catalogue-evenements.csv#L548) | Métier |
| Réponse humaine reçue | [`process.wait.human_answered`](catalogue-evenements.csv#L549) | Métier |
| Message BPMN envoyé | [`process.wait.message_sent`](catalogue-evenements.csv#L550) | Métier |
| Message corrélé accepté | [`process.wait.message_received`](catalogue-evenements.csv#L551) | Métier |
| Signal accepté | [`process.wait.signal_received`](catalogue-evenements.csv#L552) | Métier |
| Minuterie échue | [`process.wait.timer_elapsed`](catalogue-evenements.csv#L553) | Échéance |
| Attente résolue | [`process.wait.resolved`](catalogue-evenements.csv#L554) | Métier |
| Attente abandonnée | [`process.wait.cancelled`](catalogue-evenements.csv#L555) | Métier |

### Données d’exécution

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Entrée associée | [`process.data.input_bound`](catalogue-evenements.csv#L556) | Métier |
| Variable modifiée sans sa valeur | [`process.data.variable_changed`](catalogue-evenements.csv#L557) | Métier |
| Fichier d’exécution ajouté | [`process.data.file_added`](catalogue-evenements.csv#L558) | Métier |
| Sortie disponible | [`process.data.output_ready`](catalogue-evenements.csv#L559) | Métier |
| Résultat exporté | [`process.data.exported`](catalogue-evenements.csv#L560) | Audit facultatif |

### Moteurs externes

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Soumission externe effectuée | [`process.external.submitted`](catalogue-evenements.csv#L561) | Métier |
| Retour authentifié et dédupliqué | [`process.external.callback_received`](catalogue-evenements.csv#L562) | Métier |
| État distant confirmé | [`process.external.status_changed`](catalogue-evenements.csv#L563) | Métier |
| Résultat distant indéterminé | [`process.external.uncertain`](catalogue-evenements.csv#L564) | Métier |
| Échec d’actualisation | [`process.external.refresh_failed`](catalogue-evenements.csv#L565) | Technique |

<a id="d8"></a>

## Personnes, sécurité et administration

### Utilisateurs

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Compte créé | [`user.created`](catalogue-evenements.csv#L566) | Métier |
| Fiche consultée | [`user.viewed`](catalogue-evenements.csv#L567) | Audit facultatif |
| Compte modifié | [`user.updated`](catalogue-evenements.csv#L568) | Métier |
| Compte activé | [`user.activated`](catalogue-evenements.csv#L569) | Métier |
| Compte désactivé | [`user.deactivated`](catalogue-evenements.csv#L570) | Métier |
| Compte retiré | [`user.deleted`](catalogue-evenements.csv#L571) | Selon capacité |
| Avatar modifié | [`user.avatar_changed`](catalogue-evenements.csv#L572) | Métier |
| Avatar retiré | [`user.avatar_removed`](catalogue-evenements.csv#L573) | Métier |
| Préférences personnelles modifiées | [`user.preferences_changed`](catalogue-evenements.csv#L574) | Métier |

### Invitations

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Invitation créée | [`invitation.created`](catalogue-evenements.csv#L575) | Métier |
| Invitation envoyée | [`invitation.sent`](catalogue-evenements.csv#L576) | Métier |
| Invitation acceptée | [`invitation.accepted`](catalogue-evenements.csv#L577) | Métier |
| Invitation révoquée | [`invitation.revoked`](catalogue-evenements.csv#L578) | Selon capacité |
| Invitation expirée | [`invitation.expired`](catalogue-evenements.csv#L579) | Échéance |

### Authentification

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Connexion réussie | [`session.opened`](catalogue-evenements.csv#L580) | Métier |
| Authentification échouée | [`session.login_failed`](catalogue-evenements.csv#L581) | Technique |
| Déconnexion | [`session.closed`](catalogue-evenements.csv#L582) | Métier |
| Session révoquée | [`session.revoked`](catalogue-evenements.csv#L583) | Métier |
| Session expirée | [`session.expired`](catalogue-evenements.csv#L584) | Échéance |
| Mot de passe modifié | [`session.password_changed`](catalogue-evenements.csv#L585) | Métier |
| Réinitialisation demandée | [`session.reset_requested`](catalogue-evenements.csv#L586) | Métier |
| Second facteur activé | [`session.mfa_enabled`](catalogue-evenements.csv#L587) | Métier |
| Second facteur désactivé | [`session.mfa_disabled`](catalogue-evenements.csv#L588) | Métier |
| Jeton créé | [`session.token_created`](catalogue-evenements.csv#L589) | Métier |
| Jeton révoqué | [`session.token_revoked`](catalogue-evenements.csv#L590) | Métier |

### Rôles et privilèges

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Rôle créé | [`role.created`](catalogue-evenements.csv#L591) | Métier |
| Rôle consulté | [`role.viewed`](catalogue-evenements.csv#L592) | Audit facultatif |
| Rôle modifié | [`role.updated`](catalogue-evenements.csv#L593) | Métier |
| Rôle retiré | [`role.deleted`](catalogue-evenements.csv#L594) | Métier |
| Rôle affecté | [`role.assigned`](catalogue-evenements.csv#L595) | Métier |
| Affectation retirée | [`role.unassigned`](catalogue-evenements.csv#L596) | Métier |
| Rôle par défaut changé | [`role.default_changed`](catalogue-evenements.csv#L597) | Métier |
| Privilèges modifiés | [`role.privileges_changed`](catalogue-evenements.csv#L598) | Métier |

### Équipes

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Équipe créée | [`team.created`](catalogue-evenements.csv#L599) | Métier |
| Équipe consultée | [`team.viewed`](catalogue-evenements.csv#L600) | Audit facultatif |
| Équipe modifiée | [`team.updated`](catalogue-evenements.csv#L601) | Métier |
| Équipe retirée | [`team.archived`](catalogue-evenements.csv#L602) | Métier |
| Équipe restaurée | [`team.restored`](catalogue-evenements.csv#L603) | Selon capacité |
| Utilisateur ajouté | [`team.user_joined`](catalogue-evenements.csv#L604) | Métier |
| Utilisateur retiré | [`team.user_left`](catalogue-evenements.csv#L605) | Métier |

### Contacts

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Contact créé | [`contact.created`](catalogue-evenements.csv#L606) | Métier |
| Fiche consultée | [`contact.viewed`](catalogue-evenements.csv#L607) | Audit facultatif |
| Contact modifié | [`contact.updated`](catalogue-evenements.csv#L608) | Métier |
| Contact oublié ou supprimé | [`contact.forgotten`](catalogue-evenements.csv#L609) | Métier |
| Contacts fusionnés | [`contact.merged`](catalogue-evenements.csv#L610) | Métier |
| Identité associée | [`contact.identity_linked`](catalogue-evenements.csv#L611) | Métier |
| Identité retirée | [`contact.identity_unlinked`](catalogue-evenements.csv#L612) | Métier |
| Coordonnées modifiées | [`contact.coordinates_changed`](catalogue-evenements.csv#L613) | Métier |

### Découverte de contacts

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Découverte lancée | [`contact.discovery.started`](catalogue-evenements.csv#L614) | Métier |
| Correspondance détectée | [`contact.discovery.match_found`](catalogue-evenements.csv#L615) | Métier |
| Découverte terminée | [`contact.discovery.completed`](catalogue-evenements.csv#L616) | Métier |
| Découverte échouée | [`contact.discovery.failed`](catalogue-evenements.csv#L617) | Métier |

### Paramètres d’instance

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Paramètre modifié | [`settings.updated`](catalogue-evenements.csv#L618) | Métier |
| Valeur par défaut rétablie | [`settings.reset`](catalogue-evenements.csv#L619) | Selon capacité |
| Configuration des notifications modifiée | [`settings.push_changed`](catalogue-evenements.csv#L620) | Métier |

### Administration technique

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Convergence démarrée | [`platform.convergence_started`](catalogue-evenements.csv#L621) | Technique |
| Schéma convergé | [`platform.converged`](catalogue-evenements.csv#L622) | Technique |
| Convergence échouée | [`platform.convergence_failed`](catalogue-evenements.csv#L623) | Technique |
| Sauvegarde achevée | [`platform.backup_completed`](catalogue-evenements.csv#L624) | Technique |
| Sauvegarde échouée | [`platform.backup_failed`](catalogue-evenements.csv#L625) | Technique |
| Restauration achevée | [`platform.restore_completed`](catalogue-evenements.csv#L626) | Technique |
| Service dégradé | [`platform.health_degraded`](catalogue-evenements.csv#L627) | Technique |
| Service rétabli | [`platform.health_restored`](catalogue-evenements.csv#L628) | Technique |

### Incidents

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Incident signalé | [`incident.created`](catalogue-evenements.csv#L629) | Métier |
| Nouvelle occurrence regroupée | [`incident.repeated`](catalogue-evenements.csv#L630) | Métier |
| Incident consulté | [`incident.viewed`](catalogue-evenements.csv#L631) | Audit facultatif |
| Résolution confirmée | [`incident.resolved`](catalogue-evenements.csv#L632) | Selon capacité |
| Traces expirées nettoyées | [`incident.purged`](catalogue-evenements.csv#L633) | Technique |

<a id="d9"></a>

## Mémoire, IA et contenus

### Mémoires privées

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Mémoire créée | [`memory.item.created`](catalogue-evenements.csv#L634) | Métier |
| Mémoire consultée | [`memory.item.viewed`](catalogue-evenements.csv#L635) | Audit facultatif |
| Mémoire modifiée | [`memory.item.updated`](catalogue-evenements.csv#L636) | Métier |
| Révision enregistrée | [`memory.item.revised`](catalogue-evenements.csv#L637) | Métier |
| Mémoire oubliée | [`memory.item.forgotten`](catalogue-evenements.csv#L638) | Métier |
| Validité expirée | [`memory.item.expired`](catalogue-evenements.csv#L639) | Échéance |
| Élément utilisé lors d’un rappel | [`memory.item.recalled`](catalogue-evenements.csv#L640) | Audit facultatif |

### Liens et rapprochements

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Lien ajouté | [`memory.graph.linked`](catalogue-evenements.csv#L641) | Métier |
| Lien supprimé | [`memory.graph.unlinked`](catalogue-evenements.csv#L642) | Métier |
| Doublon détecté | [`memory.graph.duplicate_detected`](catalogue-evenements.csv#L643) | Métier |
| Proposition produite | [`memory.graph.finding_created`](catalogue-evenements.csv#L644) | Métier |
| Proposition appliquée | [`memory.graph.finding_applied`](catalogue-evenements.csv#L645) | Métier |
| Proposition écartée | [`memory.graph.finding_dismissed`](catalogue-evenements.csv#L646) | Métier |
| Liens réconciliés | [`memory.graph.reconciled`](catalogue-evenements.csv#L647) | Technique |

### Fournisseurs et modèles

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Fournisseur ajouté | [`llm.provider.created`](catalogue-evenements.csv#L648) | Métier |
| Fiche consultée | [`llm.provider.viewed`](catalogue-evenements.csv#L649) | Audit facultatif |
| Fournisseur modifié | [`llm.provider.updated`](catalogue-evenements.csv#L650) | Métier |
| Fournisseur retiré | [`llm.provider.removed`](catalogue-evenements.csv#L651) | Métier |
| Fournisseur activé | [`llm.provider.enabled`](catalogue-evenements.csv#L652) | Métier |
| Fournisseur désactivé | [`llm.provider.disabled`](catalogue-evenements.csv#L653) | Métier |
| Catalogue synchronisé | [`llm.provider.catalogue_updated`](catalogue-evenements.csv#L654) | Métier |
| Modèle découvert | [`llm.provider.model_added`](catalogue-evenements.csv#L655) | Métier |
| Modèle indisponible | [`llm.provider.model_removed`](catalogue-evenements.csv#L656) | Métier |
| Tarif modifié | [`llm.provider.price_changed`](catalogue-evenements.csv#L657) | Métier |
| Profil créé | [`llm.provider.profile_created`](catalogue-evenements.csv#L658) | Métier |
| Profil modifié | [`llm.provider.profile_updated`](catalogue-evenements.csv#L659) | Métier |
| Profil retiré | [`llm.provider.profile_removed`](catalogue-evenements.csv#L660) | Métier |

### Inférences et appels physiques

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Inférence admise | [`llm.inference.queued`](catalogue-evenements.csv#L661) | Métier |
| Inférence lancée | [`llm.inference.started`](catalogue-evenements.csv#L662) | Métier |
| Appel fournisseur commencé | [`llm.inference.call_started`](catalogue-evenements.csv#L663) | Métier |
| Première réponse reçue | [`llm.inference.first_output`](catalogue-evenements.csv#L664) | Technique |
| Appel fournisseur terminé | [`llm.inference.call_finished`](catalogue-evenements.csv#L665) | Métier |
| Nouvelle tentative prévue | [`llm.inference.retry_scheduled`](catalogue-evenements.csv#L666) | Métier |
| Inférence terminée | [`llm.inference.completed`](catalogue-evenements.csv#L667) | Métier |
| Inférence annulée | [`llm.inference.cancelled`](catalogue-evenements.csv#L668) | Métier |
| Inférence échouée | [`llm.inference.failed`](catalogue-evenements.csv#L669) | Métier |
| Capacité fournisseur redevenue disponible | [`llm.inference.capacity_available`](catalogue-evenements.csv#L670) | Technique |
| Limite fournisseur atteinte | [`llm.inference.rate_limited`](catalogue-evenements.csv#L671) | Technique |

### Budgets et crédits

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Budget modifié | [`llm.budget.updated`](catalogue-evenements.csv#L672) | Métier |
| Seuil franchi | [`llm.budget.threshold_reached`](catalogue-evenements.csv#L673) | Métier |
| Crédit épuisé | [`llm.budget.exhausted`](catalogue-evenements.csv#L674) | Métier |
| Crédit demandé | [`llm.budget.requested`](catalogue-evenements.csv#L675) | Métier |
| Crédit accordé | [`llm.budget.granted`](catalogue-evenements.csv#L676) | Métier |
| Crédit refusé | [`llm.budget.denied`](catalogue-evenements.csv#L677) | Métier |
| Période renouvelée | [`llm.budget.renewed`](catalogue-evenements.csv#L678) | Échéance |

### Harnais d’exécution

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Harnais enregistré | [`harness.created`](catalogue-evenements.csv#L679) | Métier |
| Configuration consultée | [`harness.viewed`](catalogue-evenements.csv#L680) | Audit facultatif |
| Configuration modifiée | [`harness.updated`](catalogue-evenements.csv#L681) | Métier |
| Harnais retiré | [`harness.retired`](catalogue-evenements.csv#L682) | Métier |
| Harnais affecté | [`harness.assigned`](catalogue-evenements.csv#L683) | Métier |
| Affectation retirée | [`harness.unassigned`](catalogue-evenements.csv#L684) | Métier |
| Disponibilité modifiée | [`harness.availability_changed`](catalogue-evenements.csv#L685) | Technique |

### Lab et évaluations

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Jeu d’essai créé | [`lab.dataset_created`](catalogue-evenements.csv#L686) | Métier |
| Jeu modifié | [`lab.dataset_updated`](catalogue-evenements.csv#L687) | Métier |
| Version restaurée | [`lab.dataset_restored`](catalogue-evenements.csv#L688) | Métier |
| Jeu supprimé | [`lab.dataset_deleted`](catalogue-evenements.csv#L689) | Métier |
| Cas ajouté | [`lab.case_added`](catalogue-evenements.csv#L690) | Métier |
| Cas modifié | [`lab.case_updated`](catalogue-evenements.csv#L691) | Métier |
| Cas retiré | [`lab.case_removed`](catalogue-evenements.csv#L692) | Métier |
| Campagne lancée | [`lab.campaign_started`](catalogue-evenements.csv#L693) | Métier |
| Essai commencé | [`lab.run_started`](catalogue-evenements.csv#L694) | Métier |
| Essai repris | [`lab.run_resumed`](catalogue-evenements.csv#L695) | Métier |
| Verdict enregistré | [`lab.scored`](catalogue-evenements.csv#L696) | Métier |
| Nouvelle évaluation enregistrée | [`lab.rejudged`](catalogue-evenements.csv#L697) | Métier |
| Campagne terminée | [`lab.completed`](catalogue-evenements.csv#L698) | Métier |
| Campagne annulée | [`lab.cancelled`](catalogue-evenements.csv#L699) | Métier |
| Campagne échouée | [`lab.failed`](catalogue-evenements.csv#L700) | Métier |

### Images, audio et multimédia

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Traitement demandé | [`media.requested`](catalogue-evenements.csv#L701) | Métier |
| Traitement commencé | [`media.started`](catalogue-evenements.csv#L702) | Métier |
| Image produite | [`media.image_generated`](catalogue-evenements.csv#L703) | Métier |
| Audio produit | [`media.audio_generated`](catalogue-evenements.csv#L704) | Métier |
| Transcription disponible | [`media.transcribed`](catalogue-evenements.csv#L705) | Métier |
| Analyse publiée | [`media.analysis_completed`](catalogue-evenements.csv#L706) | Métier |
| Conversion terminée | [`media.converted`](catalogue-evenements.csv#L707) | Métier |
| Traitement annulé | [`media.cancelled`](catalogue-evenements.csv#L708) | Métier |
| Traitement échoué | [`media.failed`](catalogue-evenements.csv#L709) | Métier |

### Documentation

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Sources documentaires modifiées | [`documentation.corpus_changed`](catalogue-evenements.csv#L710) | Technique |
| Index publié | [`documentation.indexed`](catalogue-evenements.csv#L711) | Technique |
| Échec d’indexation | [`documentation.index_failed`](catalogue-evenements.csv#L712) | Technique |
| Recherche effectuée sans conserver la requête | [`documentation.searched`](catalogue-evenements.csv#L713) | Audit facultatif |

<a id="d10"></a>

## Extensions, environnements et intégrations

### Plugins

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Fiche consultée | [`plugin.viewed`](catalogue-evenements.csv#L714) | Audit facultatif |
| Paquet prévisualisé | [`plugin.previewed`](catalogue-evenements.csv#L715) | Métier |
| Version installée | [`plugin.installed`](catalogue-evenements.csv#L716) | Métier |
| Version activée | [`plugin.activated`](catalogue-evenements.csv#L717) | Métier |
| Version désactivée | [`plugin.deactivated`](catalogue-evenements.csv#L718) | Métier |
| Version supprimée | [`plugin.removed`](catalogue-evenements.csv#L719) | Métier |
| Modèle appliqué | [`plugin.template_applied`](catalogue-evenements.csv#L720) | Métier |
| Installation en erreur | [`plugin.installation_failed`](catalogue-evenements.csv#L721) | Métier |

### Outils MCP

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Inventaire d’outils reçu | [`mcp.tools_listed`](catalogue-evenements.csv#L722) | Métier |
| Appel demandé | [`mcp.tool_requested`](catalogue-evenements.csv#L723) | Métier |
| Appel refusé | [`mcp.tool_denied`](catalogue-evenements.csv#L724) | Métier |
| Exécution engagée | [`mcp.tool_started`](catalogue-evenements.csv#L725) | Métier |
| Résultat confirmé | [`mcp.tool_completed`](catalogue-evenements.csv#L726) | Métier |
| Échec confirmé | [`mcp.tool_failed`](catalogue-evenements.csv#L727) | Métier |
| Effet incertain | [`mcp.tool_uncertain`](catalogue-evenements.csv#L728) | Métier |
| Jeton émis | [`mcp.token_issued`](catalogue-evenements.csv#L729) | Métier |
| Jeton révoqué | [`mcp.token_revoked`](catalogue-evenements.csv#L730) | Métier |

### Webhooks transversaux

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Requête authentifiée reçue | [`webhook.received`](catalogue-evenements.csv#L731) | Extension |
| Livraison déjà traitée | [`webhook.deduplicated`](catalogue-evenements.csv#L732) | Extension |
| Requête refusée | [`webhook.rejected`](catalogue-evenements.csv#L733) | Extension |
| Notification sortante confirmée | [`webhook.delivered`](catalogue-evenements.csv#L734) | Extension |
| Notification en échec | [`webhook.delivery_failed`](catalogue-evenements.csv#L735) | Extension |

### Console et SSH

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Environnement provisionné | [`console.provisioned`](catalogue-evenements.csv#L736) | Métier |
| Clé générée sans sa valeur | [`console.key_generated`](catalogue-evenements.csv#L737) | Métier |
| Assistant installé | [`console.helper_installed`](catalogue-evenements.csv#L738) | Métier |
| Éditeur installé | [`console.editor_installed`](catalogue-evenements.csv#L739) | Métier |
| Test de connexion terminé | [`console.test_completed`](catalogue-evenements.csv#L740) | Technique |
| Session ouverte | [`console.session_opened`](catalogue-evenements.csv#L741) | Métier |
| Session fermée | [`console.session_closed`](catalogue-evenements.csv#L742) | Métier |
| Commande terminée sans son contenu | [`console.command_completed`](catalogue-evenements.csv#L743) | Métier |
| Commande échouée | [`console.command_failed`](catalogue-evenements.csv#L744) | Métier |
| Disponibilité de l’exécuteur modifiée | [`console.availability_changed`](catalogue-evenements.csv#L745) | Technique |

### Code et espaces de travail

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Dépôt associé | [`code.repository_bound`](catalogue-evenements.csv#L746) | Métier |
| Copie de travail prête | [`code.checkout_ready`](catalogue-evenements.csv#L747) | Métier |
| Préparation échouée | [`code.checkout_failed`](catalogue-evenements.csv#L748) | Métier |
| Espace créé | [`code.workspace_created`](catalogue-evenements.csv#L749) | Métier |
| Éditeur ouvert | [`code.session_opened`](catalogue-evenements.csv#L750) | Métier |
| Session reprise | [`code.session_resumed`](catalogue-evenements.csv#L751) | Métier |
| Session fermée | [`code.session_closed`](catalogue-evenements.csv#L752) | Métier |
| Espace retiré | [`code.workspace_deleted`](catalogue-evenements.csv#L753) | Métier |

### Navigateur

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Session ouverte | [`browser.opened`](catalogue-evenements.csv#L754) | Technique |
| Session fermée | [`browser.closed`](catalogue-evenements.csv#L755) | Technique |
| Rendu terminé | [`browser.rendered`](catalogue-evenements.csv#L756) | Technique |
| Rendu en erreur | [`browser.failed`](catalogue-evenements.csv#L757) | Technique |

### Tableau de bord

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Tableau de bord consulté | [`dashboard.viewed`](catalogue-evenements.csv#L758) | Audit facultatif |
| Valeur d’indicateur modifiée | [`dashboard.indicator_changed`](catalogue-evenements.csv#L759) | Extension |
| Seuil d’indicateur franchi | [`dashboard.threshold_crossed`](catalogue-evenements.csv#L760) | Extension |

### Prise en main

| Déclencheur | Identifiant proposé | Nature |
|---|---|---|
| Parcours consulté | [`onboarding.viewed`](catalogue-evenements.csv#L761) | Audit facultatif |
| Prérequis satisfait | [`onboarding.step_completed`](catalogue-evenements.csv#L762) | Extension |
| Prérequis perdu | [`onboarding.step_invalidated`](catalogue-evenements.csv#L763) | Extension |
| Tous les prérequis satisfaits | [`onboarding.completed`](catalogue-evenements.csv#L764) | Extension |
