<p align="right"><strong>Français</strong> · <a href="../../../en/architecture/flows/dream.md">English</a></p>

# Flux Dream

`app.dream` exécute les travaux qui peuvent attendre une période d'inactivité. Il ne crée
pas de travail agentique et ne passe jamais par un driver.

## Pilote des événements Fichiers, Projets et Mail

Le registre de règles démarre vide. Le serveur lit les règles en mémoire pour
chaque commande. Après confirmation, `immediate` lance une action locale sans
requête SQL. Les trois priorités `high`, `normal` et `low` passent par la même
sélection autonome Dream. Une transaction inscrit la mutation et chaque action
différée. La suspension de Dream conserve les entrées. Le prochain créneau
éligible permet de réserver une seule action. Une reprise ne relance jamais
les appels directs. Les contrôles d’accès restent synchrones.

Chaque serveur indexe les règles actives par type d’événement à l’installation
d’une révision. La commande consulte cet index local, dans l’ordre de publication.
Les filtres de source et de connexion restent propres à l’événement. Les données
des utilisateurs et leurs habilitations ne sont pas dans ce cache. Le catalogue
de types et d’actions compatibles est calculé une fois par processus.

L’écran de suivi et l’API conservent leurs contrôles de droits. La lecture
administrative vérifie la révision et l’état des instances. Si la copie locale
est à jour, elle réutilise les règles sans les recharger. Une publication
réveille les autres serveurs par notification PostgreSQL. Un contrôle de secours
toutes les dix secondes rattrape une notification perdue. Avant un effet différé,
Dream vérifie dans la transaction de livraison que la règle reste active.

Le champ `slot_available` de `GET /api/dream/events` donne le dernier constat
local du scheduler, ou `null` avant un premier constat ou à l’arrêt.
`dream.slot_available` signale la première disponibilité et le retour au
repos. Un verrou occupé sur une autre instance ne change pas ce constat.
`dream.candidate_ready` signale une admission effective ou une relance
manuelle. `dream.retry_due` signale la réservation d’une action en reprise
automatique après erreur. Ces trois signaux acceptent uniquement l’action
`wake_dream` en `immediate`. Le scheduler contrôle de nouveau le travail et
les appels avant l’effet. Une échéance peut raccourcir son attente à vide
sans supprimer la pause après une opération.

Le changement effectif de `DREAM_ENABLED` par l’API des paramètres émet
`dream.enabled` ou `dream.disabled` depuis `params`. La désactivation conserve
les actions différées, y compris celle éventuellement associée à sa propre
annonce. Seule la réactivation autorise une nouvelle réservation. La même
API signale par `settings.push_changed` une modification du délai ou du contact
Web Push. Aucune valeur de paramètre ne circule. Une écriture équivalente,
un démarrage ou un sondage n’émet aucun de ces trois signaux.

Pour un même projet, Dream peut actualiser le suivi une seule fois après
plusieurs attributions, modifications ou retraits de partage. Un signal couvre
au plus 500 demandes `refresh_dream` éligibles consécutives, à priorité et
version de règles identiques. Chaque demande conserve son reçu. Le motif
`coalesced` indique que le même signal a servi plusieurs demandes. Les reprises
et les notifications personnelles `revalidate_files` restent indépendantes.

Sur les routes HTTP de dépôt pour un agent et de pièces jointes de tâche,
`file.created` confirme la création du fichier. Si PostgreSQL refuse le commit
pour une contrainte d’intégrité, le serveur retire les fichiers qu’il vient de
publier, y compris pour un dépôt multiple. Si la réponse au commit se perd,
il conserve les octets pour protéger une éventuelle écriture validée.

Dans une tâche, `attachment.unlinked` confirme le retrait d’une pièce jointe.
Les autres tâches qui référencent le fichier peuvent continuer à le lire selon
leurs droits. Les sources `project` et `file_share` émettent `file.deleted`
lors de la suppression logique du fichier après retrait de sa dernière
référence. La purge physique peut intervenir plus tard.

### Partage d’un PDF dans un projet

L’attribution du premier accès effectif à un fichier émet `file.access_gained`.
Le retrait du dernier accès émet `file.access_lost`. On peut associer à chacun
`revalidate_files` en `immediate`. Les onglets concernés vérifient alors leurs
droits. Un accès conservé par un autre chemin ne produit aucune fausse perte.

Pour les PDF gérés, une règle `normal` sur `file.access_gained` peut combiner
`classify_pdf` et `summarize_pdf`. La première action propose jusqu’à six
mots-clés sans déplacer le fichier. La seconde sélectionne jusqu’à trois
extraits de 400 caractères avec leur numéro de page. Le traitement est local,
sans appel à un modèle. Un PDF numérisé sans couche texte donne `no_text`.
Une règle `low` indépendante peut préparer une miniature WebP de la première
page avec `thumbnail_pdf`. Suspendre cette règle conserve les autres traitements.

