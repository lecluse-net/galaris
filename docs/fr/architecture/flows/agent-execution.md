<p align="right"><strong>Français</strong> · <a href="../../../en/architecture/flows/agent-execution.md">English</a></p>

# Flux d’exécution agentique

Le contrôleur texte restitue un seul tour de réponse. Il coupe les faux échanges
horodatés générés hors des citations, les retire du contexte réutilisé et refuse avant
exécution les outils qui les suivent. Le SDK fournit son retry borné habituel, sans
second classificateur d'intention. La demande courante reste celle du journal entrant.
Les réponses sont brèves par défaut ; une demande de détail conserve sa portée.

Les rounds texte survivent aux interruptions du worker : l'arrêt propre libère le bail après
la sauvegarde de l'historique et des reçus ; l'arrêt brutal récupère le bail expiré. Ces
interruptions ne consomment pas les retries métier. Les outils engagés sont drainés pendant
vingt secondes à l'arrêt ; Docker accorde quatre-vingt-dix secondes au backend. Un checkpoint
sûr reprend après effet. Les réponses journalisées sont rattachées sans renvoi ; une livraison
sans reçu reste `UNKNOWN`. Voir les [états de conversation](../state-machines.md)
et [0178](../../../../_bmad-output/decisions/0178-conversation-worker-recovery.md).

Une fermeture du transport MCP conserve l'appel engagé en attente. Le harnais reprend
automatiquement les lectures et appels idempotents du dernier lot avec leurs arguments
et identités d'origine, avant une nouvelle décision du modèle. Les résultats achevés
restent acquis ; un effet non idempotent sans reçu bloque la reprise. Les contrôles
natifs d'autorisation et de fraîcheur restent appliqués.

## Préparation et reprise sous charge

Le serveur suit les Works actifs indépendamment des sessions ouvertes. Le
planificateur natif charge jusqu’à 100 candidats et garde en mémoire des
identifiants de tentative, de bail et d’inférence, une révision, une échéance
et des abonnements aux changements. Une demande de pause ou d’arrêt validée
réveille la tentative concernée. Le résultat d’une inférence réveille aussi
son consommateur. Les autres tentatives encore à jour évitent de relire leur
journal. Les transitions vérifient le bail et les droits en base. Après un
redémarrage, la file durable permet de reconstruire ces références.

Par défaut, chaque worker exécute au plus quatre tours de conversation simultanés.
Même lorsque ces quatre places sont occupées, il peut livrer le résultat d'une
mission. Le total des tours et livraisons en cours est limité à cinq. Les
notifications de tour, de travail et de processus sont servies à tour de rôle.
Une livraison devenue possible réveille le worker après le commit. Une
vérification en base au démarrage puis toutes les trente secondes récupère les
changements dont le signal a été perdu.

La sauvegarde d'un tour texte chiffre un instantané initial puis jusqu'à 31
modifications successives. Chaque modification authentifie son prédécesseur. Le
lecteur reconstruit le même historique après redémarrage et accepte les anciens
instantanés. Pour une Work, PostgreSQL réutilise les préfixes du journal lorsque
la révision correspond et conserve le checkpoint complet dans la tentative. Une
modification concurrente déclenche une écriture complète sous le bail courant.

Pour une Work, les deux harnais embarqués enregistrent le checkpoint avant la
première inférence et conservent le résultat final réussi avant de le remettre au
scheduler. Si le worker disparaît pendant le flux, une nouvelle tentative reprend
le même run selon l’état des effets. Si le résultat final est déjà enregistré, elle
l’applique sans appeler le modèle de nouveau. [Contrat de reprise](../../../../_bmad-output/decisions/0100-harness-capability-and-recovery-contract.md)

Les discussions et les travaux disposent de files de préparation MCP indépendantes.
La limite fournisseur est partagée en base. Le scheduler réserve la capacité
interactive avant la prise d'un travail de fond. [Admission LLM](../../../../_bmad-output/decisions/0181-provider-llm-admission.md)

Après une coupure, un appel interrompu peut encore occuper le dernier créneau
d’un fournisseur. La passerelle Claude embarquée attend la libération du créneau
avant tout envoi, sans conserver de connexion SQL. Le signal PostgreSQL
`llm_provider_capacity` réveille les demandes en attente du fournisseur concerné.
La passerelle vérifie à nouveau les droits, la demande, le budget et la configuration
du modèle. Un changement de destination ou de clé pendant l’attente empêche l’envoi.
Le réveil ne rejoue jamais l’appel interrompu.

Après un premier refus de capacité, un Work qui utilise des outils vérifie si
sa priorité lui permettrait de partir. Si la file reste saturée, le serveur
contrôle la tentative, le bail et la limite de requêtes puis reprend l’attente.
Dès qu’une place paraît disponible, il revérifie les outils et leurs droits
avant de tenter la réservation sous verrou. Une révocation pendant l’attente
peut donc être détectée à ce moment-là. Aucun envoi ne la précède.

## Détection de coordonnées dans le Dispatcher

Chaque résultat du Dispatcher ajoute `contact_infos` à ses champs existants. Ce tableau
contient les occurrences de mails, téléphones, adresses postales et identifiants de messagerie
détectées localement dans le message courant complet. Chaque entrée expose `type`, `value`,
`normalized_value`, `start`, `end`, ainsi que `country` et `platform` si disponibles.
Les positions portent sur le texte visible analysé, après extraction du HTML éventuel.
L'historique court du routage et les métadonnées d'expéditeur ne sont pas analysés.

La détection couvre les messages humains et IA, les routes imposées et les sorties `END`.
Elle n'ajoute ni inférence, ni DNS, ni requête en base. Les téléphones sont interprétés selon
le pays explicite de `LOCALIZATION` ; les formats internationaux restent possibles sans pays.
Les mails sont validés syntaxiquement, les numéros sont des candidats de longueur plausible,
et les adresses suivent des motifs français/anglais ou des blocs explicitement étiquetés.
Ces motifs ne garantissent pas une couverture universelle ni l'existence d'une adresse.

Les métadonnées et caches sont préparés au démarrage. L'objectif de 3 ms concerne l'extraction
locale mesurée ; ce n'est pas une garantie sur tout message sans limite de taille, notamment
sur les longs blocs numériques. Aucune limite silencieuse ne tronque les résultats.
Après détection, le router dépose une demande durable par coordonnée dans `app.contact`,
indépendamment de la réponse, y compris pour `END` et **Répondre maintenant**. Un round qui
regroupe plusieurs nouveaux messages les analyse tous ; son ancien historique fournit seulement
du contexte. Les évaluations du Dispatcher restent sans effet de bord.

Le worker Contacts vérifie d'abord le carnet privé de l'agent. Une coordonnée connue termine sans
LLM ni modification de fiche. Sinon, un appel structuré au modèle texte ultra-léger extrait le nom
et des citations du contexte ; le modèle décisionnel du même profil choisit ensuite une fiche
existante, une création, un rejet ou une identité incertaine. Aucun outil ni boucle agentique
n'intervient. Les coordonnées enregistrées proviennent du détecteur, jamais d'une génération du
modèle. Une plateforme inconnue ou un nom sans preuve empêche l'écriture. Les noms des expéditeurs
humains et IA restent disponibles sans leur attribuer automatiquement les coordonnées transmises.

Le contexte est borné à cinquante messages et environ 32 000 caractères d'historique ; un extrait
centré sur la coordonnée conserve les grandes entrées. Une identité encore incertaine est
conservée dans le journal sans créer de fiche. Les erreurs transitoires disposent de cinq essais ;
un bail expiré est repris, et une interruption ne consomme pas cet effort. Les preuves du
propriétaire et la décision sont sauvegardées séparément avant l'application. Un verrou de carnet
et une relecture des fiches protègent les traitements concurrents. Une édition humaine périmant
la décision entraîne une nouvelle lecture. L'oubli d'une fiche annule ses anciennes observations
en attente pour empêcher sa recréation.

Dream exécute `contact.reconcile` au repos. Le seuil de similarité propose des paires dans un même
carnet ; une décision LLM doit confirmer leur identité commune. Un homonyme ou un numéro familial
ne suffit pas. Un choix « identité indéterminée » bloque la fusion ; les scores du fournisseur
restent des annotations, sans les assimiler à des probabilités calibrées. La décision préparée est conservée
dans un reçu et les fiches sont revérifiées avant la fusion canonique, qui garde coordonnées,
identités et historique et réaffecte les références de conversation et d'acquisition.
`CONTACT_CAPTURE_ENABLED` contrôle l'acquisition ; `MEMORY_DUPLICATE_SIMILARITY_THRESHOLD`
contrôle la présélection Dream, avec 92 % par défaut. Ce seuil unique est aussi celui de l'acquisition,
du rappel et des signalements de doublon ou de contradiction mémoire. Le LLM reste hors du budget de détection.
Voir [0255](../../../../_bmad-output/decisions/0255-dispatcher-contact-coordinate-detection.md)
et [0256](../../../../_bmad-output/decisions/0256-contact-acquisition-and-dream-reconciliation.md).

## Outils de Work dans Claude Agent

Le serveur MCP privé de Claude publie les outils natifs autorisés pour la tentative
de Work, y compris les lectures des compétences attribuées. Une connexion Console
est nécessaire uniquement pour les outils Console. La passerelle reconstruit les
déclarations à partir du catalogue signé et vérifie chaque résultat précédent.
Un choix permanent peut modifier la règle de la fonction examinée sur sa connexion.
Le reçu signé relie alors le catalogue initial au catalogue recalculé. Après un refus
permanent, l’appel suivant conserve le refus dans l’historique et retire la fonction
des outils disponibles. Un changement simultané d’une autre fonction, du compte ou
du budget invalide l’autorisation en cours.

Pendant la construction d’un catalogue MCP, les outils d’un même compte
partagent les lectures de la politique du service et des délégations. Les
verrous restent ceux de la transaction appelante. Une nouvelle découverte,
même dans cette transaction, relit les droits. L’approbation et l’exécution
vérifient à nouveau le compte sélectionné.

Le moteur commun à Rig et Claude traite les appels et conserve les reçus chiffrés.
Avec Claude, le SDK peut lancer un outil dès qu’il reçoit la fin du bloc correspondant.
La passerelle transmet le texte au fil de l’eau. Elle retient la fin du premier bloc
d’outil et la suite ordonnée du flux jusqu’à l’enregistrement de la proposition et
de l’issue de l’appel. Si le fournisseur coupe le flux avant sa fin, le SDK ne reçoit
aucun bloc d’outil complet à exécuter.

Quand un appel exige un tour distinct, par exemple pour lire une image, le pilote
interne refuse tout lot qui le combine avec un autre appel avant de lancer un outil.
Il renvoie un refus à chaque proposition du lot et conserve les reçus antérieurs.
Le modèle peut alors séparer ses appels dans la limite du budget restant.

Pour une approbation de Work, le serveur s’abonne avant de lire l’état durable,
puis libère la transaction. Une décision, une annulation ou l’échéance de la
demande interrompt l’attente. Une vérification au bout de 10 s couvre aussi
les révocations silencieuses. Ce délai passe à 1 s si l’écoute est indisponible.
Pour les Works déjà suspendus, la lecture commune repère les demandes
résolues, absentes ou expirées. Le redémarrage déclenche une vérification
complète des droits. Tant que la demande reste en attente, les événements
d’autres Works ne déclenchent plus cette vérification détaillée à chaque fois.

Un refus avant écriture permet au modèle de corriger le chemin. Si la transmission
du reçu échoue après création du document, la révision reste enregistrée et une
relance ne peut pas rejouer l’écriture. Deep garde ses autorisations propres.

Pour un Work, le résultat énumère les outils dont l’appel a été traité,
dans l’ordre de leur première utilisation. Le compteur inclut chaque appel,
y compris les répétitions. Une erreur ultérieure du modèle conserve ces
informations sans publier les arguments ni le contenu des reçus privés.

Dans le Chat, le journal des appels terminés ou refusés alimente l’en-tête et
les étapes. Une proposition du modèle seule ne prouve aucune exécution.
La supervision d’un tour, d’un Travail ou d’un appel peut compléter les étapes
avec les paramètres et le retour du reçu chiffré. Le serveur vérifie la portée
de lecture, la tentative, l’agent, l’opération et les droits actuels de la
connexion. Les valeurs sont bornées et les secrets masqués. Un reçu indisponible
ne provoque aucun nouvel appel. Les décisions de routage restent rattachées à
leur tentative de Travail, même si elles portent une référence de profil.

La passerelle enregistre les refus HTTP 400 et 422 du fournisseur comme
des requêtes invalides. Ce reçu interdit un nouvel envoi au fournisseur
pour la même tentative signée, même si le SDK reformule la demande.
Une tentative distincte conserve ses propres autorisations.

Un cycle direct de Goal peut interroger son référent avec `goal_ask_referrer`.
Une activité Process peut interroger son demandeur avec `process_activity_question`.
Le serveur enregistre la question, le reçu et la mise en attente du Travail dans
la même transaction, puis arrête le tour Claude. Le domaine vérifie l’identité
et les droits de la personne qui répond. Une seule reprise avec Rig conserve le
modèle, le plafond de requêtes et les coûts engagés. Goal termine en texte.
Process conserve uniquement les outils de l’activité confiée.

## Organisation du travail

Dans un Travail direct autorisé, Claude peut solliciter une contribution
textuelle avec `work_run` ou `messenger_send_message_to_user` vers un collègue
interne avec `wait_for_reply=true`. Seules des lectures de l'annuaire peuvent
précéder cette délégation. Le serveur enregistre ensemble le Travail enfant,
le reçu et l'attente du parent. L'ordonnanceur reprend ensuite la synthèse
avec Rig, sans outils ni redémarrage du SDK Claude. Il vérifie les droits
courants avant la livraison du résultat.

Les harnais externes compatibles bloquent les nouveaux départs lors de l'attente,
conservent les reçus des appels engagés puis ferment l'inférence. Un effet
incertain conserve sa procédure de réconciliation. Voir
[0260](../../../../_bmad-output/decisions/0260-peer-wait-at-tool-boundary.md) et
[0335](../../../../_bmad-output/decisions/0335-unified-rust-agent-inference.md).

Le classifieur à choix fermés choisit entre `direct` et `tracked`. Seul un Dispatcher
texte avec un destinataire Chat peut aussi choisir `clarify` et rédiger les questions.
Une action simple reste directe. Une mission longue ou complexe
prépare sa méthode et conserve ses jalons via `work_update`, même lorsqu'un seul
exécutant garde la responsabilité du livrable. Les résultats indépendants restent coordonnés
par le Planner ; les étapes transmettent leur organisation à leurs feuilles.

