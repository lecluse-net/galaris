<p align="right"><strong>Français</strong> · <a href="../../../en/architecture/flows/mail.md">English</a></p>

# Flux du protocole Mail IMAP/SMTP

Le bridge `bridge.mail` adapte une boîte externe aux contrats Service et Messenger de Galaris.
Un Service fournisseur personnalisé sélectionne `imap_smtp.mail` dans `capabilities`, active
`mail_config` et peut cumuler plusieurs capacités différentes, chacune avec un seul protocole.
Mail ne fait plus partie des Services internes. L’agent invoque des fonctions MCP bornées sur une
connexion active de ce fournisseur ; `service_code` sélectionne explicitement la connexion
lorsque plusieurs fournisseurs sont actifs. L'autorisation et l'exécution utilisent cette même
connexion ; une sélection ambiguë ou étrangère est refusée. Le listener
canonique interroge aussi l’INBOX, journalise les en-têtes et admet les courriels autorisés
comme travaux dédiées après contrôle de `mail_process`.

L'entrée unique **IMAP & SMTP** présente deux sections. `mail_config.settings` contient les
serveurs et réglages fixes ; `mail_config.param_map` référence les paramètres standards de
connexion pour l'adresse, les identifiants, les secrets, les dossiers et le responsable des
approbations. Les deux authentifications peuvent partager `login` et `password` ou utiliser
des paramètres distincts. Aucun paramètre n'est créé à l'activation du protocole.
Les configurations historiques vides conservent les valeurs globales et locales existantes.

Un même agent peut créer plusieurs connexions au même Service Mail : par exemple deux boîtes
chez un seul fournisseur. Chaque connexion conserve ses paramètres, secrets, restrictions de
dossiers, autorisations et curseurs propres. Les appels MCP utilisent `service_code` et, si plusieurs boîtes partagent ce code, `account_email`.
Une sélection ambiguë échoue avant tout appel au fournisseur.
Les autres Services conservent une seule connexion par agent. Retirer le protocole Mail exige
de supprimer d'abord les connexions supplémentaires du même agent.
Le catalogue MCP `services_list` présente chaque compte avec son adresse, son `service_code`
et les fonctions autorisées sur cette connexion. Le skill système Galaris et les descriptions
des paramètres MCP expliquent comment choisir le compte et conserver ses références.

Les nouvelles URI de pièces jointes incluent `account/<connection_id>/` après le schéma
du fournisseur (et après `mail/` si un partage de fichiers coexiste). Le navigateur affiche
les comptes séparément lorsque plusieurs boîtes sont actives. Les anciennes URI sans compte
restent utilisables lorsqu'une seule connexion est possible ; elles ne sélectionnent jamais
arbitrairement une boîte parmi plusieurs.

```text
Agent / Travail
   → fonctions MCP mail_*
   → paramètres effectifs : surcharge de connexion, sinon valeur globale du Service
   → connexion Mail active de l'agent
   ├── IMAP TLS/STARTTLS : dossiers, recherche, lecture, flags, move, trash
   ├── SMTP TLS/STARTTLS : send, reply, forward
   ├── mail_outbound_deliveries : contenu MIME + enveloppe + validation + issue durable
   ├── app.messenger → Memory : un contact privé par compte observé
   └── app.file_share : ressources <service.code>:// en lecture seule

Connexion Mail active
   → polling IMAP toutes les poll_interval_s
   → curseur durable UIDVALIDITY + UID dans app.messenger
   → reçu Mail durable contenant les en-têtes, avant avance du curseur
   → mail_process : politique de fonction, Contacts exacts et consentement si nécessaire
   → journal Messenger et déduplication canoniques
   → Travail dédiée demandant mail_get sur la référence opaque
```

## Synchronisation du webmail