Ces actions concernent les destinataires humains et les fichiers déclarés
`application/pdf` de 64 000 000 octets au maximum, dans la limite du stockage.
Pour simuler ce cas, préciser `recipient_kind: "user"` et
`media_type: "application/pdf"` avec le brouillon. Une fois la règle publiée,
Dream contrôle le rôle par défaut du destinataire, son accès et l’empreinte du
PDF avant de préparer puis d’enregistrer chaque résultat. Une reprise avec
accès révoqué se termine en `skipped` avec le motif `access_lost`.

Avec le droit de télécharger la pièce jointe, appeler
`GET /api/project/{task}/attachments/{file}/insights`. La réponse contient les
résultats disponibles parmi `classification`, `summary` et `thumbnail`. Le
navigateur de fichiers peut réutiliser cette miniature après avoir vérifié
les droits de l’agent. L’historique Dream ne contient aucun extrait du PDF.

Chaque nouveau résultat enregistré peut émettre `file.index.derivative_ready`
de source `file_share`. Deux règles qui classent le même PDF peuvent utiliser le
même résultat. Une lecture du cache ou une transaction annulée ne produit aucun
nouvel événement. Avant une actualisation différée, Dream vérifie à nouveau
le dérivé, l’empreinte et le droit du lecteur. Un remplacement donne
`source_changed` et un retrait de droit donne `access_lost`.

### Admission d’un mail

Sur le serveur Rust, le propriétaire de l’agent peut demander le traitement
d’un reçu déjà autorisé avec `POST /api/mail/inbound/{receipt_id}/admit`.
Les droits `MAIL_EDIT` et `WORK_EDIT` sont nécessaires. Envoyer
`{"paused":true}` pour créer le travail en pause ou `{"paused":false}`
pour le confier à la file habituelle des Travaux. La demande vise la lecture
et le résumé du message sur son compte d’origine. Elle ne demande aucun envoi.
La réponse contient `work_uri`. Deux demandes simultanées obtiennent le même
lien, avec HTTP 201 à la création et 200 à la relecture. Le travail conserve
son état initial lors d’un rejeu de la commande.

La recherche, l’autorisation et la lecture seules ne publient aucun événement.
La confirmation du travail, le reçu et la demande Dream sont enregistrés
ensemble. Pour actualiser le suivi, ajouter au registre une règle de cette
forme en remplaçant `42` par l’identifiant de la connexion Mail choisie.

```json
{"key":"mail.monitor","enabled":true,"event":"mail.inbound.admitted",
 "source":"mail","connection_id":42,"level":"high","actions":["refresh_dream"]}
```

La simulation attend le même champ `connection_id` dans le fait simulé.
Changer le compte de la règle suspend les anciennes demandes. Avant de
signaler une actualisation, Dream vérifie de nouveau le compte, le reçu,
l’autorisation et le travail. La perte d’accès produit `skipped` avec le motif
`access_lost`. Le signal ne contient aucune donnée du mail. Dream ne lit
aucun corps sur IMAP et ne crée aucun travail supplémentaire.

### Observer une commande métier

Le catalogue décrit les sources et les actions disponibles sur ce serveur.
Pour suivre la fin d’une tâche, choisir `project.task.completed` de source
`project`, le niveau `normal` et l’action `refresh_dream`. Commencer en
observation. Passer une sous-tâche à 100 % peut également terminer son parent.
Chaque tâche qui franchit ce seuil compte une fois. Rejouer la commande ou
réenregistrer la même progression ne franchit pas à nouveau le seuil.

Les signaux métier sans contenu acceptent `wake_dream` en direct ou
`refresh_dream` en différé. Cette dernière action actualise le suivi de Dream.
Ces signaux ne transportent ni texte, ni identifiant de compte, ni paramètre
de connexion. Ils ne donnent accès à aucune ressource. Leurs producteurs
couvrent des commandes précises. Une opération d’agent qui s’exécute dans
une transaction plus large requiert son propre raccordement au moment de la
validation finale. Les livraisons de règles ne produisent pas de nouveaux
signaux `dream.run.*`.

Une réservation validée émet `dream.run.claimed`. L’entrée du worker dans
le traitement émet `dream.run.started`, avant la préparation éventuelle.
Un arrêt entre les deux peut laisser une réservation sans démarrage.
Chaque nouveau bail permet de distinguer la tentative suivante. Ni la
réservation ni le démarrage ne prouvent le succès du traitement ou un appel
au fournisseur. Pour les livraisons de ces signaux, `dream_receipt_id`
permet de relire le reçu avec les droits de suivi. Les événements antérieurs
au raccordement, les autres sources et les reçus supprimés n’ont pas de lien.