Une question suspend le travail. La réponse relance le routage avec les précisions reçues.
Le serveur filtre les doublons et les questions déjà traitées sans ajouter de texte de secours. Une demande sans nouvelle question échoue sans
déclencher l’exécution. Une réponse de clarification ne modifie aucun droit.

Dans le Chat privé, Messenger identifie la question sous le verrou de la salle,
avant d’inscrire la réponse. À chaque tentative, une réponse sans cible reprend le
travail uniquement si la seule question active ou sa relance est le dernier message
visible. Une réponse explicite ou une référence doit viser la question courante.
Une cible périmée ou ambiguë entraîne un conflit sans envoi ni perte du brouillon.
Les retours d’une ancienne série ne résolvent pas la suivante. Une question impossible à
transmettre ou expirée sans réponse termine en erreur, sans travail ni retry automatique.
Les inconnues techniques inspectables
ne demandent pas de clarification humaine. `work_get` expose révision et suivi. Les écritures
contrôlent le propriétaire et la phase, verrouillent le travail et préservent les checkpoints.
Une mise à jour courante s’applique par clé au suivi existant. Le contrôle de révision est
disponible pour une correction intentionnelle ou un remplacement complet. Les changements
écartés sont expliqués dans le reçu. La progression est déclarative, et la clôture repose
sur les ressources vérifiées et le résultat terminal.
Voir [0171](../../../../_bmad-output/decisions/0171-adaptive-task-organization.md).
Les jalons obligatoires (`required=true`, défaut historique) restent séparés des compléments
facultatifs (`required=false`). Un complément impossible peut être `skipped`, avec son motif s’il est connu ;
son omission reste visible, sans compter comme travail obligatoire inachevé dans la progression.
Un complément facultatif `blocked` a le même effet sur la progression et la clôture.
Si l'exécution se termine normalement hors attente durable, un jalon obligatoire persisté
`blocked` donne la phase terminale `SUCCESS` et le résultat métier `BLOCKED`. Le libellé du jalon
bloqué, son motif s’il est fourni, le bilan et les effets acquis sont conservés. Le Planner
clôt les étapes dépendantes et transmet le blocage au plan parent. La vérification des jalons
est déterministe.
La consigne de clôture demande aussi aux exécuteurs `direct` d'enregistrer un tel blocage
avec `work_update`, en conservant les autres jalons.
Cette consigne dépend de son application par le modèle ; la garde porte sur les jalons persistés.
Une note documentaire conditionnelle refusée ne bloque donc pas la réponse principale ;
l'exécuteur signale cette omission dans sa réponse. Le suivi n'accorde aucun droit d'écriture.
Modifier le caractère obligatoire ou rouvrir un jalon `done`/`skipped` exige une révision
courante et un motif explicite.

Le harnais interne applique la politique `runtime.yaml` des compétences effectivement
attribuées : `loading: eager` les charge dès la première requête en travail, conversation texte
et voix par tours ; le défaut reste à la demande dans ces trois contextes. Le catalogue
différé permet de découvrir les compétences attribuées pendant une conversation.
Les outils gardent leurs propres droits et restrictions.
`galaris-knowledge` fournit cette
configuration et conserve son contrôle documentaire. L'exécution ne dépend ni du nom ni du
marqueur d'installation de l'agent. Voir le [parcours de connaissance produit](../../admin/product-knowledge.md).

Avant chaque nouvelle exécution, la façade vérifie la révision des compétences du
provider sélectionné. Un changement de contenu ou d'autorisation est projeté avant
le démarrage du driver, sans interrompre un travail en cours. Le reçu est invalidé
avant copie et une erreur empêche l'exécution avec une projection périmée. Les
demandes de rafraîchissement sont persistées, indépendamment de l'interface ; le
statut du runtime expose l'état des compétences. Une reprise avec checkpoint conserve
les compétences et credentials de l'opération distante qu'elle réconcilie. Voir
[0131](../../../../_bmad-output/decisions/0131-harness-skill-reconciliation.md).

La validation commune des harnais retient le résultat candidat jusqu’à la fermeture
normale du flux et au nettoyage de l’adaptateur. Les messages restent diffusés
immédiatement. Une queue invalide ou bloquée produit un échec avant toute publication
de succès ; `AgentDriverSpec.stream_close_timeout_seconds` borne cette fermeture pour
tous les drivers. Voir la [décision 0098](../../../../_bmad-output/decisions/0098-harness-stream-acceptance.md).

Les politiques de tous les harnais, y compris l’interne, se règlent dans le catalogue
des harnais. La capacité effective est l’intersection de l’implémentation, de la
configuration et des capacités vérifiées de la sélection. Les checkpoints sont opaques
pour l’orchestration ; leur driver déclare si une reprise ou un amendement est sûr.
Une réponse d’annulation distingue demande reçue et arrêt confirmé. Voir
[0100](../../../../_bmad-output/decisions/0100-harness-capability-and-recovery-contract.md).

Pour une exécution Claude directe en échec sans effet, la relance vérifie
que le harnais embarqué est toujours affecté à l'agent. Le planificateur
vérifie à nouveau le harnais, le modèle et les droits avant d'ouvrir une
nouvelle tentative du même Travail. Un ancien point de reprise incompatible
reste dans l'historique. Dans ce cas, `work_resume` renvoie `unchanged` avec
un motif et ne programme aucune tentative.

Une relance explicite du harnais externe OpenAI Messages nécessite notamment
la confirmation de l'arrêt de l'exécution précédente et la révocation de
son autorisation. Elle crée une nouvelle identité d'exécution et conserve
l'historique des tentatives. La reprise automatique continue d'observer
l'exécution existante.
Voir [0214](../../../../_bmad-output/decisions/0214-explicit-task-retry-fresh-inference.md).

## Reprendre l’observation d’une exécution v1

Une coupure du serveur peut interrompre l’appel au modèle. Pour retrouver le texte
déjà publié, rouvrir la même tentative à partir du dernier curseur reçu. Le serveur
relit les lots enregistrés sur disque, puis attend les nouveaux fragments en mémoire.
La reprise de lecture ne relance aucun appel payant. Une pause, un arrêt ou un résultat
validé en base réveille également les lecteurs.

La façade Rust `app.agent.execution` expose cinq opérations
internes. Le domaine demande une exécution avec `submit` et garde son
`execution_id`. Un appel direct utilise le modèle demandé. Pour un profil
d’agent, Work ou Conversation vérifie l’origine et les droits dans la transaction
d’admission. Le Dispatcher peut proposer un plan à Work. Les commandes de l’arbre
restent sous le contrôle de Work.

Après une coupure, appeler `get`, remplacer la vue par l’instantané reçu puis
passer son curseur à `observe` dans le champ `after`. Un client qui a conservé sa
vue peut reprendre directement depuis son dernier curseur. Si le serveur répond
`cursor_expired`, relire l’instantané. Ces lectures ne déclenchent aucune génération.
Pour agir, envoyer `command` ou `respond` avec la révision lue. En cas de perte du
reçu, répéter exactement la demande avec le même `request_id`. Une nouvelle
intention exige une nouvelle clé.

Consulter `status.actions` avant d’envoyer une commande. `start` lance une demande
préparée. `pause` conserve les demandes d’accord en attente. Un accord reçu pendant
la pause ne relance pas le traitement, qui attend `resume`. Après `stop`, vérifier
l’état terminal et les reçus des outils avant toute nouvelle tentative. Un arrêt
local peut laisser le sort d’une action externe inconnu.

Pour un Work exécuté par Claude ou par un endpoint OpenAI Messages géré,
une reconnexion retrouve le run en cours. Un nouvel envoi pourrait répéter une
action. Consulter le reçu du domaine avant de demander une nouvelle exécution.
Work garde la main sur les accords et l’attente des enfants du plan.

Pour un tour Deep ou une image reçue dans Chat, la façade commune ne publie la
réponse qu’après les contrôles du domaine. L’aperçu en direct et le pilotage
de Deep restent dans Chat. Une pièce jointe conserve l’URI du Service d’origine.
Le consentement d’un contact externe ne donne aucun droit de lecture dans Chat.

Pour les lectures d’annuaire de Claude Deep, le journal rattache chaque
proposition à l’appel physique qui l’a produite. Le compteur la prend en
compte une fois. Le reçu ou le refus met à jour son état sous le même
identifiant opaque. Cette projection ne donne aucun droit d’exécution et ne
contient ni identifiant fournisseur, ni arguments, ni contenu de l’annuaire.

Pour un flux Deep continu, PostgreSQL conserve une seule référence de texte.
Chaque lot passe par un contrôle d’accès avant son ajout au journal du run.
Une activité intermédiaire, par exemple un appel d’outil, clôt le segment.
Si l’aperçu s’interrompt, le bouton d’arrêt reste utilisable. La réponse
définitive reste consultable dans Chat une fois sa publication autorisée.

Pour retrouver une décision de Process, Goal ou Lab, rouvrir le nœud, le
cycle ou l’expérience d’origine. Ce domaine vérifie l’accès et rattache le
résultat au bon appel. L’API des inférences directes ne donne aucun accès à
ces runs privés. Les traitements de documents, de mémoire et de contacts
suivent la même règle.

Pour reprendre le suivi d’une inférence HTTP, relire son état et son numéro
de tentative. Si le curseur du flux a expiré, le serveur répond HTTP 409
à l’ouverture ou émet une erreur `cursor_expired` sur un flux déjà ouvert.
Repartir de l’état courant. Une commande `replay` crée un nouveau run et
peut entraîner une nouvelle facturation. Une pause ou un arrêt borne la
lecture de la tentative aux fragments déjà validés.

Pour une image, une transcription ou une génération multimédia, consulter
le reçu de l’opération d’origine. La façade vérifie l’autorisation d’appel
au modèle. La livraison reste à la charge du service concerné. Une session
vocale en temps réel ne fournit pas de flux de texte à rejouer.

Pour les exécutions migrées, PostgreSQL conserve les décisions, les références
et la comptabilité. Le serveur range les contenus dans le répertoire privé
`/data/runs`. Il rend chaque lot de texte durable avant sa diffusion, puis sert
les lecteurs récents depuis une fenêtre mémoire partagée. La référence validée
dans la transaction de clôture identifie le résultat. Les anciens journaux SQL
gardent leur propre lecteur. Sauvegarder et restaurer la base et les fichiers
de run ensemble. Après une erreur de stockage, vérifier le volume et les reçus
avant toute décision de reprise.

La [décision 0340](../../../../_bmad-output/decisions/0340-agent-execution-journal.md)
précise les parcours pris en charge, les limites de stockage et la durée de
conservation. Les listes et la recherche Work utilisent un aperçu de 4 000
caractères. Ouvrir le détail autorisé pour lire la réponse complète.

## Inférence élémentaire

Les actions locales de tous les harnais externes gérés peuvent recevoir un accord humain **Toujours autoriser
ce type d’action**, limité à l’agent, au harnais et au nom exact de l’action. `app.services`
conserve cet accord et son empreinte de configuration, puis réclame une autorisation unitaire
pour chaque opération. La révocation bloque les départs non consommés ; les gardes de contexte,
de run et de ressources restent applicables. Le harnais interne est exclu de ce mécanisme.
Voir [0177](../../../../_bmad-output/decisions/0177-runtime-action-type-consent.md).

Les requêtes Chat/Responses sans budget explicite utilisent la capacité de sortie publiée
du modèle servi, dans la place estimée restante du contexte. La découverte à l'exécution
couvre aussi les modèles déjà configurés ; son absence ne bloque pas l'appel. Les budgets
explicites des appels courts et le refus des résultats incomplets restent inchangés.
Voir [0139](../../../../_bmad-output/decisions/0139-provider-output-capacity.md).

Les modèles internes Chat/Responses traversent la façade d’inférence durable de `app.llm`.
Le Dispatcher utilise aussi l’adaptateur structuré, avec son schéma et contexte
de validation figés. L’admission est committée avant le départ du worker ; ses leases,
événements et résultats ne remplacent ni les tentatives travail ni les checkpoints d’outils.
`LLMCall` reste la source des coûts des appels physiques. Le pilote d’extraction Memory du Lab
utilise le même journal tout en gardant ses retries métier.

Pour les réponses texte de Claude Agent, de Rig et des appels LLM simples,
`InferenceFacade` applique les règles de `back/app/harness/inference/sanitization.rs`
avant de publier chaque bloc et traite séparément la réponse finale. La première règle
remplace les liens de ressources reconnus sur l’origine `APP_HOST` par leur URI native.
Elle décode une seule fois la valeur de `/files?uri=…`. Chaque bloc conserve la fin
incomplète d’un lien jusqu’au fragment suivant ou à la clôture. Un instantané remplace
aussi cette partie en attente. Les prompts, outils et sorties structurées restent intacts.

La supervision des appels est asynchrone et bornée à quatre mises à jour par seconde, sans
file de snapshots. Le dernier changement est diffusé même si le fournisseur fait une pause.
`llm_call.progress` transporte les changements et deltas de sortie,
sans renvoyer le contexte d'entrée ; une révision manquante déclenche une lecture
autorisée du snapshot. Les événements de création et de fin restent complets. Le journal
conserve ses commits avant diffusion ; ses lecteurs texte et protocole ont des réveils
distincts. Voir [0207](../../../../_bmad-output/decisions/0207-bounded-stream-supervision.md).

La lecture d’une tentative restitue les messages puis un résultat terminal unique. Une
reconnexion reprend au curseur ; une commande `resume` crée une nouvelle tentative de la
requête figée. Le service ne rejoue aucun outil. Les adaptateurs synchrones et HTTP demandent
l’arrêt lors de leur annulation ; fermer un simple abonnement au journal laisse l’inférence
autonome se poursuivre. Voir les [états d’inférence](../state-machines.md) et
[0097](../../../../_bmad-output/decisions/0097-durable-inference-lifecycle.md).

`prepare_inference` (ou `POST /llm/openai/inferences?prepared=true`) conserve la requête,
ses droits et sa configuration sans appel fournisseur. `start` démarre cette même identité.
Un changement de requête demande une autre identité. `expected_revision` est optionnel pour
les clients historiques ; une commande périmée échoue et le même UUID restitue son reçu
avant le contrôle de la révision actuelle. La lecture expose `revision` et `deadline_at`.
`deadline_seconds` part de l'admission et inclut préparation, file, pauses et reprises ;
une reprise n'allonge pas ce budget. L'expiration conserve fragments et coûts et arrête
le transport local, sans certifier l'arrêt physique du fournisseur. Le rejeu explicite
crée une autre inférence et peut doubler la facturation, en conservant l'original.
Voir [0170](../../../../_bmad-output/decisions/0170-execution-scope-and-durable-controls.md).