Seule la consultation interactive de la boîte de réception avec accès complet
active sa synchronisation. Les onglets visibles renouvellent toutes les
30 secondes une écoute IMAP IDLE partagée par connexion. Le serveur limite
les écoutes à quatre. Il utilise EXAMINE, regroupe les événements et avertit
les lecteurs autorisés par WebSocket. Un point de contrôle associe la page,
son contenu et la génération de l’écoute. Une page identique de moins de
cinq minutes évite la relève IMAP et le recalcul des compteurs. Sans IDLE,
la vérification périodique interroge le fournisseur. Une échéance de
75 secondes, vérifiée toutes les 15 secondes, libère les écoutes inutilisées.

La table `mail_sync_targets` conserve une échéance par connexion consultée.
Un seul traitement à la fois actualise les 50 premiers messages avec leurs
aperçus. Les droits, le propriétaire et la configuration sont vérifiés avant
et après IMAP. Une perte d’accès retire la cible. Les incidents du fournisseur
espacent les tentatives. Cette synchronisation est indépendante de la relève
des agents et ne crée aucun reçu.

## Réception et polling

Le traitement entrant est limité au dossier exact `INBOX` (sans distinction de casse), sans
ses sous-dossiers. Les recherches dans les autres dossiers retournent uniquement leurs résultats
sans les enregistrer comme réceptions. La création d'un reçu, l'autorisation, la lecture du corps
et des pièces jointes vérifient cette limite avant tout accès au contenu. Elle s'applique aussi
aux reçus historiques et à leur reprise après accord ; un ancien reçu hors INBOX ne peut pas
déclencher de travail, même s'il avait déjà été autorisé.

`poll_interval_minutes` référence un paramètre entier de connexion de 1 à 1 440 minutes.
La relève utilise 10 minutes par défaut. Une configuration existante en secondes sert de
repli pour les connexions sans valeur effective en minutes.
Le paramètre suit l'héritage global et local habituel. La première activation établit une baseline sur `UIDNEXT` sans
transformer l’historique déjà présent en travaux. Les UID ultérieurs sont traités dans l’ordre
croissant, par lots bornés à 50.

Le curseur persiste `UIDVALIDITY + UID` dans `messenger_listener_state`. Un changement de
`UIDVALIDITY` établit une nouvelle baseline au lieu de rejouer une boîte reconstruite. Chaque
courriel est d’abord journalisé par `app.messenger`, puis admis directement comme travail ; il ne
passe pas par le contrôleur conversationnel court. Le travail ne livre pas automatiquement son texte
terminal à l’expéditeur : toute réponse ou mutation exige un appel explicite à `mail_reply`,
`mail_send`, `mail_move`, `mail_set_flags` ou `mail_trash`.

## Identité et contenu entrant

`mail_process` possède une frontière d'autorisation préparée. Son défaut accepte les
expéditeurs déjà présents dans les Contacts de cet agent et demande un accord pour les
inconnus. Une règle explicite Sur demande exige l'accord pour tous ; Actif accepte tous et
Bloqué refuse le traitement. Un nom d'affichage ou un contact d'un autre agent ne donne
aucune confiance. Avant accord, corps et pièces jointes restent sur IMAP ; un refus n'ajoute
pas de contact et n'admet pas de travail. La reprise après accord utilise le même reçu et
revérifie connexion, configuration et identité. L'accord de traitement ne vaut pas accord SMTP.
La notification privée et Permissions partagent
les décisions communes. Voir [0221](../../../../_bmad-output/decisions/0221-mail-inbound-consent-and-journal.md).

## Indexation des messages autorisés

La première page du corps lue après autorisation alimente le catalogue privé de l'agent,
avec les références des pièces jointes. Dream indexe le texte disponible (jusqu'à
50 000 caractères) sans LLM génératif. Les noms des pièces sont recherchables dès leur
projection. L'analyse de leur contenu suit les réglages média de Dream. Chaque projection
référence le Service et le compte IMAP exacts, le message et sa génération d'autorisation.
La recherche vérifie le droit courant et l'existence du message dans `INBOX`.
L'option **Indexation des fichiers** désactive ce traitement par connexion. Il n'y a pas de
parcours rétroactif de la boîte.