Pour une action manuelle sur un souvenir, `dream.manual_requested` indique
que Dream a enregistré la demande et son reçu. Ouvrir ce reçu pour connaître
le résultat. La capture d’une miniature peut encore être en cours et une
action admise peut échouer. Un refus avant admission ne crée aucun signal.
Les étapes autonomes `dream.run.claimed` et `dream.run.started` ne concernent
pas ces demandes manuelles.

Dans les commandes HTTP natives, `goal.run_requested` indique une nouvelle
demande de lancement. Le rejeu d’une demande encore en attente ne la déclenche
pas une seconde fois. `goal.resumed`, `goal.paused` et `goal.completed` suivent
les changements d’état. Les changements de cadence et de référent peuvent
accompagner une même modification. Pour les paramètres Projet, enregistrer
de nouveau une valeur identique ne déclenche pas `project.config.updated`.

Pour vérifier une sauvegarde sans changement, observer `topic.updated` avec
la source `topic`. Modifier le titre d’un sujet et enregistrer. Soumettre
ensuite le même titre avec la révision courante. Le compteur augmente une
seule fois. Le même principe s’applique à `memory.item.updated` pour un
souvenir, à `lab.dataset_updated` pour un jeu de données du Lab et à
`process.definition.updated` pour un lien vers un processus externe.
Une tentative refusée pour révision périmée laisse le compteur inchangé.

Sur une définition Process native, modifier seulement le titre ou la
description émet `process.definition.updated`. Modifier le BPMN ou ses sources
émet `process.definition.revised`. Une restauration qui crée une révision
émet aussi `process.definition.revision_restored`. Distinguer cette opération
de `process.definition.restored`, qui sort la définition des archives.
Un transfert effectif de propriété émet `process.definition.owner_changed`.

Pour les rappels Agenda, suivre la source `calendar`. L’admission dans Work
ou Process émet `calendar.action.submitted` dès que le lien est enregistré.
La fin de l’exécution relève de Work ou de Process. L’entrée en erreur
émet `calendar.action.failed` une fois, même si plusieurs tentatives échouent
de suite. Un contexte devenu invalide peut entraîner `calendar.action.cancelled`
et un délai dépassé `calendar.action.skipped`. Une nouvelle relance manuelle
émet `calendar.action.relaunched`. Réutiliser la même clé conserve la relance.

Sur la source `connection`, la mise à jour du compte émet `connection.updated`
si l’agent, le service, l’activation ou les paramètres changent. La modification
d’un paramètre par sa route dédiée émet `connection.parameter_set`. Un lot
modifié émet une seule fois `connection.parameters_updated`, y compris lors
de l’édition du compte. Conserver un secret masqué ou ressaisir le même
secret ne compte pas comme un changement. Les droits locaux sur une fonction
émettent `connection.function_policy_changed`. L’ajout et le retrait d’une
surcharge émettent aussi `connection.inheritance_changed`. La portée de gestion,
la délégation Work et la réponse vocale de Chat ont leurs propres signaux.

Sur la source `services`, une modification de la définition émet
`service.updated`. La saisie, l’imposition ou l’effacement d’une valeur
globale émet `service.global_parameters_changed` si la valeur ou son caractère
imposé change. Les livraisons ne contiennent ni le nom ni la valeur des
paramètres. Conserver le masque d’un secret sans autre modification laisse
les compteurs inchangés.

Sur la source `chat`, les signaux des préférences décrivent le changement
pour un seul membre du salon. `chat.room.renamed` suit le libellé affiché
et `chat.room.updated` l’affichage du dernier message. Les deux peuvent
accompagner une même sauvegarde. La mise en sourdine, l’archivage et leurs
annulations ont chacun leur signal. Le suivi ne révèle ni le libellé choisi
ni l’identité du membre.

Pour les Documents, vérifier le type de lien avant de choisir la règle.

- Un fichier ajouté par la route des pièces jointes émet
  `document.attachment_added`. L’import d’une image collée émet aussi
  `document.image_imported` après relecture des droits et publication du fichier.
- L’ajout et le retrait d’une référence interne produisent un signal par URI
  distincte. Les liens Données et Process ont leurs propres signaux
  `document.data_linked`, `document.data_unlinked`, `document.process_linked`
  et `document.process_unlinked`. Les autres références utilisent
  `document.reference_added` et `document.reference_removed`. Un lien
  n’accorde aucun droit de lecture sur la cible.