Chaque appel physique Chat/Responses possède en outre une échéance absolue, figée à son
admission par `LLM_CALL_TIMEOUT_MINUTES` (30 minutes par défaut, réglable dans les
préférences des travaux). Texte, réflexion et arguments d’outils partiels ne réarment pas
ce délai. Sans résultat terminal à l’échéance, le transport est fermé et la trace passe
en erreur ; l’inférence durable termine en échec en conservant son journal et ses coûts.
Les appels de décision natifs respectent également cette limite et leurs délais plus courts.
Un résultat terminal déjà reçu reste terminal même si la fin du transport tarde.
Chaque nouvel appel reçoit son propre budget ; la durée totale d’un travail n’est pas bornée.

Le proxy Responses complète uniquement le suffixe manquant des arguments d’une fonction
depuis `response.function_call_arguments.done` ou `response.output_item.done`, avant de
transmettre cet événement au SDK. Les arguments déjà complets et les identités des appels
restent conservés. Une valeur terminale contradictoire avec le préfixe diffusé fait échouer
le flux avant l’outil. La trace et le modèle consomment les mêmes arguments complétés.

## Activité des travaux et provenance

Les inférences et les files travail/Conversation sont réveillées après commit. Le suivi interne
et Chat/Responses attendent les nouveaux événements par curseur ; pause et arrêt réveillent
l'exécuteur sans attendre le renouvellement de son bail (5 secondes). Les réconciliations de
secours restent espacées de 30 secondes pour LLM/Conversation et 15 secondes pour travail,
avec réveil anticipé pour les retries persistés. Les maintenances gardent leur propre cadence.
Voir [0145](../../../../_bmad-output/decisions/0145-committed-runtime-wakeups.md) pour les producteurs,
les garanties de transaction et les limites du transport local mono-worker.

Lorsqu’une mission texte native libère sa place, la même transaction publie
`task.update` et `chat_work.wake`. Après validation, le worker peut donc réexaminer
les missions Chat en attente sans attendre la prochaine tentative de secours.
Il vérifie à nouveau les droits et la capacité disponible. Le passage à la phase
suivante conserve la place et ne signale aucune disponibilité.

Conversation réclame directement le round prêt, sans verrouiller sa Room : une
actualisation Chat concurrente ne lui fait donc pas manquer le réveil d'admission.
Les claims concurrents restent sérialisés sur le round et aucun successeur n'est
réclamé tant que son prédécesseur est en traitement. Le Chat reconnaît l'état
d'attente `FROZEN` avant les premiers événements du runtime.

Le harnais interne rend les erreurs d’outil au modèle sous forme structurée, y compris
lorsque leur effet reste incertain. Le modèle décide de vérifier, corriger, poursuivre
ou arrêter. Le checkpoint v5 conserve séparément ces erreurs acquittées et les appels
interrompus sans réponse ; le stream continue de signaler un échec d’outil sans en faire
automatiquement un échec de travail. Voir [0103](../../../../_bmad-output/decisions/0103-tool-errors-return-to-agent.md).

Les refus de périmètre conservent leur décision `clarify` ou `deny` dans la preuve native MCP
et le checkpoint. Le résultat destiné au modèle porte un code `execution_scope_*` et
`retryable=false` : changer d'arguments ou d'outil ne résout pas ce refus. Une cible absente
requiert un amendement explicite du travail racine ; un périmètre périmé impose sa relecture
et une replanification. Le modèle peut poursuivre le travail indépendant autorisé ou signaler
`BLOCKED`. Aucun droit n'est ajouté depuis le plan et aucune attente humaine n'est créée
automatiquement par ce diagnostic.

Une demande d’autorisation suspend l’appel avant effet. Le checkpoint v5 conserve les requêtes
différées Rig Core et leur identité ; l’accord reprend cet appel sans nouvelle décision du
modèle. Le résultat v2 expose `waiting_for_authorization` et les UUIDs exacts. La tentative
Travail libère son lease pendant l’attente ; les rounds texte et voix exposent aussi cette
disposition. Les harnais gérés conservent leurs callbacks dans un acteur runtime et valident
le protocole d’autorisation avant de démarrer un ancien SDK. Une issue inconnue interdit le
rejeu automatique. Le résultat est sérialisé en mode JSON avant écriture JSONB, y compris
les UUIDs des demandes d’accord ; le rechargement conserve leur identité.
Voir [0153](../../../../_bmad-output/decisions/0153-common-action-authorizations.md).

Les arguments ayant reçu un `RetryPromptPart` restent complets ; seuls les appels ayant un
résultat d’outil réussi sont éligibles au compactage des arguments. Une erreur explicite
renvoyée comme résultat conserve également les arguments nécessaires à sa correction.
Les marqueurs d’omission de
l’historique sont refusés dans les mutations de fichiers. Une reprise transmet aussi le
contexte actualisé, y compris les résultats enfants et les nouvelles consignes, sans rejouer
les effets achevés. Chaque résultat enfant porte son URI propre, même avec un libellé identique.
Le réveil du parent et les marqueurs de consommation des résultats sont enregistrés ensemble.
Avant une délégation, les références documentaires explicites sont vérifiées pour le
destinataire ; `document_access="write"` demande aussi la vérification du droit d’écriture.
Ce contrôle ne partage aucun document. Une décision d’autorisation prise par API est reflétée
dans l’interaction Chat, avec sa résolution effective.

Lors de l’admission d’un travail depuis une conversation, les reçus réussis de création de
Documents du tour courant complètent le contexte de préparation, y compris après un accord.
Le harnais les relit dans son checkpoint ; une simple suggestion de l’agent ne suffit pas.
Ils identifient les documents à reprendre sans autoriser de travail supplémentaire : la demande
humaine courante, le périmètre, les ACL et l’accord d’écriture restent contrôlés séparément.
Voir [0250](../../../../_bmad-output/decisions/0250-current-document-receipts-for-task-admission.md).

Pour les mises à jour de documents dans un dossier identifié par le contexte, la préparation
retient l’URI du dossier ; chaque édition vérifie ensuite l’appartenance actuelle et les droits.
Si une citation de contexte est reformulée mais conserve la cible exacte déjà vérifiée, le serveur
remplace la reformulation par cette URI source. La citation de la demande humaine reste exacte ;
aucune cible ne provient des seules suggestions de soumission. Voir [0206](../../../../_bmad-output/decisions/0206-contextual-task-write-targets.md).

La frontière MCP commune retire les clés inconnues de premier niveau d’un schéma fermé
avant validation et autorisation. Le résultat ajoute un avis `galaris.tool-arguments/v1`
sans les valeurs ignorées ; la projection Rig Core le transmet au modèle et le checkpoint
le conserve. Rejouer cette réponse ne réexécute pas l’effet. Paramètres obligatoires, valeurs,
objets imbriqués et schémas ouverts ou composés gardent leur validation habituelle.
Voir [0164](../../../../_bmad-output/decisions/0164-tolerant-tool-arguments.md).

Après persistance d’un round texte en `SUCCEEDED`, le scheduler marque les incidents LLM et
outils de ce round comme récupérés, sans supprimer les erreurs ni résoudre le motif agrégé.
Attente d’accord, interruption, remplacement, perte de lease, annulation, échec et livraison
incertaine restent distincts d’une réussite durable.

Le chat et la fiche travail réhydratent `POST /work/activity` à l’ouverture et à la reconnexion,
puis partagent les abonnements aux runs actifs. La projection commune expose état opérationnel,
pause demandée ou acquittée, attentes, dernière tentative et prochaine reprise. `work_get` expose
également cette activité pour les travaux actives et terminales. Le résultat terminal reste
autoritaire, et la façade rejette les événements tardifs avant leur publication.

Les conversations affichent les fragments de texte immédiatement. Les vues travail attendent
la clôture des blocs (`AIMessage.stream_complete`) pour afficher leur texte ou réflexion ;
les états et résultats d'outils restent actualisés pendant l'exécution. Les anciens drivers
sans marqueur attendent l'opération suivante ou le résultat terminal, et les vues par appels
LLM attendent `completed_at`. Les fragments internes restent disponibles aux gardes et
checkpoints. Voir [0087](../../../../_bmad-output/decisions/0087-task-activity-snapshots.md).

Le checkpoint visuel `WorkAttempt.data.live_activity` est limité à 40 messages de 4 000 caractères,
sans prompts. Les arguments et retours structurés d’outils disposent chacun d’un aperçu de
4 000 octets maximum, avec masquage des clés de secrets et indication de troncature. Le flux
Travail autorisé conserve les mêmes détails, y compris à la reconnexion. Une écriture JSONB indépendante préserve les reçus
et checkpoints d’effets. Le harnais personnalisé peut sélectionner les appels LLM corrélés avec
`streams_ai_messages=false` ; les harnais intégrés conservent leurs messages natifs. Le frontend
signale la limite de 500 appels chargés et n’additionne pas les deux sources.

La fiche montre la demande initiale conservée à l’admission des nouveaux travaux, la provenance
et les ressources/reçus enregistrés. Les travaux historiques ne sont pas rétroactivement réécrites.
La fiche travail et le détail du round affichent aussi la mise en file et la borne maximale
d’attente avant la première prise en charge. Une préparation d’objectif n’est affichée que
lorsqu’elle a eu lieu, par exemple pour une commande Chat directe. `Work.data._startup_timing`
conserve les horodatages UTC observés ; `WorkAttempt.data.claimed_at` conserve l’heure réelle de prise en
charge, indépendamment du début de transaction PostgreSQL. Le dernier horodatage d’admission
précède l’INSERT/commit : l’intervalle suivant inclut donc cette persistance et les éventuelles
pauses, et ne prouve pas une saturation du scheduler. Seule la tentative numéro 1 compte ;
les reprises et mises à jour ne réinitialisent pas ces mesures. Toutes les insertions ORM
enregistrent aussi la mise en file dans `Work.lifecycle_timing`, colonne nullable distincte des
données métier. Les changements de phase, bail, pause et backoff cumulent les intervalles
par état et phase, sans modifier les décisions du scheduler. La projection indique depuis
quand ces cumuls sont observés ; une pause pendant un bail actif reste du traitement jusqu’à
la libération du bail. Le temps après expiration d’un backoff redevient du temps en file.
Pour les travaux historiques, la façade LLM récupère les heures réelles des appels persistés,
y compris la préparation lorsque son round appartient sans ambiguïté à une seule travail.
Elle ne fabrique pas une heure de claim depuis `created_at` ou `updated_at`. Les vues présentent
les intervalles disponibles avec leur source plutôt que des cases « non mesuré ». Les requêtes
sont groupées sur les seules travaux autorisées. Les appels servent également à mesurer la
première sortie utile : texte non vide ou outil observé dans le journal, hors raisonnement
et décisions internes. Travail et Conversation séparent le temps dans les appels LLM et les
intervalles non attribués entre appels ; les appels simultanés comptent une seule fois.
Les travail ajoutent le délai depuis leur admission et leur première prise en charge. Sans
journal ou fin d'appel probante, la mesure concernée reste inconnue. Ces temps serveur ne
mesurent ni le rendu client ni la livraison au destinataire.
Voir la [décision 0087](../../../../_bmad-output/decisions/0087-task-activity-snapshots.md) pour les bornes,
la réhydratation et la distinction avec le futur contrôle générique des effets.

## Autorité du demandeur

Une connexion personnelle `openai-chatgpt` requiert un titulaire Galaris actif.
Le catalogue peut désigner un modèle commun. La façade LLM retrouve alors
la connexion du demandeur et vérifie ses droits avant chaque appel. Pour le
Chat privé, elle contrôle le salon, ses participants, les messages entrants
et le bail du tour. La préparation de `@exec` vérifie le message d’origine et
le rôle du demandeur. Pour un Travail, elle contrôle le demandeur, la tentative,
le bail et les origines du Travail. Une origine Mail ou Messenger externe dans
cette lignée interdit l’utilisation de la connexion personnelle.
Un Goal conserve le demandeur de son référent au fil des cycles. Enfants,
délégations, Processes et harnais conservent cette autorité sans accepter un
identifiant déclaré par le runtime. Sur une instance mono-utilisateur, le
repli sur le seul titulaire pour les travaux internes sans auteur explicite
ne s’applique jamais aux origines Messenger.

Le mode de facturation sert uniquement à calculer les coûts. Il ne détermine
ni le choix du modèle, ni les outils, ni le contenu envoyé au fournisseur.
Pour les appels gérés par Rig, la façade fige le même usage dans le profil
secondaire de l’agent, ou dans le profil de secours global si le secondaire
est absent. En cas d’épuisement du quota, le modèle de secours reprend le
tour avec les outils autorisés et les résultats déjà obtenus. Chaque appel
physique possède son propre reçu. Un effet déjà enregistré n’est pas rejoué.
La décision SystemOne conserve sa propre sélection de modèles. Pour Mail,
le champ `mail_profile_routing` signale dans le Travail si le traitement
a utilisé le profil de secours ou s’il est bloqué. Les anciens motifs de
refus restent lisibles sans exposer le mode de facturation.

Ce flux explique le chemin commun d’un travail, indépendamment du runtime concret. Le control plane
texte de `app.conversation` possède un contrôleur interne distinct ; les conversations vocales
temps réel conservent leur chemin spécifique sans travail.

```text
Work PostgreSQL ── app.work scheduler/agent_adapter ──► AgentWorkPort
       │                                                │
       └──────────────► app.agent facade ◄──────────────┘
                              │
               dispatcher + politique du driver
                              │
                  planner éventuel
                              │
             providers de contexte communs, fail-open
 historique gouverné si requis + Working Set courant
                              │
             modèle et stratégie résolus une fois
                              │
                 AgentRunRequest local
                  ├─ AgentRunControl local
                  └─ enveloppe V1 validée
                      ┌───────┴────────┐
                      ▼                ▼
       app.harness           app.harnesses
 Rig / Claude Agent         OpenAI Messages externe
                      └───────┬────────┘
                              ▼
              messages* + ExecutionResult unique
                              ▼
               application puis persistance durable
```

## Mémoire du harnais Claude embarqué

Un travail ou une session Deep utilise la Console SSH active de son agent pour conserver
les notes Markdown natives de Claude. File Sharing restaure l'instantané chiffré de
`console://.claude/memory/` dans le répertoire temporaire du SDK. La portée du fichier
associe l'agent et le demandeur authentifié ou le contact connu. Claude utilise ces
notes pour ses méthodes de travail et conventions techniques. Les outils de fichiers
natifs accèdent uniquement aux notes Markdown de ce répertoire.

Claude reçoit aussi un rappel Galaris avant l'inférence. En Deep, le serveur résout le
contact du demandeur, injecte les extraits autorisés dans le prompt système et envoie
le message tel quel. Les recherches sur `memory://` et les enregistrements explicites
utilisent la même portée de contact. Le transcript chiffré reste propre à chaque session
Deep. Voir la [décision 0332](../../../../_bmad-output/decisions/0332-embedded-claude-console-memory.md).