Le schéma MCP de `mail_search` expose `has_attachments=true` pour exiger une pièce jointe,
et l'omission ou `null` pour ne pas filtrer. `false` est refusé avant IMAP : le bridge
n'annonce pas une recherche sans pièces jointes qu'il ne sait pas réaliser de façon bornée.
`mail_set_flags` exige au moins `seen` ou `flagged` avant toute demande d'accord ; `false`
efface le flag concerné. Un appel vide ne crée ni attente humaine ni effet incertain.

Une référence de message encode de façon opaque le triplet `mailbox + UIDVALIDITY + UID`. Le
bridge refuse la référence lorsque `UIDVALIDITY` a changé, afin de ne jamais agir sur un autre
message après une reconstruction de boîte. Les corps sont paginés dans la réponse MCP, la taille
RFC822 est vérifiée avant le téléchargement complet et le nombre de parties MIME est plafonné.
Le contenu d’un courriel demeure marqué comme externe et non fiable ; il ne constitue jamais une
instruction système pour l’agent.

Après journalisation, l’expéditeur humain est projeté dans Memory avec l’identité canonique
`(mail, adresse normalisée)`. Le nom d’affichage MIME est conservé lorsqu’il existe. La contrainte
unique de la projection rend l’observation idempotente, y compris lorsque deux messages du même
compte arrivent en concurrence.

Une pièce jointe reçoit une URI
`mail://attachment/<message-ref>/<part-id>/<filename>`. Les deux identifiants opaques font foi ; le
nom est seulement descriptif. La façade `file_*` autorise `info`, `list`, `read` et `copy`, mais
refuse create, write, move et delete.

## Envoi et transparence IA

`mail_send`, `mail_reply` et `mail_forward` exigent une clé d’idempotence. La ligne correspondante
est créée avant toute soumission avec l’agent, l’expéditeur, les destinataires, le sujet, les corps,
les métadonnées de pièces jointes et le message MIME final. Elle reste donc consultable après la
suppression d’une connexion ; le MIME brut nécessaire à une validation différée n’est jamais exposé
par l’API d’administration. La ligne est verrouillée avant soumission : un appel concurrent voit
l’état `submitting` au lieu de lancer un deuxième SMTP. Une coupure dont l’issue est inconnue produit
`uncertain` et n’est pas rejouée aveuglément ; le bridge tente seulement une réconciliation par
`Message-ID` dans Envoyés.

Les nouveaux appels MCP utilisent les modes Actif/Bloqué/Sur demande et le journal commun
d’autorisation. Le MIME final et ses pièces jointes sont préparés avant la demande ; après accord,
seuls ces octets persistés sont envoyés. Seul le responsable Mail désigné peut répondre.
La ligne Mail référence cette autorisation par `authorization_id`. Le Journal des mails
projette son attente et sa décision sans créer un second circuit : accepter ou refuser dans
le journal appelle `app.services.answer_action`, comme le choix de la conversation. L'accord
réveille l'appelant d'origine ; le journal ne soumet pas lui-même le message à SMTP.
Le reçu distingue donc un accord enregistré d'un envoi effectivement accepté par SMTP.
Le journal SMTP continue de gérer les doublons et résultats incertains. Une décision répétée
identique est sans effet supplémentaire ; une décision opposée ou expirée est refusée.

DbAdmin rattache les lignes préparées antérieures à leur autorisation commune par pages
bornées, en vérifiant l'agent et la connexion. Ce rattrapage conserve les octets MIME et
l'état de transport ; il ne décide aucune demande et ne déclenche aucun envoi.

Pour les demandes historiques créées avec `approval_required`, la première réclamation passe en
`pending_approval` et retourne immédiatement ce reçu à l’agent sans contacter SMTP. Le
`approver_user_id` effectif est figé sur la ligne : seul ce USER authentifié, disposant de l’accès
aux connexions, peut approuver ou rejeter le message. Une approbation verrouille la ligne puis envoie
exactement le MIME persisté ; un rejet est terminal et conserve le motif facultatif. Une modification
ultérieure de la politique de connexion ne réaffecte pas un mail déjà en attente.