- L’autorisation d’une application documentaire et le changement de son niveau
  d’accès émettent `document.app_permission_granted`. Le retrait effectif
  émet `document.app_permission_revoked`.
- Sur les routes de classement par sujet, le passage d’un sujet à un autre
  émet `document.topic_changed` sur la source `document`, ainsi que
  `topic.item_removed` et `topic.item_added` sur la source `topic`. Le retrait sans nouveau
  sujet émet `document.topic_removed` et `topic.item_removed`. Modifier les
  mots-clés dans le même sujet ne change pas cette appartenance.

Un nouveau cycle émet `goal.cycle.started` et `goal.occurrence_linked`
dans la transaction d’admission. Avec Work, cette même transaction émet
`goal.cycle.work_admitted`. Avec Process, le lancement externe peut encore
échouer. Une réservation refusée conserve la demande sans annoncer de départ.
Un verdict produit `goal.cycle.decided` et un seul des deux signaux
`goal.cycle.continued` ou `goal.cycle.stopped` sur les parcours de rapprochement
Work et Process. Une reprise du scheduler ne vaut pas nouveau cycle.

### Publication et suivi des règles

Toutes les routes de l’API événementielle exigent `DREAM_ACCESS` et
`AGENT_MANAGE_ALL`. Le serveur vérifie également `DREAM_CONFIG_ACCESS`
pour le catalogue, la simulation et l’historique, et `DREAM_EDIT` pour
la publication, la suspension, la réactivation et la relance. Un opérateur
qui lit puis modifie une règle dans l’onglet Événements a besoin des quatre droits.

Le catalogue de l’API `GET /api/dream/events` décrit les événements installés,
leurs sources et les actions compatibles dans `types`. Le champ `unavailable`
regroupe par motif les identifiants absents du registre exécutable. Ils ne
peuvent pas entrer dans un brouillon valide. Les règles sont versionnées. La
publication actualise le registre local et prévient les autres instances au
commit via la connexion PostgreSQL du relais temps réel. Elles relisent la
révision de façon asynchrone, y compris si Dream est suspendu. Une reconnexion
ou le contrôle de secours toutes les dix secondes rattrape un signal perdu.
Pour suspendre ou reprendre une règle sans renvoyer les autres, appeler
`POST /api/dream/events/rules/{key}/suspend` ou `/resume` avec la `revision`
lue dans le catalogue. Une révision dépassée donne un conflit HTTP 409.
Redemander l’état courant avec la bonne révision conserve cette révision.
Une suspension gèle les demandes différées de la règle. La reprise conserve
leur identité et leur priorité. L’historique individuel couvre le différé.

La publication et ces deux commandes répondent HTTP 200 quand chaque serveur
enregistré et actif a chargé la révision. Une réponse HTTP 202 indique que
l’écriture est déjà validée. Relire le catalogue avant toute autre commande.
`propagation` indique le nombre d’instances actives et en retard. Son état est
`active` après confirmation, `pending` pendant la diffusion, `superseded` si
une autre révision a pris la suite ou `unknown` si le contrôle a échoué.
Avant activation, laisser DbAdmin installer `dream_event_instances`,
`dream_event_occurrences.resource_hash` et la fonction `project_file_readers`.
Mettre à niveau tous les producteurs. Un ancien binaire ne figure pas dans le décompte.
Chaque inscription expire après 30 secondes sans renouvellement. Par sécurité,
le serveur cesse d’utiliser son registre local après 25 secondes. Jusqu’à la
resynchronisation, les modifications qui doivent confirmer des événements
sont annulées. Les routes du pilote qui utilisent la validation HTTP de Dream
renvoient alors HTTP 503. Le port transactionnel commun remonte une erreur de
stockage au domaine appelant.

Pour évaluer une règle avant activation, publier `enabled: true` et
`observe_only: true`. La réponse du catalogue contient alors `observations`,
avec un compteur par règle et par action. Il compte les décisions après
confirmation de la commande, avant déduplication durable. Les appels directs
identiques d’une règle pour un même destinataire sont regroupés dans la commande.
Les compteurs restent locaux à une instance et repartent de zéro à chaque
publication ou redémarrage. L’observation ne lance rien et ne crée aucune
livraison. Les événements d’accès effectif conservent leurs lectures de contrôle.

`GET /api/dream/events/deliveries` renvoie une page et un bilan `queue` pour
chaque priorité. `ready` indique les actions arrivées à échéance, même si Dream
attend un créneau. `oldest_ready_seconds` mesure leur plus longue attente.
`scheduled`, `suspended`, `running` et `errors` distinguent les échéances
futures, les suspensions, les réservations et les erreurs. Désactiver une règle,
la placer en observation ou retirer une source ou une action gèle les livraisons
concernées. Réactiver une règle compatible conserve leur priorité initiale.
Les décisions observées ne sont jamais rejouées.