## Propriétaires des décisions

| Décision | Propriétaire |
|---|---|
| Phase, lease, tentative, pause, reprise | `app.work` |
| Driver disponible et descripteur | registre `app.agent` |
| Route EXEC/PLAN et effort | dispatcher `app.agent` borné par la politique du harnais sélectionné |
| Activation du planner | `DriverPipelinePolicy` |
| Tous les usages LLM | niveau texte ou colonne spécialisée du profil effectif, sauf surcharge durable de raisonnement portée par le travail |
| Modèle standard/high | resolver `app.agent`, une fois par run |
| Session conversationnelle | projection du journal `app.messenger` |
| Rappel de mémoire durable | `app.memory`, ACL et budget avant le driver |
| Ressources actives du travail | Working Set racine possédé par `app.work` |
| Adaptation au runtime Rig Core | `app.harness` |
| Adaptation aux Harness réseau | client commun `app.harnesses` |
| Claude Agent | SDK embarqué dans `app.harness` |
| Validation du stream et application du résultat | façade `app.agent` |
| Projection d'un résultat terminal dans une conversation | `app.conversation` |

`app.work` ne choisit ni le driver, ni le modèle, ni l’activation des aides. Un driver ne
recalcule pas ces décisions après réception de l’`AgentRunRequest`.
Les tours conversationnels et vocaux sans travail ne dépendent pas du catalogue de harnais
externes. Pour le travail durable, une affectation externe autorise un seul run à la fois et le
contrat d’autorisation vérifie l’agent, l’affectation et la tentative avant d’admettre les effets.
Voir [0304](../../../../_bmad-output/decisions/0304-runtime-llm-call-attribution.md) et
[0327](../../../../_bmad-output/decisions/0327-embedded-conversation-inference-origin.md).

Le catalogue `app.harnesses` ne contient que les configurations OpenAI Messages réutilisables.
Une sélection devient directement disponible sans provisionner de conteneur. Désactiver ou
supprimer un endpoint le détache des agents concernés, sans arrêter le service distant.

La fiche Agent inspecte les travaux racines non terminales avant ce changement. Lorsqu'elles sont
en pause, elle les nomme, explique qu'une terminaison forcée les marquera en erreur et demande une
confirmation explicite avant d'exécuter cette commande puis de reprendre la sauvegarde. Les travaux
actives ne sont jamais terminées automatiquement ; elles restent signalées comme bloqueurs jusqu'à
leur fin.

## Séquence nominale

1. Le scheduler réclame un travail éligible avec un lease durable et crée un `WorkAttempt`.
2. L’adapter convertit les données persistées en contrat agentique sans exposer SQLx au driver.
3. Le dispatcher construit les couples route/effort déclarés par le harnais sélectionné, applique
   les contraintes et n'appelle un modèle que s'il reste plusieurs choix. Un choix unique est
   déterministe ; des contraintes incompatibles échouent, même sans modèle configuré. La décision
   et la liste des choix sont persistées. Il distingue la difficulté de la décomposabilité :
   une opération explicite, bornée, mécanique et simplement vérifiable reste en `EXEC standard`,
   y compris lorsqu'elle emploie plusieurs outils ou applique une action destructive déjà autorisée.
   Le risque détermine les garde-fous, pas l'effort. Un livrable cohérent réellement complexe et
   produit par plusieurs passes de recherche, construction, vérification et livraison reste en
   `EXEC high`. `PLAN` exige plusieurs unités de travail
   indépendamment exécutables dont les résultats durables gagnent à être coordonnés, même avec
   un objectif commun, un suivi partagé et un ordre séquentiel. Chaque unité doit pouvoir être
   terminée, vérifiée et reprise séparément ; les chapitres et passes d'un même document ne
   suffisent pas, même sauvegardés séparément. Si la séparation ou le bénéfice de coordination
   est incertain, `EXEC high` est préféré. Un choix forcé explicite est honoré
   sans réévaluation cachée.
4. Le planner s’exécute si le dispatcher a retenu cette route parmi les capacités
   du harnais. `EXEC high` exécute directement.
   Le planner reçoit tous les noms du catalogue MCP effectif, sans
   plafond global, puis un top-k hybride détaillé calculé après filtrage des droits. La version
   du catalogue est persistée avec le plan et chaque identifiant choisi est validé contre elle.
   Le palier de modèle et son `reasoning_effort` sont deux réglages indépendants du profil LLM :
   le couple est résolu et figé dans l’identité du run avant l’entrée dans le driver.
   L’échelle canonique est `none`, `low`, `medium`, `high`, `xhigh`, `max`; une valeur absente
   signifie « automatique ». La valeur historique `minimal` est normalisée en `low` et n’est plus
   émise. Les bridges et harnesses gérés adaptent cette échelle lorsque leur runtime emploie des
   niveaux différents.
   Un travail peut toutefois porter un `reasoning_effort_override` explicite, choisi à l’admission
   Chat avec `@effort`. Cette commande implique directement `@work`, tandis que `@work` seul
   conserve l’effort de raisonnement du profil. Les deux tags de contrôle sont retirés du texte
   visible et leur intention est transportée dans les métadonnées serveur. La valeur durable a
   priorité sur chaque niveau texte du profil
   pour la construction de l’objectif, le dispatcher, le planner, la synthèse et
   l’exécuteur. Elle est héritée par les descendants planifiés ou délégués ; elle ne modifie ni
   l’effort d’exécution `standard`/`high`, ni les usages spécialisés image, audio ou vectoriels.
   Une fois `PLAN` sélectionné — automatiquement pour plusieurs unités réellement décomposables ou
   explicitement par le créateur — le planner produit le squelette du plan en une seule passe.
   Il privilégie une séquence complète répétée par élément indépendant : chaque fichier à traiter
   reçoit un travail qui lit, transforme, écrit, vérifie et consigne son résultat. Un travail cohérente
   unique reste une feuille, même complexe ou explicitement en PLAN ; ses phases, chapitres,
   composants et fichiers d'implémentation ne sont pas des unités autonomes. Le forçage PLAN
   change l'orchestration, jamais le résultat demandé en simple rédaction d'un plan.
   Une feuille déclarée `item_work=mechanical` peut regrouper au plus cinq éléments connus
   pour des opérations triviales et déterministes avec vérification simple du lot, sans découverte.
   Le travail substantiel par élément (`substantial` par défaut), les lots plus grands ou de
   taille inconnue exigent une décomposition. Cette règle ne modifie pas l'activation de PLAN.
   Pour les collections, un travail de découverte prépare un inventaire Dataset complet et borné.
   Le serveur vérifie son reçu et ses ACL, fige les éléments et développe un travail par élément,
   par vagues limitées. Les workspaces et leurs documents restent séquentiels : l'ordre demandé
   ne justifie jamais de fusionner une collection entière dans une feuille. Réessayer conserve
   les succès, l'inventaire et les journaux d'effets, puis reprend l'élément en échec.
   Voir [0140](../../../../_bmad-output/decisions/0140-progressive-plan-collections.md).
   Cette politique vient du Param Markdown `ai.planner-system-prompt`, également copié dans les
   datasets Planner du Lab. Ce prompt inclut les règles de découpage et de clarification.
   Le serveur fournit les limites effectives et la disponibilité de la clarification.
   Chaque mécanisme texte lit son niveau partagé dans l’unique profil effectif de l’agent :
   `ultra-low` pour Dream, `low` pour le dispatcher et la conversation rapide, `standard` pour
   l’exécuteur et le suivi des Goals, `high` pour l’exécuteur high, le planner et le Lab.
   `Agent.profile_id = NULL` sélectionne
   le profil courant ; un identifiant renseigné sélectionne exclusivement ce profil et une colonne
   vide n’en consulte aucun autre. Le modèle du planner est réutilisé pour sa synthèse finale.
5. Les providers enregistrés composent la session, le contexte partagé et leurs métadonnées. Le
   contexte Messenger est figé à la position du message déclencheur et hérité par chaque feuille du
   plan ; les messages plus récents ne peuvent donc pas modifier rétroactivement une exécution déjà
   admise. Le journal canonique reste la source de vérité. Un travail issue du control plane
   conversationnel conserve le message déclencheur et ses métadonnées serveur dans `Work.data`,
   mais ne duplique plus l'historique complet dans `Work.messages`. Si l'admission a déjà produit
   un objectif autonome, le dispatcher reçoit directement ce libellé et cet objectif ; les
   providers ne relisent plus la session Messenger, Memory ou la continuité historique consommées
   par cet appel. Le contexte de salon et d'interlocuteur reste déterministe dans `Work.data` et
   `messaging_context`, tandis que le Working Set et les apports du plan et du harnais
   peuvent encore enrichir le travail courant. Pour les autres travaux, le provider Memory reçoit des
   identifiants structurés afin qu'un nom inclus dans la requête ne serve jamais de frontière d'identité. Pour
   une tâche humaine, le rappel réunit les mémoires non conversationnelles et celles du contact
   courant, tout en excluant celles des autres contacts ; le Topic assigné au travail est
   délibérément ignoré comme frontière dure, mais le rappel peut inférer un prior thématique
   additif depuis la requête. Les libellés du contact ne diluent pas la requête sémantique. Le
   brief automatique injecte directement le top-k borné déjà fusionné entre les rangs
   lexicaux, vectoriels et graphiques, sans second seuil absolu.
   Une défaillance locale
   est consignée mais ne bloque pas le travail. Le provider Working Set lit en plus le registre de la
   Travail racine et injecte les références exactes des ressources actives. Pour les documents,
   il vérifie les droits courants de l'agent exécutant avant de transmettre les références et
   indique le droit de lecture ou d'édition. Le registre reste commun à l'arbre et les
   ressources présentées éclairent la mission assignée sans créer d'obligation documentaire.

   Hors admission à objectif autonome, les providers publient aussi des candidats structurés non
   conversationnels pour une origine
   Messenger humaine. Le compositeur les déduplique, les classe et les borne, fusionne les
   ressources partageant la même URI canonique, puis fige sur la racine une capsule par contact
   exact avant le dispatch. Elle réunit travaux récentes, ressources de leurs Working Sets et
   mémoires scellées au contact, sans jamais filtrer par Topic. L'historique Messenger reste la
   projection native distincte et ses messages n'entrent pas dans cette capsule. Les enfants et
   retries relisent le manifeste ; seul le Working Set courant continue d'évoluer. Sans contact
   prouvé, la room collective n'est pas utilisée comme repli. Une conversation directe, y compris
   une session audio temps réel, ne possède pas de travail racine où figer une capsule : les
   providers recherchent alors les documents récents des travaux et des rounds terminés de cet agent
   et de ce contact, rendent leurs URI `document://` dans la section de continuité de la session et
   excluent les fichiers temporaires ainsi que le texte libre non vérifié. Les travaux liées
   présentées au contrôleur conservent toutes les entrées actives ou à venir, les pauses humaines
   âgées d'au plus 24 heures et les deux dernières terminales si elles ont moins d'une heure. Chacune
   expose sa date locale de création et `state_since`, fondé sur la dernière mise à jour avec repli
   sur la création, avec un objectif limité à 250 caractères. Le prompt distingue cette section
   `Continuity context` du rappel durable rendu
   sous `Long-term memory`.
   Le catalogue des Processes affectés suit une règle distincte : tous sont injectés jusqu’à dix ;
   au-delà, exactement les dix plus pertinents pour la demande courante sont retenus par classement
   sémantique multilingue avec repli lexical, sans seuil. Un Process correspondant a une priorité
   absolue sur l’admission d’un travail.
6. Le resolver fige le modèle, la cible, ses capacités effectives, les limites, le contexte de
   trace et l'`AgentRunContext` dans l’`AgentRunRequest`. Le snapshot canonique de l’agent — nom,
   genre, poste, personnalité et fiche de poste — est rendu dans le socle du prompt système de
   Travail. Il gouverne notamment le style, les choix rédactionnels, l’auteur et les éventuelles
   préférences explicites de signature du contenu produit. La façade lie le `run_id` logique à la
   tentative courante, puis valide sa projection `AgentRunEnvelopeV1` sérialisable et sans secret.
   Cette enveloppe transporte le prompt système complet vers les harnais réseau ; Internal et
   Hermès reconstruisent le même arbre depuis le même snapshot avant leurs ajouts runtime.
   Les callbacks de progression, checkpoint et projection d'événements restent isolés dans
   l'`AgentRunControl` local.
   Un `LLMCall` est une trace d'inférence bas niveau, indépendante de la notion de Harness. Un
   appel conversationnel direct porte son `ConversationRound` sans travail ; un appel de travail porte
   le travail et sa tentative ; lorsque ce travail provient du control plane conversationnel, le même
   appel conserve cumulativement le travail, la tentative et le round d'origine. Le round exprime la
   provenance conversationnelle tandis que le travail et sa tentative restent propriétaires de
   l'exécution et de son accounting. Le Harness ne reçoit que l'identité de travail et de run ; le
   service LLM redérive le round côté serveur, recoupe le lien durable `ConversationWorkLink` avec
   le `conversation_round_id` figé dans les données de travail et refuse toute divergence. Le champ
   `purpose` distingue notamment `agent.dispatch`, `agent.planning` et
   `agent.exec`, indépendamment du Harness concret.
7. La façade invoque le driver enregistré, normalise son mode streamé ou non streamé, impose le
   résultat terminal unique et projette les événements sémantiques dans la timeline de la
   `WorkAttempt`. Les deltas de tokens ne sont pas persistés. Un garde-fou commun observe les
   blocs de réflexion et le texte généré : au-delà de 30 répétitions consécutives d'un même motif
   de 128 éléments lexicaux au maximum (y compris un motif fragmenté par le transport),
   sans activité d'outil, il ferme le stream. Le harnais interne intercepte ce motif avant
   la façade, retire le raisonnement répété du contexte et avertit le modèle pour qu'il
   change d'approche avec ses outils autorisés. Deux récupérations au maximum partagent
   le budget initial et le journal d'effets ; elles ne relancent pas les écritures acquises.
   Une boucle persistante termine avec un diagnostic d'inachèvement. Les autres drivers
   conservent l'arrêt terminal du garde commun. Voir [0176](../../../../_bmad-output/decisions/0176-guided-reasoning-recovery.md).
   Les surfaces live Conversation et travail partagent strictement le même contrat de contenu :
   chaque interaction est un `AIMessage`, leur accumulation est un `AIResult`, et le résultat
   terminal autoritaire est encore un `AIResult`. Les enveloppes WebSocket peuvent ajouter des
   signaux de contrôle ordonnés (`started`, `reset`, `finished`), mais ne définissent jamais un
   second DTO de message, ne reconstruisent jamais un faux flux depuis le texte terminal et ne
   mélangent jamais les blocs `thinking` à la réponse conversationnelle visible.
   Un endpoint externe peut produire des événements sémantiques compatibles avec le client.
   Le harnais interne applique le même invariant terminal. Les deltas avant un appel
   d’outil restent visibles comme progression. Seul le résultat terminal clôt le tour.
   Le fournisseur et le modèle déterminent le protocole et les paramètres transmis.