Chaque mail historique en attente produit aussi un choix `mail_approval` dans une conversation privée du
Chat interne avec ce responsable. La demande présente les destinataires To/Cc/Bcc, l’objet,
un aperçu de chaque corps limité à 6 000 caractères et les métadonnées des pièces jointes ;
le Journal des mails conserve le contenu complet. **Autoriser l’envoi** et **Refuser** appellent
les mêmes opérations métier que le journal. L’identité, l’utilisateur actif, `MAIL_EDIT`, `PERMISSION_DECIDE`
et le périmètre des agents sont vérifiés avant notification et à la décision. Cette validation
porte sur le MIME préparé, jamais sur une permission mémorisée pour les mails suivants.

Une notification échouée laisse le mail en attente. Un job du scheduler existant reprend les
notifications par lots bornés, avec un bail durable et une clé d’interaction propre au mail.
Une réponse capturée est rejouable après interruption ; l’état Mail relu sous verrou empêche
une deuxième soumission SMTP. Une décision depuis le journal expire le choix encore sans réponse.
Après sept jours, le choix du chat expire sans envoyer ni rejeter automatiquement le mail ;
le responsable peut toujours décider depuis le journal.

Le serveur ajoute toujours, après le contenu fourni par le modèle, la signature suivante dans la
partie texte et son équivalent HTML :

```text
---
Ce message a été envoyé par un agent d'intelligence artificielle via Galaris.
This message was sent by an artificial intelligence agent via Galaris.
```

Cette signature n’est ni un paramètre de connexion ni un argument MCP : un agent ne peut donc pas
la désactiver. `Bcc` est transmis à l’enveloppe SMTP sans être écrit dans les en-têtes MIME.

Après acceptation SMTP, le bridge archive le MIME durable exact par IMAP dans le dossier Sent
configuré ou annoncé par le serveur. Il recherche d'abord son `Message-ID` : une copie créée
par le serveur ou un précédent APPEND dont la réponse a été perdue n'est pas dupliquée.
Les reprises d'un même envoi sont sérialisées sur son reçu durable. L'échec de l'archivage
reste explicite dans le détail du reçu, conserve `sent` et ne relance jamais SMTP ; un rejeu
avec la même clé d'idempotence et le même contenu peut réparer uniquement la copie Sent.

Une soumission durablement `sent` projette aussi chaque destinataire distinct de `To`, `Cc` et
`Bcc` comme contact privé. Un rejeu idempotent rafraîchit cette projection sans créer de doublon ;
un envoi `error` ou `uncertain` ne crée aucun contact. Deux adresses différentes restent deux
items, même si leur nom d’affichage est identique. Dream pourra ultérieurement les relier à un
même individu par des liens non destructifs, sans fusionner ni réécrire les identités sources.

Quand `mail_send`, `file_search` et `file_read` sont tous autorisés, le registre des Services demande
automatiquement à l’agent de chercher `memory://` si le destinataire est donné uniquement par son
nom. Une adresse explicitement fournie dans la demande est utilisée telle quelle après validation.
L’agent ne devine jamais une adresse : zéro ou plusieurs correspondances provoquent une demande
de précision. Les deux fonctions de lecture restent dans le scope d’un travail planifié qui expose
`mail_send`.

## Configuration et sécurité