<a id="event-operations"></a>

### Reprise et conservation des événements

La [procédure d’administration](../../admin/README.md) décrit le parcours de publication.
Le relevé `direct` mesure localement jusqu’aux 1 024 derniers appels en microsecondes.
La file indique par priorité le volume conservé, les livraisons ayant dépassé une
tentative et les succès des cinq dernières minutes. Surveiller en particulier l’âge
de `low` si les créneaux libres sont rares. Aucune priorité n’est promue automatiquement.

**Alerte d’attente.** Dans la supervision du site, choisir une limite en secondes
pour chaque priorité selon le délai acceptable. Interroger
`GET /api/dream/events/deliveries?page_size=10` avec les droits de lecture du
suivi. Pour chaque niveau de `queue`, signaler le dépassement lorsque `ready`
est positif et que `oldest_ready_seconds` atteint la limite. Lever l’alerte si
l’âge repasse sous la limite ou devient nul au sens JSON (`null`). Une valeur
de zéro seconde représente une demande qui vient d’arriver. Traiter un échec
de lecture comme une indisponibilité du suivi. Surveiller à part `errors`
et `suspended`. Galaris n’envoie aucune alerte externe par défaut.

**Suivi sur plusieurs serveurs.** Le dernier serveur démarré publie l’état
de Dream. Les autres vérifient toutes les deux secondes si le suivi doit être
repris. Après un arrêt déclaré ou dix secondes sans publication, un seul
serveur reprend le suivi et recalcule les compteurs demandés. Un ancien calcul
ne peut plus les modifier. La vue d’ensemble refuse les observations de plus
de quinze secondes. Si une erreur 503 persiste, contrôler les serveurs et
l’accès à la base avant toute relance. La reprise du suivi ne rejoue aucune action.

**Retrouver une livraison.** Dans Dream, ouvrir un reçu puis « Voir les
livraisons du reçu ». Le même détail est accessible depuis une règle,
une occurrence ou une branche des statistiques. La liste présente la
priorité, la révision, le filtre et les actions d’origine, même après une
nouvelle publication. Un ancien reçu sans configuration identifiable est
signalé. Fermer le détail ramène au contexte précédent. Dans l’onglet
Événements, « Livraisons en erreur » retrouve aussi les échecs anciens.
Une relance exige le droit de modification et ne concerne que l’action
confirmée. Dream revérifie les droits et la règle en vigueur.

Avec les droits de lecture du registre, `GET /api/dream/events/trace`
accepte `receipt_id`, `occurrence_id` ou le couple `rule_key` et `event_type`.
Pour retrouver une ligne des statistiques, préciser ensemble `source`,
`action` et `level` avec ce couple. Le filtre `errors_only=true` s’utilise
seul ou avec une sélection. La pagination accepte de 10 à 500 éléments
selon les mêmes options que l’historique. La lecture exclut les contenus
et les identifiants de destinataires. Seul le filtre de connexion déclaré
par la règle peut indiquer un numéro de compte.

**Statistiques de livraison.** Avec les droits de lecture du registre, ouvrir
le relevé dans Dream ou appeler `GET /api/dream/events/diagnostics?page=1&page_size=50`.
Ce calcul à la demande parcourt les reçus conservés. Une limite de dix secondes
borne la requête statistique. Garder la lecture courante de `deliveries` pour
les alertes. Le relevé n’expose ni sujet, ni destinataire, ni compte.

- `queue` agrège chaque priorité. Les éléments paginés regroupent les mêmes
  priorité, règle, action, type et source, toutes révisions confondues.
  Chaque lecture recalcule les totaux et la page avec le même instant de référence.
- `p50_ms` et `p95_ms` sont les percentiles discrets des délais entre la création
  et la fin des livraisons réussies ou abandonnées dans les dernières 24 heures.
  Ils incluent attentes, suspensions et reprises. Sans résultat, ils valent `null`.
  `finished_24h` inclut les abandons et les actualisations regroupées.
  `completed_5m` ne compte que les réussites des cinq dernières minutes.
- `retried` compte les livraisons conservées ayant dépassé une tentative.
  `lease_expirations` additionne les expirations constatées depuis la mise à
  niveau, y compris après un succès. Le dernier motif reste indépendant.
  Les expirations antérieures ne sont pas déduites du nombre de tentatives.