8. Le résultat structuré est appliqué au contrat de travail, puis le port de Work persiste la
   transition et les données produites.
9. Les observers terminaux inscrivent uniquement les projections déterministes nécessaires. Aucun
   driver ni Harness ne transforme implicitement le texte terminal en envoi Messenger : il rend
   l'`ExecutionResult` et conserve seulement le contexte de room nécessaire aux pièces jointes,
   interactions et outils explicitement appelés. Pour un travail issue d'un round texte,
   `app.conversation` garantit la projection du résultat dans Messenger et la saute lorsque le
   résultat terminal contient déjà une preuve de livraison réussie. Un travail Messenger directe sans
   lien conversationnel doit effectuer tout envoi demandé par un outil explicite. La recherche de
   nouveaux souvenirs dans les travaux appartient au scanner opportuniste `app.dream` et ne s'exécute
   pas sur ce chemin.
10. Le scheduler clôt la tentative, libère le lease et programme éventuellement la suite.

La notification terminale sépare le texte requis des pièces jointes facultatives. La découverte,
le transfert et l'enregistrement de leurs reçus peuvent échouer sans bloquer le texte ; leur
préparation est bornée à 15 secondes pour préserver le bail de notification. Les références
d'une pièce jointe non confirmée restent dans le texte. Un résultat exact déjà livré à la room
n'est jamais renvoyé, même si des pièces jointes manquent encore. Une erreur du transport du texte
reste une livraison `UNKNOWN` sans rejeu automatique, afin de préserver la protection contre les
doublons ; les erreurs annexes seules ne produisent pas cet état.

## Identité, enveloppe et timeline du run

`AgentRunIdentityV1` distingue quatre niveaux qui ne doivent pas être fusionnés : le travail durable,
sa tentative liée au lease, le run logique conservé lors d'une reprise compatible et l'identifiant
opaque éventuellement attribué par le runtime. Une reprise du même objectif avec le même driver
conserve le run logique ; un changement de driver crée une nouvelle identité.

`AgentRunEnvelopeV1` est la future frontière de transport. Elle ne contient ni configuration
secrète du driver, ni connexion SQL, ni fonction de rappel, ni chemin hôte. Les ressources y sont
référencées par URI canonique et les champs variables sont bornés. `AgentRunRequest` demeure le
contrat local afin que les drivers actuels conservent leur control plane sans le rendre
transportable par accident.

La timeline durable est une projection bornée dans `WorkAttempt.data`. Elle conserve les
identifiants, la séquence, le type d'événement, les résumés d'outils et le résultat terminal compact,
avec l'usage normalisé lorsqu'il existe. Le `ExecutionResult` porté par le travail reste la source de
vérité complète ; une erreur de projection de timeline ne transforme jamais un effet externe réussi
en échec rejouable.

## Checkpoints, effets et concurrence

Le checkpoint interne version 5 journalise chaque appel avant son exécution, puis son résultat,
et conserve les appels en attente d'autorisation avec leurs identités d'origine.
Les outils inconnus sont considérés non idempotents et exclusifs. Les annotations MCP standard
`readOnlyHint` et `idempotentHint` d'un serveur externe complètent la politique des outils natifs,
sans jamais rendre rejouable un outil marqué destructif. Une lecture ou une opération
idempotente peut être réessayée après interruption. Seuls les outils marqués `safe` peuvent
partager une fenêtre de concurrence bornée. Après remplacement du bail, le harnais reprend
l’appel MCP suivi dont l’envoi n’a pas été admis avant toute nouvelle requête au modèle.
Un appel non idempotent pris
en charge sans reçu exige une réconciliation.
Le helper console v2 peut fournir cette résolution par un reçu distant lié à l’UUID enregistré
avant lancement. Une tentative de réconciliation reste bornée et conserve la même cible SSH.
Les retries manuels préservent le journal, et une tentative remplacée ou expirée ne peut plus
écrire de checkpoint. Le dernier état est également archivé dans `WorkAttempt.data.agent_checkpoint`.
Voir [ADR 0093](../../../../_bmad-output/decisions/0093-tool-outcome-evidence-and-console-recovery.md).
Une ancienne classification conservatrice peut être réparée à la reprise lorsque le contrat natif
courant déclare désormais explicitement le même outil `read` ou `idempotent`; l'appel interrompu
est alors fermé comme retryable. Un effet inconnu ou non idempotent sans preuve reste bloqué.

La barrière d'exécution laisse plusieurs lecteurs sûrs progresser ensemble, mais donne la priorité
à un writer en attente et restitue les résultats au modèle dans l'ordre d'invocation. Cette
politique reste volontairement pessimiste : déclarer une fonction sûre est une décision de contrat,
pas une inférence depuis son nom.

Un travail Claude conserve le plafond d’outils fixé à l’admission de son run. Chaque appel
admis en exécution réserve un emplacement dans le checkpoint, y compris une lecture. La
reprise hérite du compteur et du plafond. La reprise de l’appel original et la continuation
après accord humain utilisent la réservation initiale.
Les admissions conversationnelles historiques de Claude conservent ces valeurs sur la tentative
du round ou sur la soumission Deep.

Claude restitue au modèle les erreurs des outils MCP externes déclarés en lecture seule.
Le serveur revérifie `readOnlyHint` avant l'appel. Une annotation `destructiveHint: true`
impose le journal d'effets, même si l'outil se déclare aussi en lecture seule.
En reprise, le catalogue des Services et les lectures de compétences restent consultables
avec les droits actuels, même si un ancien checkpoint les avait classés comme des effets.
Ces lectures consomment le budget d'outils normal et ne contournent pas un effet à réconcilier.

Avant chaque requête modèle, l'historique est compacté selon la fenêtre de contexte résolue. Les
paires appel/retour d'outil restent des unités atomiques et les éléments les plus récents sont
conservés dans le budget restant. Les arguments JSON d'un appel d'outil restent structurellement
valides : la compaction borne leurs valeurs volumineuses sans supprimer les champs requis.
L'adaptateur Chat historique résume localement les résultats
anciens volumineux avec leur empreinte. Le harnais interne conserve les contrôles d’issue,
de pagination et de révision dans des aperçus JSON valides et bornés, y compris les collections
de petites valeurs. Un retour récent trop volumineux pour le contexte reçoit également un
aperçu explicite. Les résultats originaux et identités d’appel restent conservés ; un aperçu
ne prouve ni une source vide ni une lecture en échec et son marqueur interdit une écriture
accidentelle du contenu abrégé. Voir [0103](../../../../_bmad-output/decisions/0103-tool-errors-return-to-agent.md).
Lorsque la politique du fournisseur le permet (OpenAI/Codex
et xAI), l'adaptateur Responses appelle `/responses/compact` sur le préfixe ancien, conserve les deux
derniers blocs atomiques et réinjecte l'élément chiffré. Les autres politiques Responses utilisent le
bornage local. Les options de stockage, de résumé, de contexte et de replay du raisonnement sont
elles aussi propres à chaque politique. Si la compaction native échoue, le bornage local reste le
repli explicite.

## Usage et coût

Les drivers rapportent un `AgentUsage` commun : tokens d'entrée et de sortie, cache, raisonnement,
requêtes, appels d'outils et coût. Chaque dimension porte une qualité explicite. Le harnais interne
normalise l'usage Rig Core ; Hermès agrège ses appels LLM corrélés via le gateway Galaris et
marque les dimensions absentes comme `partial` ou `unknown`. Le client commun des harnais réseau
gérés agrège de la même manière les `LLMCall` du `run_id` pour Claude Agent, DeepSeek et Codex ; la
télémétrie propre au runtime ne sert que de repli lorsqu'aucun appel corrélé n'existe. Le coût exact
remonté par le fournisseur prime sur l'estimation par tokens, afin de conserver les tarifications
dynamiques ou par palier lorsqu'elles sont exposées.

Chaque `LLMCall` conserve séparément dans `raw_response` le corps fournisseur décodé pour une
réponse ordinaire. Un stream Responses conserve uniquement la valeur JSON du champ SSE `data` de
son événement terminal (`response.completed`, `response.failed`, `response.incomplete` ou
`error`), sans les préfixes `event:` et `data:` ni séparateur SSE. Cette valeur porte l'état final
complet sans répéter les deltas ni les enveloppes intermédiaires ; un stream Chat Completions, qui
ne possède pas toujours d'objet final autonome, conserve toutes ses lignes SSE observées dans leur
ordre. Cette trace d'audit est capturée avant la normalisation en texte, raisonnement et appels
d'outils ; elle n'est ni reconstruite depuis ces projections, ni utilisée comme résultat métier de
le travail.

Quand une étape réussit mais signale une difficulté avec `BLOCKED:`, le plan conserve
son résultat et poursuit les étapes prévues. La synthèse indique les numéros des étapes
concernées dans un avertissement, également disponible dans `execution_result.metadata.warnings`.
Ce signal ne déclenche ni nouvel appel au planificateur ni répétition de l’action.
Les erreurs d’exécution, les annulations et les refus d’accès restent effectifs.

Lors d’un arrêt normal du worker Work, les appels Claude embarqués en cours peuvent
terminer. Le worker entretient leurs baux pendant cette attente et continue de traiter
les demandes d’annulation. Le worker suivant récupère les résultats enregistrés.

Les reçus des lectures de calendrier, des rappels, des recherches mémoire privées,
des documents natifs, des fichiers privés et des requêtes Data conservent l’observation
initiale. La livraison vérifie les droits actuels sur les ressources communiquées.
Une modification de titre, de classement ou de révision ne justifie pas à elle seule
de recalculer la réponse. Une nouvelle requête vérifie toujours la révision demandée.

Une action de clôture indépendante explicitement demandée, telle que la mise à jour d'un rapport
durable même en cas d'échec, utilise une feuille finale `run_after_failure=true`. Les autres
étapes dépendantes sont ignorées ; seules ces clôtures s'exécutent, avec les causes d'échec dans
leur contexte. `plan.failure_work_id` conserve l'échec pendant la clôture et après redémarrage.
La réussite du rapport ne transforme pas le plan en succès : la synthèse restitue le résultat
partiel, la cause et la décision attendue, puis le parent termine en `ERROR`. Aucune relance
des travaux échoués n'est automatique. Une reprise manuelle réarme les clôtures pour actualiser
leur bilan, préserve les autres travaux réussis et reprend au premier travail inachevé.

## Working Set et postconditions de livrable

Le Working Set est un registre versionné stocké dans `Work.data["working_set"]` sur la racine du
plan. Une entrée typée porte au minimum un rôle stable, un type de ressource, une référence exacte,
un état (`active`, `superseded`, `stale` ou `failed`) et le travail productrice. Il ne copie ni le
contenu d'un document ni les octets d'un fichier. Une nouvelle référence active pour un même rôle
classe l'ancienne comme `superseded` sans la supprimer ; les travaux délégués lisent et mettent à jour
le registre de leur racine sous verrou.

Après la réussite réelle d'un outil natif, `app.services.resource_effects` promeut son effet dans ce
registre. Le premier document créé reçoit le rôle `primary_working_document`; les créations
suivantes gardent chacune leur URI et un rôle de référence. Les étapes suivantes doivent les lire
ou les éditer par UUID. Les
écritures de fichier enregistrent l'URI provider exacte. Une livraison Messenger ou un upload
de partage produit séparément un `artifact` et un `delivery_receipt`; un message de succès textuel
n'est pas une preuve suffisante. Une erreur métier d'un outil fichier, document ou Messenger doit
remonter comme erreur d'outil et ne produit aucune ressource active.
Une mutation directement appliquée à l'URI durable exacte nommée par l'objectif constitue en
revanche le placement demandé : elle ne doit pas être recopiée artificiellement dans Messenger.
Pour un dépôt manipulé via `console://`, un `console_exec` terminé avec code zéro et contenant
`git push` inscrit un reçu durable `git_remote`; le texte de la commande sans résultat réussi ne
vaut jamais reçu. Le garde terminal corrèle chaque source produite à sa destination ou à son reçu :
livrer un autre fichier, copier seulement vers `console://` ou obtenir un exit code non nul ne
satisfait pas le contrat.

Chaque feuille matérialisée porte en outre `artifact_policy` (`none`, `intermediate`, `final`) et
`delivery_policy` (`forbidden`, `required`), normalisées par le serveur depuis les outils exacts du
plan. Ces politiques sont absentes du schéma d'entrée envoyé au modèle, mais restent sérialisées
dans les plans persistés et les réponses API. Une valeur explicitement fournie reste validée ;
masquer le champ ne relâche pas les contraintes sur les effets.
Une feuille intermédiaire ne reçoit aucun outil de livraison, même si le runtime souhaite
spontanément publier son fichier. Seule une feuille qui déclare explicitement un outil d'envoi ou
de partage peut produire l'artefact final et son reçu. L'envoi Messenger copie le fichier vers le
provider de destination sans supprimer sa source.

Le planner ne peut terminer un plan annoncé comme réussi si ses livrables exigent un document sans
document primaire, si un fichier produit n'a aucun artefact final actif, ou si un travail issue de
Messenger n'a aucun reçu de livraison. La récupération d'une exécution directe en échec avec une
réponse modèle vide exige un artefact livré et son reçu natif concordant. Une exécution directe
annoncée comme réussie conserve le résultat terminal de son driver, conformément à
[ADR 0101](../../../../_bmad-output/decisions/0101-dispatch-without-action-judgment.md).
Les feuilles d'un plan conservent les outils explicites de
messagerie, mais leur texte terminal n'est jamais envoyé automatiquement : seule le travail racine
porte la livraison automatique de secours. Un message de progression distinct ne vaut pas livraison
du résultat : le fallback est supprimé uniquement si le texte terminal exact a déjà été envoyé avec
succès par Messenger.

Le contrôle terminal rapproche l'artefact et son reçu par le travail productrice, l'URI source
et la destination réellement enregistrées. Un reçu d'un autre fichier, d'une autre destination
ou d'une autre travail ne valide pas le livrable. Les ressources périmées ou échouées ne prouvent
pas une production disponible. La mise à jour sur place exige l'URI entière nommée par l'objectif,
pas le préfixe d'un autre nom de fichier. La récupération d'une réponse modèle vide après livraison
utilise cette même correspondance ; elle conserve l'échec si les preuves ne concordent pas.
La livraison automatique appartenant à Conversation conserve son propre chemin après SUCCESS.