`allowed_mailboxes` limite l'accès IMAP aux noms exacts. Le formulaire de connexion charge
les dossiers par `GET /mail/connections/{id}/mailboxes` et les présente avec des cases à cocher.
Cette découverte administrative exige une session web, `CONNECTION_EDIT` et le périmètre de
l'agent ; elle inclut les dossiers exclus pour permettre leur sélection, sans lire de message.
Les noms affichés décodent UTF-7 IMAP ; les valeurs conservées restent les noms exacts du serveur.
Le formulaire enregistre un tableau JSON pour conserver les virgules dans les noms ; les anciennes
listes séparées par des virgules restent acceptées. Absent, vide ou `[]`, le paramètre autorise
tous les dossiers. Le formulaire refuse une sélection restrictive sans case cochée. Chaque sous-dossier
doit être listé explicitement ; seul `INBOX` est comparé sans distinction de casse. Ce paramètre
suit la cascade globale/surcharge locale et les valeurs imposées. Les dossiers exclus ne sont
pas exposés par la découverte ; recherche, lectures, exports MIME, pièces jointes, flags et
déplacements (source et destination) sont refusés, y compris avec une ancienne référence.
La navigation peut conserver un parent structurel pour atteindre un sous-dossier autorisé,
sans donner accès aux messages du parent. Sans `INBOX`, le polling et la reprise des réceptions
sont suspendus ; les reçus historiques ne peuvent pas contourner la restriction, même après accord.
Cette liste ne modifie pas la limite du traitement entrant à `INBOX`. L'envoi SMTP reste possible,
mais la vérification et l'archivage IMAP dans Envoyés exigent que ce dossier soit autorisé ; leur
échec reste signalé dans le reçu sans rejouer SMTP.

La connexion saisit uniquement l'adresse de la boîte et un mot de passe commun à IMAP et SMTP.
L'adresse sert aussi d'identifiant auprès des deux serveurs. Hôtes, ports, sécurité, timeouts et
l'intervalle de relève sont configurables globalement sur le Service ; les limites de pièces jointes
y sont exprimées en Mo puis converties en octets à la frontière du bridge. Une connexion peut les
personnaliser sauf
lorsqu'une valeur est imposée. Tous les paramètres `password`, globaux ou locaux, restent chiffrés
au repos. Seuls TLS implicite et STARTTLS avec validation du certificat sont acceptés. Le formulaire
permet de tester IMAP et SMTP après enregistrement. `approver_user_id` suit la cascade
globale/surcharge locale. Les modes des fonctions remplacent le réglage `approval_required` :
DbAdmin convertit les anciens opt-ins en Sur demande sans réactiver les fonctions bloquées.
Une politique active sans USER actif est refusée
avant la création du mail. Le Service n’est pas auto-connecté et reste absent du catalogue d’un agent
tant qu’un administrateur n’a pas créé et activé sa connexion.

Pour un envoi programmé, la programmation et l’annulation du brouillon publient
`mail_schedule.wake` à la validation de la transaction. Le signal ne contient
aucune donnée du message. Le serveur lit au plus vingt identifiants et délais,
puis attend un signal ou la prochaine échéance. Il redécouvre les envois au
redémarrage et à la reconnexion. La vérification de secours intervient après
cinq minutes au repos, après cinq secondes sans écoute ou en cas de lot à reprendre.
La prise en charge verrouille le brouillon arrivé à échéance et vérifie le compte,
la révision et les droits avant de réserver un envoi unique.

La page `/mail`, protégée par `MAIL_ACCESS` ou `MAIL_EDIT`, ouvre les boîtes accessibles à l’utilisateur.
Le sélecteur utilise les avatars des propriétaires fournis par le catalogue des comptes autorisés.
L’API du journal conserve les listes des envois en attente et de l’historique. Les deux listes utilisent une pagination serveur bornée
à 500, un filtre agent et une recherche sur l’agent, l’expéditeur, les destinataires, le sujet et le
corps. Le détail expose le contenu utile, le reviewer et l’issue SMTP, mais jamais le payload MIME
brut. L’entrée de Mails dans le menu n’est visible que si au moins une connexion Mail active existe ; le
privilège de page continue d’être vérifié indépendamment. Les routes d’approbation et de rejet
ajoutent une assertion contextuelle : le USER courant doit être le valideur officiel figé sur le
mail, en plus de posséder `MAIL_EDIT` et `PERMISSION_DECIDE` dans une session web.