- `duplicates_local` compte sur le serveur consulté les occurrences différées
  écartées à l’admission depuis son démarrage. Il est mis à jour après validation
  de la transaction. Un doublon ne crée aucune branche. Une actualisation
  regroupée conserve son propre reçu et figure dans `coalesced_24h`.
- `storage_bytes` donne la taille physique des quatre tables événementielles,
  index compris. La purge libère de l’espace réutilisable dans PostgreSQL.
  Elle ne garantit pas une réduction immédiate des fichiers du système.

**Arrêt et retour arrière.** Suspendre la règle, attendre sa propagation et vérifier
les baux en cours. Laisser finir les actions engagées. En cas d’arrêt brutal, le
scheduler récupère les baux expirés. Conserver la règle et ses reçus pendant
l’analyse. Les actions demeurent gelées tant qu’aucune version compatible ne les
autorise. Avant de rendre les nouvelles commandes au mécanisme précédent, s’assurer
qu’il est le seul à pouvoir produire l’effet. Ne pas lui retransmettre les anciennes
occurrences. Les effets externes restent chez leurs propriétaires. Pour un envoi
Mail incertain, confronter le journal du compte à la preuve du fournisseur avant
toute nouvelle tentative. Un rafraîchissement Dream ne donne aucune preuve d’envoi.

**Restauration.** Couper les producteurs et le scheduler avant la restauration
hors ligne de la base et des fichiers correspondants. Conserver ensemble les
occurrences, les livraisons et toutes les versions de règles. Vérifier la convergence
DbAdmin et les droits des destinataires. Reconstituer les projections de lecture
depuis leurs domaines sources sans réadmettre les événements. Redémarrer avec les
règles concernées suspendues, contrôler le retard puis reprendre une branche à la fois.
Une action déjà réussie reste acquise dans la sauvegarde. Réconcilier séparément
les effets intervenus après cette sauvegarde.

**Conservation.** Aucune purge automatique. Après sauvegarde et choix explicite
d’une durée positive, un opérateur peut exécuter `back/app/dream/events/prune.sql`
dans psql avec `ON_ERROR_STOP=1` et la variable `retention_days`. Chaque appel
retire au plus 500 livraisons réussies ou ignorées. Une action en attente, en
erreur ou récente protège toute son occurrence. Répéter par petits lots jusqu’à
zéro, puis contrôler les volumes. Une ligne verrouillée peut nécessiter un passage
ultérieur. L’identité de l’occurrence et sa version restent en base pour empêcher
la réadmission. Leur volume continue donc à croître. Une purge de reçus ne garantit
pas une réduction immédiate des fichiers PostgreSQL.

## Exécution autonome

```text
runtime supervisor
       │
       ▼
app.dream scheduler ──► garde Voice + activité travail
       │                         │ activité
       │                         └──────────► attente / préemption
       ▼
mécanismes ordonnés, un par un
       │
       ├─► classement Topic des messages, tours Voice, travaux et sessions Voice
       ├─► extraction Memory des travaux, rounds textuels et tours Voice
       ├─► apprentissage fondé sur les résultats observables des travaux
       ├─► projection déterministe des Process
       ├─► préparation des miniatures persistantes des fichiers
       ├─► détection et maintenance déterministes pilotées par Memory
       ├─► déclenchement de la réconciliation des liens Memory
       └─► aucun oubli destructif fondé sur l'inactivité
```

## Cycle

`resource.index_current_content` extrait et indexe les contenus courants détectés par
le catalogue, les Documents, le stockage natif et les travaux métier terminées.
Les e-mails admis utilisent le même mécanisme à partir des URI privées du compte.
Les analyses compatibles sont réutilisées avant toute lecture de contenu ou appel
d'embedding supplémentaire. La recherche par mots est disponible dès publication.
Une étape Dream distincte calcule ou renouvelle les vecteurs à partir des passages
déjà extraits. Le reçu contient l'identité et l'empreinte de la source. Une source
courante restaurée peut être réindexée en rejouant le reçu.

`memory.file_thumbnails` prépare les aperçus des fichiers du catalogue identifiés par
SHA-256 et des pièces jointes documentaires actives : images, vidéos, PDF, Office,
HTML, textes et modèles 3D autonomes (GLB, glTF, OBJ, STL, PLY). Aucun LLM n'est appelé.
Les rendus sont bornés et enregistrés atomiquement dans le stockage des miniatures.
Le reçu couvre une version de source ; les échecs suivent les leases et reprises Dream.
Le graphe et les documents relisent le même dérivé après vérification de la source.
Les formats sans rendu disponible conservent leur téléchargement et leur icône.