Si le dernier travail a produit un fichier vérifié mais s'est arrêté avant tout appel de livraison,
la racine conserve un marqueur `delivery_recovery` avec le chemin, la destination et la feuille
productrice. Un retry explicite rouvre uniquement cette feuille, conserve son journal d’effets puis
exécute directement l'unique outil natif autorisé avec ces arguments vérifiés, sans requête LLM.
Cette exécution déterministe réutilise la projection d'autorisation et l'enregistrement d'effets du
MCP. Une livraison déjà tentée sans reçu reste ambiguë et n'est jamais rejouée aveuglément. La passe
terminale déclenchée par un garde de budget
est, elle, strictement sans outils et limitée à une requête : elle rapporte les faits persistés sans
effectuer de nouveau travail.

Après trois résultats d’outil identiques consécutifs, le runtime interne demande au modèle de
changer d’approche, de relire les compétences pertinentes ou de vérifier les arguments. Il distingue
les erreurs répétées des appels réussis sans progrès. Tous les résultats du lot courant sont
conservés avant cette consigne ; les outils restent disponibles dans le même run et le même
budget. Si aucune alternative ne permet de continuer, l’agent explique les trois erreurs et
ce qui reste bloqué. Quand une preuve d'exécution native confirme un rejet de validation des
arguments, le harnais interne réutilise ce rejet si les mêmes arguments reviennent dans le run.
Un appel corrigé est exécuté normalement. Les permissions, conflits de révision et effets
incertains gardent leurs parcours de récupération. Voir [0103](../../../../_bmad-output/decisions/0103-tool-errors-return-to-agent.md).

Pendant un travail du harnais interne, une deuxième lecture consécutive de la même page
HTML révisée reçoit les arguments exacts de continuation, ou une confirmation de fin de
document. À partir de quatre lectures consécutives, le harnais arrête la boucle si l’agent
a encore relu la page après avoir reçu la consigne. Il attend la fin du lot d’outils courant. Le travail garde
ses résultats enregistrés et expose un échec sans relance automatique. Les retours dupliqués
dans le contexte du modèle gardent les coordonnées de lecture et le curseur. Un exemplaire
des blocs complets est conservé dans le budget de contexte.

## Tours conversationnels et sessions audio temps réel

Le streaming conserve la structure `AIResult → AIMessage → fragments`. Le `stream_id`
identifie une partie texte ou réflexion : les deltas enrichissent ce message, y compris
quand d'autres messages s'intercalent, tandis que les snapshots HTTP et terminaux remplacent
son contenu cumulatif sans le dupliquer. Le harnais interne publie la réflexion dès ses
premiers fragments et conserve les identités lors du regroupement temporel du texte.
Les cartes d'outils sont des mises à jour d'invocation, pas des fragments de texte :
`tool_call_external_id` (avec le numéro de retry éventuel), ou à défaut `stream_id`,
rapproche les événements live et les snapshots sans concaténer ni compter deux fois le résultat.
Hermès conserve cette identité depuis son historique et ses checkpoints. La projection terminale
Travail inclut les AIMessages avec un contenu borné et sans arguments ni résultats structurés ;
sa liste d'outils fait autorité, y compris pour les harnais sans identifiant d'invocation.
Deux appels distincts au même outil restent deux cartes, même si leur contenu est identique.
Hermès publie aussi ses blocs texte et `thinking` avec une identité persistée et
`stream_mode="snapshot"` : leur contenu cumulatif remplace le bloc déjà reçu par HTTP.
Le mode `delta`, conservé par défaut, ajoute uniquement le fragment reçu. Un résultat
terminal élimine les copies live surnuméraires des réflexions historiques ; le snapshot
HTTP d'un travail terminé applique la même réconciliation si l'événement terminal a été perdu.
Le scheduler conversationnel et les deux moteurs vocaux utilisent `ConversationRuntimeStream`
pour publier le même résultat vers Chat. Les tours audio diffusent donc leurs messages avant
la fin de la synthèse vocale. Chaque événement est ordonné par round, tentative et séquence ;
le client conserve les réflexions reçues et rejette les événements des anciennes tentatives.
Le flux reste éphémère ; la trace finale et les messages Messenger assurent la persistance.
Pendant le run, l'API d'activité fournit le snapshot courant pour réparer une reconnexion
ou une séquence manquante. Pendant une publication lente, les fragments simples d'un même bloc
identifié sont regroupés. Le serveur envoie le bloc cumulatif et sa séquence de départ
(`base_sequence`). Une rafale mixte conserve le snapshot complet. Le jeton de lease est vérifié à chaque
écriture critique, y compris lors de la finalisation après transport.
Voir [ADR 0062](../../../../_bmad-output/decisions/0062-identified-message-streams.md).

Un message humain Messenger est relié directement à un round de sa `Room` par `app.conversation`.
Son scheduler réclame le round seul et utilise le niveau texte `low` du profil effectif de
l’agent. Les nouveaux rounds utilisent Rig Core. Le harnais sélectionné exécute les travaux.
Les anciens tours sans checkpoint ni effet passent aussi sur Rig Core. Un tour avec des
effets ou un checkpoint est clos en conservant ses données. Le relais MCP contrôle
l’identifiant de l’appel, la tentative active et les droits du Service avant de transmettre une
lecture ou une action affichée dans le catalogue conversationnel. Un tour inventé dans la
réponse du modèle invalide ses appels d’outils et est retiré de l’historique renvoyé au fournisseur.
Une colonne vide est
une erreur de configuration et ne reprend ni l’exécuteur ni le profil courant lorsque l’agent a un
profil personnel. Le driver Hermès n’est jamais repris. Le toolset est une
projection dédiée : connexion active, fonction présente dans la liste de son Service, droits
effectifs et profil du runtime. La liste des Services intégrés est fixée par le code. Pour un
Service personnalisé, le catalogue et l'appel exigent une activation par fonction. Un
connecteur MCP externe dont la liste est vide n'est pas résolu.

Le SDK embarqué utilise le proxy Galaris pour les outils MCP externes. Leur exécution passe par
le journal d’effets et le contrôle du bail avant l’envoi. Le proxy garde les métadonnées
d’autorisation et de reprise dans Galaris. Les noms des fonctions natives leur sont réservés.

Lorsqu’une étape a une sélection d’outils, Claude voit au premier appel cette sélection et ses
outils complémentaires. `search_deferred_tools` recherche parmi les autres outils autorisés au
moyen du catalogue commun. `call_discovered_tool` utilise leur nom exact et leurs arguments.
La recherche et l’appel revérifient la visibilité actuelle. Le journal d’effets et la reprise
après accord utilisent l’identité de l’outil physique. Les résultats de recherche expirent à
la fin de la tentative.

Claude embarqué et Rig Core utilisent les mêmes affectations de compétences de bibliothèque
et personnelles. Claude reçoit les guides configurés en chargement immédiat dans le prompt
système. Ce prompt contient aussi le catalogue des compétences différées, que `load_capability`
charge par identifiant. `read_skill_file` lit une ressource ou une section Markdown d’une compétence chargée.
Chaque ouverture ou lecture vérifie les droits courants. À la reprise d’une session SDK,
Galaris conserve l’appariement des appels dans le transcript et remplace le contenu des anciens
résultats de compétence pour que le moteur puisse consulter le catalogue courant.

Une demande d’autorisation Claude bloque la prochaine inférence dès que l’attente est durable.
Le checkpoint associe l’appel d’outil à l’exécution et peut conserver la session SDK chiffrée.
La tentative qui reprend un accord revalide le bail et les droits courants, transmet l’opération
d’origine au Service, puis continue avec le reçu. Si la session SDK est indisponible, elle
reconstruit le contexte avec le message d’origine et les reçus antérieurs. Les pièces jointes
sont préparées si la reprise appelle de nouveau le modèle. Si un effet a été confirmé avant
l’échec de la réponse, le résultat conserve le motif d’échec et signale l’effet confirmé.
Les nouveaux appels modèle appartiennent à la tentative de reprise.

Dans Chat ordinaire, Rig Core stocke son journal dans le checkpoint chiffré du round. Un nouveau message peut
invalider son autorisation encore en attente. Une action déjà en cours se termine avant l’arrêt du
tour précédent. Les messages et les appels modèle gardent leur rattachement à leur round d’origine.

Le profil conversationnel du dispatcher répond directement aux humains et arbitre `EXEC`/`END`
pour un message émis par une autre IA. Ce `END` termine uniquement le round conversationnel sans
réponse ; `EXEC` lance toujours le contrôleur direct en effort `standard`. Ce profil n’expose ni
`PLAN`, ni effort `high`. `END` n’appartient plus au contrat actif du dispatcher de
Travail, limité à `EXEC`/`PLAN`. Les deux sorties structurées ne demandent aucune justification au
modèle : elles ne contiennent que les champs de routage nécessaires et sont bornées à 256 tokens.
Le champ historique de la décision durable reste réservé aux diagnostics et décisions
déterministes produits localement.

Le prompt système conversationnel est distinct de celui de l'executor, mais reprend son contrat
d'identité : nom, genre, poste, personnalité et fiche de poste. Il ajoute le contexte temporel et
social courant, l'inventaire natif autorisé et le catalogue compact des Process affectés à
l'agent. Il rend séparément les Services des connexions actives réservés au mode travail, sans répéter
ceux autorisés dans la conversation, et interdit d'en déduire une absence d'accès : si la demande
requiert l'un d'eux, l'admission par `work_run` est obligatoire. Ses règles
demandent une réponse immédiate pour le travail court ; un travail long lance d'abord un Process
correspondant avec `process_start_conversation`, ou crée sinon un travail avec
`work_run`, sans jamais attendre leur fin.

Pour le texte, les données du tour ont leur propre bloc `galaris_turn_context` côté
utilisateur. Il reçoit les Goals actifs du seul agent, les travaux et Process en cours,
les interactions, l'agenda, le rappel Memory et la continuité. Les messages admis
suivent le bloc et l'historique conserve ses rôles et pièces jointes. Le système
porte les règles et annonce les skills effectivement montés. Le snapshot est
une donnée bornée par ses sources. Il ne confère aucun droit.
L'exécuteur texte utilise le message admis dans son rôle utilisateur natif. Le garde
du tour ajoute un rappel borné seulement si ce message manque dans la requête au modèle.
Le texte et la voix par tours génèrent l'inventaire natif depuis le serveur MCP monté.
Chaque outil vérifie encore les droits et l'approbation au moment de l'appel.

Pour un humain, la porte de réponse retourne `EXEC standard` sans inférence. Si le profil
effectif configure Décision, le dispatcher préanalyse ensuite le message, ses pièces jointes,
les interactions en attente, les travaux actifs et le catalogue Process affecté. Deux choix
indépendants distinguent réponse ou suivi d'un travail existant, et nouveau processus à lancer.
Quand les deux catalogues sont complets et vides, les deux décisions valent `none`
sans appel au modèle.
L'exécuteur reçoit les références exactes et les états `not_evaluated`, `uncertain`, `none` ou
`selected` vers la fin de son prompt. Sans modèle, après échec ou sans conclusion suffisante,
il doit rechercher lui-même l'attente et choisir puis lancer le bon Process si nécessaire.
Un catalogue partiel ne permet pas d'affirmer qu'aucun Process ne convient. La préanalyse
n'exécute aucun effet et ne change pas le dispatcher des travaux. Les chemins vocaux directs
conservent cette responsabilité dans l'exécuteur. Voir l'[ADR 0194](../../../../_bmad-output/decisions/0194-conversation-decision-routing.md).
L'exécuteur décide d'utiliser un outil ou d'admettre du travail durable.
Le contrôleur ne juge plus une réponse réussie : absence d'admission, absence
d'outil ou formulation répétée ne provoquent aucune relance. Les erreurs d'exécution remontent au
scheduler, dont le budget et les protections contre les effets dupliqués restent applicables.
Le champ `requires_action` disparaît aussi du dispatcher de travail et du Lab. Les drivers interne
et Hermès acceptent un résultat réussi sans contrôle d'action ou d'artefact après réponse ; les
reçus d'effets et les reprises de livraison restent gouvernés par leurs contrats propres.
Une directive contenant `@work`, `@plan` ou `@effort`, quelle que soit sa position dans le message,
court-circuite plus tôt encore le dispatcher et le runtime conversationnels. Dans le Chat natif,
ces contrôles sont retirés du message visible et projetés en métadonnées avant admission ; les tags
encore présents sur les transports externes restent parsés de façon déterministe, puis l'opération
canonique crée un travail lié au round avant que sa confirmation ne soit publiée dans la room.
Le prompt demande préventivement une formulation nouvelle en une seule passe. Pour les pairs IA,
le dispatcher conserve ses limites anti-boucle et son choix `EXEC`/`END`. Il n'effectue aucun retry
de validation : une sortie structurée invalide déclenche immédiatement son fallback `END`.
Toute nouvelle racine, y compris celle demandée par `work_run`, passe néanmoins
par un appel structuré dédié au niveau `standard` du profil effectif. Cet appel reconstruit
directement le `label` et l'`objective` autonomes depuis la chronologie canonique, le tour gelé,
Memory, la continuité, les travaux liés, les URL et les pièces jointes. Les arguments du tool ne
sont que des indices et les références absentes du contexte sont refusées. Sa consigne système est
le Param Markdown administrable `ai.work-objective-system-prompt`. Le serveur injecte
séparément le salon, l'interlocuteur et les contrôles de dispatch. Il vérifie l'idempotence avant
l'appel puis la fraîcheur du round après celui-ci ; aucun objet intermédiaire n'est persisté.
Si la demande source cite déjà les messages courants à l'identique, le prompt renvoie à
cette citation. Les annotations distinctes restent dans la chronologie et les contrôles de
provenance utilisent toujours le contexte complet.
Ces directives ne font jamais planifier le contrôleur conversationnel : elles empruntent un chemin
déterministe `EXEC`, puis appellent l'opération canonique
d'admission avant tout runtime LLM conversationnel. Sur un travail durable, une directive de message
est une préférence négociée après résolution
des routes déclarées par `AgentDriverSpec.pipeline_policy`; elle ne peut donc pas activer une étape
que le driver n'expose pas. Seul un
`forced_route` de création explicite reste une contrainte stricte.

Une commande simple d'arrêt avec une cible active unique peut être exécutée avant le dispatcher
et le modèle conversationnel. Les demandes de renvoi de pièce jointe sont interprétées par le
modèle, qui choisit la ressource canonique et sa destination avant d'appeler un outil autorisé.
Le texte documentaire ne peut pas déclencher un envoi par détection de mots-clés.
Une panne du modèle dispatcher applique immédiatement la route de secours bornée :
`EXEC` pour un humain et `END` pour une IA. Les textes émis avant un appel d'outil
restent dans la trace d'audit mais sont retirés de la réponse Messenger ; seule la réponse produite
après le dernier effet réussi est visible.

Les interactions à options suivent la même séparation. Un numéro ou alias exact est appliqué sans
LLM. Une réponse libre non reconnue poursuit le flux conversationnel avec la projection des choix
en attente dans sa portée exacte. Le modèle conversationnel peut alors sélectionner exclusivement
une option persistée par `chat_choice_resolve`; il doit demander une clarification plutôt
que déduire un consentement ambigu. Lorsque le message réoriente le travail, il peut refuser
l'approbation devenue obsolète puis appeler `work_run` avec `AMEND_CURRENT` ou
`AMEND_QUEUED`. `app.work` reste seul propriétaire de l'interruption et de la reprise durable.

Dans **Préférences → Instructions**, chaque prompt personnalisé remplace le
texte par défaut de sa fonction. Le guide partagé `ai.galaris-operating-prompt` se combine avec
`ai.executor-system-prompt`, `ai.conversation-executor-system-prompt` ou
`ai.voice-executor-system-prompt`. La politique `ai.conversation-action-policy` guide les
actions conversationnelles. Elle définit notamment la conduite à tenir après un reçu
`work_resume` sans changement. Le reçu décrit le résultat de la reprise.

Le routage, les étapes, la reprise et la synthèse utilisent les blocs conditionnels du
même prompt de travail. Le serveur
fournit les données de contexte, les choix disponibles et le schéma de sortie. Il vérifie
les droits, les révisions et les limites indépendamment du texte configuré.
Par défaut, la politique conversationnelle classe chaque résultat demandé dans quatre voies : réponse directe, petit effet
conversationnel gouverné, Process affecté ou travail d'arrière-plan. Les opérations Memory bornées,
la consultation d'état et la résolution d'une interaction explicitement exposées restent au
premier plan ; un effet externe correspondant à un Process conserve une priorité absolue sur une
Travail. Le catalogue de Processes ne répète plus cet arbitrage dans les prompts courts : il fournit
uniquement les métadonnées sélectionnées, tandis que la politique conversationnelle en est
l'unique propriétaire.

La même politique possède le traitement des limites : une fonction absente du round,
un inventaire incomplet ou un ancien refus de l'IA ne prouvent pas une impossibilité en
Work. Celle-ci peut rechercher la méthode ; une limite vérifiée, une ACL, un refus humain
ou un accord en attente restent opposables. Texte, voix par tours et realtime reçoivent
la même projection locale des Services exclus de la conversation, sans découverte distante
ni ajout d'outils au round. Aucun classificateur supplémentaire n'intervient. Les prompts
personnalisés restent conservés lors des mises à jour ; voir la décision
[0297](../../../../_bmad-output/decisions/0297-unified-conversation-capability-policy.md).

Les trois exécuteurs partagent un unique nœud `Untrusted data boundary` placé avant les données de
contexte. Les en-têtes Memory et les règles conversationnelles ne répètent plus cette hiérarchie.
Les prompts courts ouvrent en outre sur une identité déclarative à la première personne et ajoutent
un rappel d'incarnation immédiatement avant le suffixe configurable ; cette répétition de récence
est volontaire et distincte d'une duplication de politique.

Dans les conversations texte et voix, chaque message natif expose seulement une enveloppe visible
`[horodatage ISO local | auteur]`. Rig Core conserve parallèlement son timestamp et les données
d'expéditeur structurées pour la trace ; Hermès reçoit la même projection textuelle. Le rôle
humain/assistant reste celui du protocole natif et les pièces jointes restent dans leur message
d'origine. Langue, canal, room, expéditeur courant, localisation et état de continuité sont rendus
une seule fois dans le nœud système `Turn context` ou `Call context`. Le nettoyage terminal accepte
encore les anciens cartouches et `<galaris_message_context>` pour les sessions historiques.

Avant l’appel du runtime, le contrôleur textuel compose aussi les fournisseurs de contexte communs.
Le rappel de mémoire gouvernée est injecté dans le prompt et sa télémétrie sûre (requête, nombre,
troncature, identifiants et erreur éventuelle, sans recopier le contenu rappelé dans les métadonnées)
est conservée dans le `ExecutionResult`. La voix obtient la même projection par son
`AgentRunRequest`. Le monitoring affiche donc toujours un onglet mémoire pour ces deux surfaces,
y compris lorsque la mémoire est désactivée, vide ou non consultée. Les libellés techniques tels
que `Conversation — <agent>` sont génériques : la requête de rappel utilise l'objectif utilisateur
borné, afin de ne pas remplacer le sujet courant par le nom du runtime. La projection initiale des
Travaux filtre les travaux anciens selon leur état et borne chaque objectif, sans plafonner le nombre
de travaux encore actifs. Le modèle peut appeler `work_list` pour retrouver un travail
plus ancienne. Cet appel reste limité aux
Travaux racines du contexte conversationnel courant, omet leurs résultats volumineux et conserve les
références actives du Working Set ; `work_get` fournit le détail borné par UUID.

Galaris n’impose aucun plafond de sortie ni budget cumulé en tokens aux exécuteurs travail,
conversation et voix, ni aux mécanismes LLM spécialisés. Un historique ou un prompt déjà
constitué ne doit jamais empêcher une réponse à cause d’une borne applicative. La fenêtre de
contexte physique et les limites propres au fournisseur restent applicables. Les mécanismes Dream
n’ajoutent pas non plus de `request_limit` Rig Core : leurs reprises de validation restent
bornées par le contrat de sortie ou par leur boucle métier explicite. Dans leur suivi, `attempts`
compte les exécutions revendiquées du mécanisme, tandis que les requêtes LLM corrélées sont comptées
et affichées séparément : une exécution peut en contenir plusieurs. Un round textuel, qui doit rester
court et déléguer le travail substantiel, possède toutefois un timeout mural de cinq minutes : il
empêche un runtime ou un outil suspendu de renouveler indéfiniment son lease et
de bloquer tous les messages suivants de la room. Son scheduler renouvelle le lease durable pendant
l'exécution et annule aussi le flux si le token de propriété disparaît ; un même round ne peut donc
pas continuer dans deux appels provider.
Chaque outil MCP natif possède en plus un délai mural borné par
`WORK_TOOL_TIMEOUT_SECONDS` (300 secondes par défaut), inférieur au délai d'inactivité de l'action. Un
provider de fichiers ou un appel réseau suspendu rend ainsi une erreur d'outil récupérable au
runtime au lieu d'immobiliser toute le travail. `WORK_ACTION_TIMEOUT_SECONDS` est un watchdog de
progression durable : chaque checkpoint ou événement sémantique le réarme. La durée totale n'est
donc pas bornée et un travail peut rester active plusieurs jours ; seule une absence continue de
progression pendant la durée configurée termine la tentative avec un diagnostic explicite.
Le harnais interne réarme aussi ce contrôle pendant la génération d'arguments d'outil :
un delta non vide déjà journalisé par la passerelle publie une progression durable, limitée
en fréquence. Cela ne crée aucun résultat d'outil avant son exécution. Un renouvellement
de lease ou un delta vide ne constitue pas une progression. La supervision des inférences,
leur journal et leurs lecteurs de flux évitent de retransférer les requêtes et historiques
complets à chaque passage ; les lectures détaillées restent disponibles.
L'annulation d'un stream fournisseur finalise d'abord la trace `LLMCall` comme
`cancelled` dans une portée protégée de l'annulation HTTP, puis ferme les transports avec un délai
séparé ; la réconciliation des traces orphelines reste un filet de sécurité et non le chemin
nominal.
Le runtime temps réel interrompt aussi une prose significative répétée trois fois sans action, afin
qu'un modèle qui boucle ne maintienne pas indéfiniment un stream ouvert. Au démarrage, le scheduler
ferme aussi comme `cancelled` toute trace LLM restée `running` alors que son round est déjà
terminal. Le job périodique applique immédiatement la même règle à un appel `agent.exec` dont la
Travail est déjà `SUCCESS` ou `ERROR`.

Une demande substantielle compare d'abord les travaux récentes du même contexte. Le contrôleur
choisit explicitement de compléter le même livrable actif, de modifier un livrable encore en file,
de créer un travail indépendante ou de demander une clarification. Le backend valide le scope, la
révision et l'amendabilité. Une création rend son identifiant sans attendre ; un amendement
conserve l'UUID et inscrit une ligne `WorkAmendment` idempotente. Ce travail retourne au flux
nominal ci-dessus et utilise donc son driver habituel. Elle
reste un mode d’exécution de la même identité agentique et conserve intégralement son adresse
Messenger : le planner, le driver, les interactions d’approbation et les outils peuvent parler,
poser une question et publier le résultat final par le flux travail ordinaire. Le lien conversationnel
sert à la filiation et au suivi ; il ne rend pas le travail muette et ne duplique pas sa sortie.

Le contrôleur qui l'admet reste toujours interne, y compris lorsque l'agent est configuré avec
Hermès ; seule le travail nouvellement persistée repasse ensuite par la résolution normale de son
driver. Le garde conversationnel ne modifie donc ni le contrat `AgentDriver`, ni le chemin Hermès.

Un appel LLM du contrôleur porte `agent_run_id` et `conversation_round_id`, avec `work_id=NULL`.
Le proxy ne peut donc pas lui attribuer le travail externe active par heuristique. La limite du Harness
externe à un travail et la recherche de son unique lease durable corrèlent ses appels de travail,
y compris lorsque la requête atteint un autre worker backend.
Le round conserve également le `ExecutionResult` normalisé du harnais interne (prompts, trace
d’outils, opérations mémoire, coût et résultat terminal). La projection visible par un participant
autorisé de la room expose à la demande les réflexions, appels d'outils et résultats bornés après
retrait des credentials ; elle n'expose jamais le prompt système. Elle reste distincte des
`LLMCall` corrélés au round. Une tentative
interne en échec transmet aussi son `ExecutionResult` partiel au scheduler : les messages de
réflexion et d’outil, l’erreur, le coût et la durée sont accumulés avec ceux de la tentative
suivante. Après épuisement des tentatives, le round expose la réponse de secours réellement
envoyée, reste marqué en échec résolu et conserve les appels LLM en échec séparément.

Un appel vocal est persisté par `app.voice` dans une `VoiceConversationSession`; chacun de ses
traitements est un `ConversationRound`. Pour le pipeline STT → agent → TTS, la façade construit
directement un `AgentRunRequest(work_id=None)` avec `ConversationRound.id` comme `run_id` et
`conversation_round_id`, compose les mêmes providers
de contexte puis fige le driver `internal` et le modèle de conversation du profil effectif (avec
la même absence de repli que le texte). L’exécuteur Rig Core utilise le prompt conversationnel et exactement la
projection `conversation_only`; le driver travail configuré, notamment Hermès, et son catalogue
complet ne participent jamais au tour. Le contrat de stream terminal reste inchangé. Le scheduler,
les leases et les `WorkAttempt` ne participent pas à ce chemin.
Le résultat terminal normalisé est conservé sur le round et chargé à la demande dans le monitoring,
sans gonfler la liste des appels. Les `LLMCall` restent une projection corrélée séparée.

Les traces `LLMCall` sont des écritures d'audit et de comptabilité : une suppression de travail ne les
supprime jamais. Elle ferme immédiatement comme `cancelled` leurs éventuels appels encore marqués
`running`, sans modifier l'usage, les compteurs de tokens, le coût ni la sortie partielle.
Le champ de présentation `prompt` d'un appel `agent.exec` projette l'objectif durable du travail ;
les messages exacts envoyés au fournisseur restent séparément dans `request_messages`, y compris
les rappels techniques ajoutés par un Harness. Le coût rapporté par le fournisseur est prioritaire
sur l'estimation issue des tarifs configurés ; un
adaptateur enregistré dans `app.llm.provider_facade` peut normaliser une forme propre au
fournisseur. `inference_cost` conserve ce montant comparable et `cost` représente le montant
facturé. Pour un modèle marqué `is_subscription`, chaque trace fige ce choix et conserve
`inference_cost`, mais son `cost` facturé vaut zéro. Le dashboard agrège le `cost` historique
des traces ; modifier l'abonnement actuel ne change jamais les mois passés.
Son coût API agrégé reste fondé sur `inference_cost`. Une
réconciliation périodique applique le même traitement aux traces sans activité persistée au-delà
du timeout d'action configuré, augmenté d'une marge de finalisation, et sert aussi de filet de
sécurité si le processus tombe entre la suppression du travail et cette fermeture.

Dans le pipeline STT, la détection locale pendant la lecture met d'abord la sortie
en pause sans consommer l'audio restant ni annuler le run. Une transcription finale
vide retire l'indicateur provisoire et reprend la lecture conservée. Une transcription
finale non vide confirme la prise de parole : elle annule le run courant et termine le round en
`INTERRUPTED`. Lorsqu’aucun effet n’a commencé, son objectif effectif reste en attente dans la
session et est préfixé au transcript suivant. Le prompt commun
autorise la parole et les consultations bornées. Toute autre action doit lancer sans attente un
Process affecté via `process_start_conversation`, ou un travail autosuffisante via
`work_run`; le runtime conversationnel ne réalise jamais cette action directement.

Le pipeline vocal utilise Rig Core à chaque nouveau round. Les appels sont journalisés
en `conversation.audio` avec leur round et le demandeur.

Le mode vocal `realtime` ne découpe pas l’audio en exécutions textuelles. `app.agent` compose une
fois l’identité, le prompt commun et les providers de contexte dans un
`RealtimeAgentContext`. `app.voice` ouvre ensuite une session via le contrat fournisseur de
`app.llm.provider_facade`; le bridge concret traduit uniquement le protocole distant.

Les outils vocaux natifs sont exécutés dans l'ordre par un worker propre à l'appel,
avec une file bornée et le round d'autorité figé à la réception. La lecture des événements
audio reste indépendante d'un outil lent. Une interruption coupe la sortie, abandonne les
outils non commencés et les reprises d'autorisation de l'ancienne réponse. Un outil déjà
en cours conserve son résultat, sans déclencher une réponse vocale obsolète. Une suite
d'outils ne relance le modèle qu'une fois, après tous ses résultats et autorisations.

La session reçoit uniquement les fonctions conversationnelles bornées nécessaires : recherche
mémoire, liste, création, amendement et lecture d’un travail, découverte/lecture des Process affectés
et lancement asynchrone d’un Process. Les noms de contrôle (`work_list`,
`work_run`, `work_get`, `process_start_conversation`) et la politique d’action sont les mêmes
que pour le pipeline. `work_run` utilise `AgentWorkPort`, crée ou amende le travail
durable avant de renvoyer son UUID, puis réveille le scheduler. Les fonctions Process passent par
la façade
`app.process`. Le modèle fournisseur n’a donc aucun accès direct à `app.work`, aux modèles ORM ni à
PostgreSQL.