Un réveil appelle les mécanismes dans l'ordre de leur enregistrement. Chacun réclame au maximum un
sujet. Un mécanisme sans sujet ne produit aucun appel LLM. Une nouvelle activité prioritaire arrête
la séquence. Le début d'une conversation Voice annule en plus la travail délégué courante.

Dream ne déduit pas l'inactivité d'un délai approximatif : il lit la présence d'appels actifs dans
`app.voice` et l'existence de travail agentique runnable ou leased par la surface publique
`app.work`. Le worker est non critique pour la readiness.

## Témoin et reprise

`dream_receipts` est la source durable de couverture. L'identité d'un reçu est
`(mechanism_key, subject_kind, subject_id)` :

- aucune ligne : sujet jamais examiné par ce mécanisme ;
- `running` : lease en cours, récupérable après expiration ;
- `retry` : nouvelle tentative différée ;
- `success`, `result_count=0` : sujet examiné sans résultat ;
- `success`, `result_count>0` : effets appliqués ;
- `error` : budget de tentatives épuisé.

Les identifiants de mécanisme sont stables et ne comportent aucune version. Une évolution du code
ne rescane pas implicitement les sujets déjà traités. Lorsqu'un retraitement est nécessaire, il
doit être déclenché par une nouvelle identité de sujet ou une opération métier explicite.

La sortie préparée est conservée en JSON avant son application. Les effets utilisent des clés
d'idempotence dérivées du reçu et de leur position. Une interruption entre deux écritures ne
redemande donc pas une nouvelle décision au modèle.

## Classement et extraction

Les mécanismes `topic.classify_message`, `topic.classify_work` et
`topic.classify_voice_session` affectent les activités à un dossier thématique global. Les
messages couvrent les conversations textuelles comme vocales. Leur
politique de création est checkpointée avant application et respecte le mode
`DREAM_TOPIC_CREATION_MODE`.

`topic.classify_document` et `topic.classify_dataset` classent également les documents
Texte et Données sans sujet. `app.document` conserve leur FK nullable `topic_id` commune ;
les façades Texte et Données fournissent les sources de chaque type. Le reçu identifie la version de la ressource ; une
édition, une suppression ou une association intervenue pendant l'inférence empêche
l'application de la décision tardive. Le contenu et ses révisions ne sont pas modifiés.
Ces ressources réutilisent les sujets existants ; une création n'est appliquée qu'en mode
`auto`, car elles n'ont pas de conversation permettant de demander une approbation en mode
`propose`. Un reçu sans association n'est pas rescanné tant que la ressource ne change pas.
La fiche d'un sujet présente les documents et datasets lisibles par le compte courant,
sans étendre leurs droits. La fusion transfère les associations ; la suppression les détache.

Les mécanismes `memory.extract_work` et `memory.extract_conversation_round` attendent un Topic et,
pour les sources conversationnelles textuelles comme vocales, le contact
exact. Ils utilisent une unique décision structurée `CREATE`, `LINK` ou `IGNORE`, sans outil ni
MCP. Chaque acquisition conserve le reçu et la clé stable du mécanisme.
Le round réutilise aussi les transcriptions persistées et les analyses documentaires réussies
de ses travaux directement liées, pour l'agent et l'URI exacte d'une pièce jointe. Il ne lance
aucune acquisition supplémentaire. Écrit, transcription, extraction et interprétation restent
distincts, avec couverture, localisateur et version attestée ou inconnue. Un apport tardif
ouvre un nouveau reçu idempotent. L'application revalide le checkpoint ; lecture et rappel
écartent les nouveaux dérivés dont aucune preuve n'est encore disponible. Voir [0169](../../../../_bmad-output/decisions/0169-conversation-memory-acquired-evidence.md).

L’apprentissage procédural relève de l’[objectif d’auto-apprentissage](../../../../_bmad-output/decisions/0302-weekly-agent-retrospective.md).
Les anciens reçus Dream d'apprentissage restent disponibles dans l'historique.

## Effets déterministes

`memory.project_process` projette les définitions et résultats Process admissibles. Après chaque opération Dream réussie, le
scheduler inscrit dans `app.memory.automation` une réconciliation ciblée pour chaque nœud Memory
touché. La maintenance de `topic_contains`, `contact_contains`, `cycle_of`, `result_of` et des
suggestions thématiques n'est donc plus un mécanisme Dream : elle n'a ni reçu, ni jauge Dream, ni
appel de modèle. `MEMORY_LINK_RECONCILIATION_TRIGGER_MODE` permet de conserver ou désactiver ce
hook ciblé. Un sweep global peut aussi être inscrit selon l'intervalle
`MEMORY_LINK_RECONCILIATION_INTERVAL_HOURS`; il attend toujours que travaux et Voice soient inactifs.
La page des préférences Dream affiche la prochaine échéance et permet un lancement manuel
immédiat, exécuté dans la requête HTTP sans attendre l'inactivité.