Le sélecteur vocal unique de l'agent décide de l'architecture. Une ressource TTS utilise le
pipeline STT → exécuteur conversationnel → TTS. Une voix native associée à un modèle temps réel
ouvre une session audio → audio ; aucun faux transcript n'est créé. Les deux variantes
conservent le même contexte, la même politique conversationnelle, une surface d’outils bornée aux
conversations et la même persistance de session vocale.

### Mode Deep

Le mode `@deep` transmet directement au harnais affecté à l’agent le texte saisi ou
issu de la dictée, en retirant uniquement le préfixe `@deep` lorsqu’il ouvre le mode.
Le navigateur envoie la saisie brute et le mode qu’il affichait lors de l’envoi.
Dans la transaction du journal, le serveur vérifie ce mode sous le verrou du salon.
En cas d’écart, il retourne le mode actuel et annule l’inscription du message.
Une demande préfixée par `@deep` choisit explicitement le harnais. Une commande `@deep`
envoyée seule passe par la vérification du mode et bascule à partir de l’état confirmé.
Le journal fige le choix lors de l’acceptation. Une nouvelle tentative avec le même
identifiant reprend cet envoi même après une bascule. Sous le verrou du salon, une
commande de mode plus récente déjà appliquée garde la priorité sur une commande reprise.
Une demande directe reprise reste adressée au harnais sélectionné.
La normalisation du texte du Chat standard intervient après ce choix. Un tour ou
une interaction du Chat standard ne bloque pas la soumission Deep.
En Deep, une courte échéance de publication vide les fragments en attente même si le
harnais fait une pause. Après un changement de harnais,
les soumissions Claude déjà admises conservent leur cible jusqu’à la fin du traitement,
y compris lorsqu’elles attendent une autorisation. Le prochain message admis après leur
clôture ouvre une session avec le nouveau harnais.

Une soumission en cours qui reste 15 minutes sans progression passe en échec. Deep
renouvelle le bail et accepte l’arrêt pendant l’attente d’une place Claude. Le délai
d’inactivité repart à l’obtention de la place. Si un outil gouverné est encore en cours
lors d’une demande d’arrêt, il dispose de 15 secondes
pour rendre son résultat. Au-delà, Deep clôt la soumission avec un résultat d’effet
incertain et révoque le bail. Il conserve l’activité partielle, honore une réponse
déjà enregistrée et permet au message suivant de démarrer. Deep ne rejoue pas l’effet.

Un nouveau message Deep remplace les soumissions antérieures sans réponse finale.
Une entrée encore en file est annulée sans appeler le harnais. Une exécution en
cours suit les mêmes règles que la commande Arrêter avant de laisser place au
nouveau tour. `@steer` reste une redirection explicite propre à Claude.
La publication finale et l’arrêt s’arbitrent sous le verrou de la
soumission, dans la transaction du journal Messenger. Un arrêt validé en premier
annule la publication. Une réponse déjà inscrite reste attachée au tour.
Après un crash, le rapprochement libère la réservation fournisseur à l’expiration
de son bail. Si l’appel d’une soumission terminale est encore ouvert à ce moment,
il le clôt en conservant la trace et l’usage déjà enregistrés.

Si le worker est interrompu après l’enregistrement de la réponse dans Messenger,
Deep rattache ce message à sa soumission et clôt le tour. Les harnais à session native
reprennent leur contexte depuis leur propre historique. Si cet historique est indisponible,
ils ouvrent une nouvelle session avec le texte courant. Les échanges antérieurs restent lisibles dans Chat.

Une autorisation d’outil concerne une soumission précise. Deep libère son bail pendant l’attente.
Une nouvelle soumission ordinaire annule l’autorisation en attente. Après une décision sur une
soumission toujours active, Deep restaure le checkpoint
chiffré sous un nouveau bail. Si le worker est interrompu après avoir enregistré l’attente,
Deep récupère celle-ci depuis le checkpoint. Un arrêt pendant l’attente annule l’autorisation
et débloque la file.

Pour un ancien tour Chat ordinaire avec un checkpoint ou un effet, l’expiration du bail
clôt le tour en conservant ses traces. Le tour suivant travaille sur ses propres messages.

## Matrice d’exécution

Rig assure les conversations ordinaires et les décisions structurées de routage et de planification.
Claude Agent exécute les nouveaux Travaux natifs, quel que soit le modèle du profil.
Le SDK dialogue en Anthropic Messages avec la passerelle locale. Si le fournisseur
utilise un autre protocole, la passerelle traduit chaque appel et sa réponse.
Claude Agent garde la main sur les outils et les tours suivants. Les tentatives
déjà enregistrées conservent leur moteur.

| Driver | Effort `standard` | Effort `high` |
|---|---|---|
| `internal` | exécution Rig Core directe | exécution Rig Core directe |
| `claude_embedded` | SDK Claude Agent embarqué | SDK Claude Agent embarqué |
| `openai_messages` | Anciennes réservations externes | Non disponible |

## Erreur, annulation et reprise

- La recherche d’outils utilise des transactions courtes pour lire et écrire l’index, puis
  libère la connexion avant chaque appel d’embedding. Des recherches concurrentes sur le même
  catalogue et le même modèle partagent le rafraîchissement de l’index dans le processus.
- Le streaming d’une conversation texte vérifie les commandes et les nouveaux messages au
  réveil qui suit leur commit, avec une réconciliation PostgreSQL toutes les deux secondes en
  l’absence de signal. La garde durable avant un effet reste obligatoire.
- Les fragments de supervision LLM et les instantanés périodiques de texte ou de réflexion
  des travaux sont produits pour des clients intéressés. Pour chaque exécution, le WebSocket
  des travaux conserve le dernier instantané en attente si un envoi est déjà en cours.
  Les checkpoints de reprise et les résultats terminaux restent indépendants de l’affichage.

- Une erreur retryable programme `next_attempt_at` et conserve la phase de reprise.
- Une défaillance de transport pendant la décomposition initiale d'un plan n'a encore produit
  ni enfant ni effet : le planner laisse donc le scheduler appliquer ses retries réseau bornés.
  Un résultat de plan déjà agrégé reste au contraire terminal et n'est jamais rejoué.
- Un lease expiré rend une action récupérable après arrêt du worker.
- Un run dont l'objectif a été remplacé pendant son exécution est publié comme `cancelled` et
  n'alimente ni les incidents ni les compteurs d'échec.
- `cancel_requested` est durable ; la capacité d’annulation du driver doit être déclarée.
- Le harnais interne enregistre chaque run actif sous son `run_id` et son `work_id`.
  Une annulation demandée au driver utilise le `CancellationToken` du driver ; une pause de
  Travail ou une perte de lease peut conserver son annulation asyncio externe. Dans les deux cas,
  le runtime récupère l'historique détaché du run, persiste un checkpoint `interrupted`, interrompt
  la requête fournisseur et l’appel MCP en cours, arrête la commande console active, puis ferme
  toutes les ressources enregistrées. La reprise fournit cet historique à Rig Core, qui répare
  les appels d'outils incomplets avant le prochain tour ; le journal d'effets Galaris reste seul
  autoritaire pour décider si cette reprise est sûre.
- Le harnais interne accepte les appels d’outils parallèles et les borne à la limite du run.
  Chaque appel d’outil natif conserve sa propre transaction. Les checkpoints et événements
  sont verrouillés dans l'ordre du journal puis persistés par une transaction indépendante. Une
  défaillance locale effectue donc son rollback sans invalider la session d'un autre outil ni la
  transaction durable du travail. Les outils déclarés `exclusive` restent des barrières, tandis
  que seuls les outils explicitement `safe` s'exécutent simultanément. Les sessions séquentielles
  du scheduler de travail et du contrôleur de conversation restent disponibles pendant
  l'initialisation du runtime (catalogue, modèle, contexte), puis leur transaction est libérée
  avant la première requête modèle ; aucune branche parallèle ne l'utilise.
- Trois résultats d’échec identiques et consécutifs pour le même outil et les mêmes arguments
  interrompent le run interne : le modèle ne peut pas transformer une erreur déterministe en boucle
  de milliers d’appels. Une lecture de ressource de compétence invalide utilise en plus le protocole de
  retry du harnais avec deux reprises maximum et fournit la liste des chemins réellement présents.
- Trois succès identiques et consécutifs sans progression pour le même outil et les mêmes arguments
  interrompent également l'exploration. Pour `file_create`, la signature ignore le contenu
  généré et compare le chemin et le nom afin d'empêcher une série de nouveaux brouillons
  équivalents. Le runtime accorde ensuite une unique finalisation bornée à partir de l'historique
  déjà capturé ; si elle réussit, le travail produit reste livrable au lieu de finir en erreur.
- Une réponse fournisseur terminée par `length` ou `content_filter` est un résultat incomplet, donc
  un échec. Son texte partiel reste observable dans la trace mais n’est jamais livré comme réponse
  Messenger terminale.
- Avant un appel d’outil interne, un checkpoint durable marque l’effet `started`. Son résultat et
  l’historique de conversation rendent le checkpoint reprenable après passage à `completed`, ou à
  `failed` pour un rejet prouvé avant effet. `ModelRetry` seul ne prouve pas ce rejet : un timeout
  peut survenir après une mutation. Le serveur natif fournit une preuve liée à l’UUID de l’appel.
  Une erreur historique de validation structurée peut réparer le journal si le nom et l’identifiant
  correspondent ; une ancienne erreur textuelle ne suffit pas.
  Une reprise réinjecte cet historique et sert les résultats déjà journalisés sans rappeler
  l’outil. Un effet resté `started` après crash doit d’abord être réconcilié : sans preuve distante,
  il reste bloqué. Les arguments des appels sans réponse ne sont jamais compactés.
- La livraison Messenger de secours, exécutée hors MCP, suit le même protocole. Après accusé
  durable, une reprise retourne directement le résultat terminal sans rappeler le modèle ni
  renvoyer le message.
- Un checkpoint d’un harnais retiré ne redémarre jamais sur un moteur différent.
- `Work.paused` et les raisons de pause suspendent l’ordonnancement sans remplacer la phase.
- `PAUSE` reste une valeur PostgreSQL héritée et ne doit pas être réutilisée.
- Une coordination attendue suspend la progression puis revient par l’événement explicite
  `RESUME_COLLABORATION`, sans rejouer les outils déjà exécutés.

## Points d’entrée à lire

- Contrats et exécution — `back/app/agent/mod.rs`, `back/app/harness/mod.rs`.
- Sélection du moteur — `back/app/harnesses/configuration.rs`.
- Découverte des outils — `back/app/services/inventory_router.rs`.
- Persistance et commandes — `back/app/work/mod.rs`.
- Contexte — [flux mémoire](memory.md).
- Conversations — `back/app/voice/mod.rs`, `back/app/chat/mod.rs`, [Messenger](messaging.md).

## Portée sourcée et remplacement coordonné

`ExecutionScopeV1` (`galaris.execution-scope/v1`) est admis côté serveur dans
`Work.data["execution_scope"]`. La demande initiale est l'exigence `demand` ; les amendements
et réponses de clarification ajoutent des exigences sourcées et incrémentent sa révision.
Les grants portent des références exactes. À l'admission conversationnelle, la préparation
peut résoudre une ressource existante implicitement désignée par la demande courante
(par exemple le même document de suivi). Elle conserve un extrait exact de cette demande
et du contexte identifiant l'URI ; le serveur vérifie leur provenance avant d'accorder
uniquement `file.write`. Une référence présente dans l'objectif ou la mémoire ne suffit
pas seule à donner cet accord. Les suppressions et transports ne sont pas autorisés par
cette résolution. Voir [0206](../../../../_bmad-output/decisions/0206-contextual-task-write-targets.md).
Un enfant hérite du scope parent, même si sa rédaction ou son payload propose
d'autres grants. Une ancienne travail sans scope conserve son parcours historique.

Le planner produit `requirement_ids` et `target_refs`. La validation déterministe refuse
exigence omise, identifiant inconnu et cible non sourcée ; elle vérifie la couverture
déclarée, sans remplacer une évaluation sémantique du résultat. Une clarification nécessaire
utilise le même travail. Le scope est transmis aux runtimes et dans `AgentRunEnvelopeV1`.

Le catalogue filtré `app.services` expose facultativement `EffectDescriptorV1`. Ses propriétaires
déclarent capacité, nature, cibles, visibilité, réversibilité, idempotence et reçu. Le préflight
est persisté avant l'effet, puis la révision est revérifiée après l'autorisation native.
Lecture et création ordinaire selon le descripteur restent autonomes. La création vérifiée
dans le Working Set autorise la mise à jour du même artefact ; une simple lecture ne le fait pas.
Une version inconnue, un scope périmé, un travail arrêté ou une cible divergente empêche l'effet.
Les outils sans descripteur restent utilisables et leur effet est enregistré comme inconnu,
sous les contrôles existants. Les domaines gardent leurs ACL et postconditions.
Process déclare la sélection autonome dans son catalogue affecté lorsque la demande ne
fixe aucun workflow exact : `allow_and_record` conserve cette décision sous l'affectation
vivante et l'autorisation native. Un workflow explicitement demandé ne peut pas être remplacé
par un autre. Les cycles Goal sourcent leur portée dans la description, sans grant issu du suivi.
Le jugement ajoute ses règles obligatoires au prompt système, après le Param administrable
`ai.goal-tracking-system-prompt`. La demande de jugement contient les observations et le suivi
nécessaires à la décision.

Les décisions bornées sont conservées dans la tentative active, ou la projection travail sans
tentative ; elles ne modifient pas la révision métier du travail. `WorkActivitySnapshot` expose
un résumé de portée (version, révision, source, propriétaire et nombres d'exigences/grants)
et les préflights dans l'activité existante, sans seconde timeline. La portée complète reste
dans `Work.data` et l'enveloppe du runtime ; elle n'est pas recopiée à chaque actualisation.
Le contrôle des ressources produites charge les provenances en lot, sans relire les
objectifs, messages et historiques de chaque travail productrice.

Le remplacement explicite fige l'arbre de descendants et invoque les propriétaires externes
en dehors des verrous travail. Le successeur reste suspendu jusqu'à la preuve d'arrêt de chaque
run, à la libération des leases et à la confirmation du propriétaire Process. Arbre agrandi,
nouveau run, suppression ou propriétaire inconnu produit un conflit. Les pauses utilisateur
et travaux indépendantes sont préservées. Une Goal ou une attente inconnue reste un refus
explicite. Voir [0170](../../../../_bmad-output/decisions/0170-execution-scope-and-durable-controls.md).