Les politiques de doublon, contradiction et vieillissement appartiennent à `app.memory`.
Le mécanisme Dream `memory.maintain_findings` les exécute séquentiellement pendant l'inactivité :
Memory pilote, Dream exécute. Il ne fait aucun appel de LLM génératif et lit seulement les
embeddings déjà calculés lorsqu'une comparaison sémantique est nécessaire. Ses reçus assurent la
reprise et empêchent le retraitement d'une même révision avec une même politique ; ce travail
mécanique à haut volume est volontairement exclu des jauges Dream. Le vieillissement marque un
souvenir comme ancien sans le supprimer du RAG.

## Suivi opérationnel

Avec une connexion Samba ou Nextcloud en mode récursif, une demande explicite
d’indexation crée un parcours `queued` ou renvoie celui qui est déjà actif pour
la même racine et la même liaison. Le compteur de découverte tient compte de
`DREAM_FILE_RESCAN_SCHEDULE`. L’exécuteur Rust traite les parcours enregistrés
sans créer de balayage automatique des racines.

Lorsqu’il est disponible, Dream réserve une page de `memory.file_catalogue`
avec un reçu `file_directory`. La première réservation validée émet
`file.index.started`. File Share lit le dossier à distance hors transaction.
Chaque page applique au plus 500 entrées. Le curseur contient une empreinte de la
liste et la position suivante. Un changement de liste invalide cette position.
Le parcours conserve au plus 4 096 dossiers en attente, curseur courant compris.

Avant d’appliquer la réponse, le serveur vérifie la réservation, le parcours et
la liaison. Catalogue, liens Mémoire, progression, reçu et événements sont validés
ensemble. Seul un parcours intégral émet `file.index.completed`. Une limite
d’entrées, de profondeur ou de dossiers en attente donne un résultat partiel.
L’épuisement des tentatives émet `file.index.failed`. Une annulation confirmée
émet `file.index.cancelled` une seule fois. Une réponse devenue obsolète après
annulation ou changement de connexion ne modifie pas le catalogue. L’absence
d’un enfant dans une liste ne suffit jamais à établir sa suppression.

Les sujets `file_fingerprint` lisent les octets complets de chaque fichier rencontré et
calculent SHA-256 sans LLM, y compris en mode URI connues et pour les pièces jointes Messenger.
La limite de 32 Mio de l'analyse ne s'applique pas au hachage : la matérialisation temporaire
utilise la taille annoncée, ou 64 Gio si elle est inconnue, avec le délai de transfert de
120 secondes. Une erreur utilise les tentatives Dream habituelles et ne publie aucune identité.
Les métadonnées de version sont vérifiées avant et après la lecture et avant l'application.
L'unicité SQL `(owner_agent_id, file_sha256)` et un verrou transactionnel par empreinte
sérialisent le rattachement des emplacements à une fiche commune. Notes et relations sont
préservées ; les anciennes fiches et révisions restent retenues pour l'historique.
Le résumé est acquis par agent et empreinte, puis partagé par ses copies courantes. Une
modification source détache seulement son emplacement ; une révocation invalide l'application.

Les routes en lecture seule `/api/dream/overview` et `/api/dream/receipts` exposent l'état du
scheduler, la couverture et l'historique paginé des reçus. Le contrat HTTP, les filtres et la page
Dream n'exposent aucune version de mécanisme. Le détail d'un reçu montre sa sortie préparée, son
coût, ses tentatives et sa dernière erreur. Ces routes exigent `DREAM_ACCESS` et la gestion
globale des agents. Les réglages Dream utilisent séparément `DREAM_CONFIG_ACCESS` ou
`DREAM_EDIT` ; l'indexation des fichiers utilise `FILE_INDEX_ACCESS` ou `FILE_INDEX_RUN`.

La page charge ces projections lorsqu'elle est ouverte, puis écoute les événements `dream.update`
du websocket authentifié. Les transitions du runtime et les changements terminaux des reçus
déclenchent une actualisation regroupée. Une reconnexion resynchronise la projection complète.
Cette lecture n'ajoute aucun worker et ne réveille jamais un mécanisme Dream.

## Extension

Un futur mécanisme implémente `DreamMechanism`, fournit une clé stable, s'enregistre dans le
registre ordonné et utilise le même reçu générique. Les sujets peuvent être des souvenirs, des
groupes de souvenirs, des agents ou d'autres objets durables. Aucun nouveau worker racine ne doit
être ajouté.
