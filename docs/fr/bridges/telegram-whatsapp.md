<p align="right"><strong>Français</strong> · <a href="../../en/bridges/telegram-whatsapp.md">English</a></p>

# Telegram, WhatsApp Cloud, Matrix et OneBot

Galaris peut faire fonctionner simultanément tous les bridges configurés d'un agent. Les valeurs
techniques restent `nextcloud_talk`, `matrix`, `one_bot`, `telegram` et `whatsapp`; l'ordre affiché
dans **Préférences → Messagerie** sert seulement à départager des endpoints sans échange antérieur.

La messagerie est activée sur un Service choisi par l’administrateur. Les secrets propres à un agent
sont enregistrés dans sa connexion à ce Service et chiffrés comme paramètres `password`. Les valeurs
serveur invariantes sont enregistrées dans l’onglet Messenger du Service. Le code du Service est libre et
ne détermine pas le bridge.

**Tester la réception** vérifie uniquement les connexions actives de la messagerie affichée.
Les agents sans connexion associée à cette messagerie ne sont pas testés, même s'ils ont
une connexion à un autre bridge. Sans connexion correspondante, l'écran indique **Aucun test lancé**.

## Tester depuis une instance locale

Une instance Galaris locale ou sur un réseau privé suffit pour plusieurs passerelles. Le besoin
d’une URL publique dépend du sens de la connexion, pas du fait que la messagerie est externe.

| Passerelle | URL publique pour Galaris ? | Accès nécessaire |
|---|---|---|
| Telegram | Non | Galaris appelle Telegram par long polling ; accès Internet sortant et token BotFather. |
| Matrix | Non pour les messages | Galaris appelle le homeserver via `/sync` ; homeserver joignable et room non chiffrée. |
| Nextcloud Talk | Non pour les messages | Galaris se connecte à Nextcloud par polling ou au HPB par WebSocket sortant. |
| WhatsApp Business Cloud | Oui pour la réception | Meta doit joindre le webhook Galaris en HTTPS avec un certificat valide. |
| OneBot 11 | Selon l’emplacement de l’adaptateur | L’adaptateur doit joindre le WebSocket Galaris ; réseau local ou VPN suffisant s’il permet cette connexion. |

Pour WhatsApp, Galaris peut rester sur la machine de développement : un tunnel HTTPS public
vers `/api/whatsapp/webhook/<service_id>` suffit, sans rendre toute l’interface publique.
Configurer cette URL publique et son verify token dans Meta. Ce bridge utilise uniquement
l’API officielle WhatsApp Business Cloud ; il ne connecte pas un compte WhatsApp personnel.

Dans **Préférences → Messagerie** et dans l’onglet **Messagerie** d’un Service, une indication
précise le besoin réseau de la passerelle. WhatsApp affiche un avertissement si l’adresse du
navigateur est locale, privée ou sans HTTPS ; OneBot avertit pour une adresse locale ou privée,
sans exiger une exposition publique. La détection reconnaît notamment `localhost`, les noms
courts, les suffixes locaux usuels, les IP privées, de loopback et de lien local IPv4/IPv6.
Elle ne résout pas le DNS et ne teste ni le certificat ni la joignabilité depuis le fournisseur.
Un domaine ordinaire qui résout vers une IP privée peut donc ne pas être détecté. Si Galaris est
ouvert via une adresse privée mais possède déjà un autre endpoint public ou un tunnel, utiliser
ce dernier dans Meta. L’avertissement ne bloque ni la configuration ni son enregistrement.

Ces indications concernent les messages et pièces jointes. Les appels temps réel Matrix et
Nextcloud Talk nécessitent aussi une connectivité WebRTC adaptée, éventuellement via TURN.

## Telegram Bot API

### 1. Créer et configurer le bot

1. Créer le bot auprès de [BotFather](https://t.me/BotFather) et conserver son token.
2. Dans **Configuration → Messagerie → Telegram**, consulter le **Guide de configuration**, ouvert par défaut comme pour les autres messageries,
   et cliquer sur **Créer l’outil Telegram** (droit de modification des outils requis),
   proposé uniquement si aucun Service n’utilise déjà la messagerie via le bridge `telegram`,
   quel que soit son code. Le bouton prépare le Service de code `telegram`, libellé `Telegram`, avec la Messagerie
   activée sur le bridge `telegram` et un paramètre de connexion secret `token`, requis
   et vide, associé au token du bridge. Si un outil utilise déjà ce bridge, créer les
   connexions sur cet outil. Si seul le code `telegram` est occupé par un autre outil,
   sa configuration doit être vérifiée dans **Services** avant de poursuivre.
3. La même configuration peut être saisie manuellement dans **Services**.
4. Dans **Services → Connexions**, créer une connexion à cet outil pour chaque agent et
   y coller le token transmis par BotFather. Utiliser un bot distinct par agent.
   Le bouton **Configurer les comptes des agents** du guide ouvre directement cet onglet.
5. Envoyer un message au bot depuis Telegram. Sans droit de dialogue déjà reconnu, le message
   apparaît dans **Superviser → Activité → Conversations textuelles**, dans un round en pause.
   Le manager reçoit une demande de réponse à ce contact, également visible dans
   **Superviser → Permissions** (`/permissions`).
6. Le manager autorise ou refuse : l'accord reprend le round, le refus le clôt sans réponse.
   Le détail présente l'identifiant, le nom et les informations de profil fournies par Telegram.

L'interlocuteur n'a pas besoin d'un compte Galaris. L'identifiant d'utilisateur distant reste
visible dans le détail des messages, même après autorisation. Si le correspondant est aussi
utilisateur Galaris, il peut renseigner son identifiant numérique Telegram dans **Mon profil** :
cette association facultative indique que les deux comptes représentent la même personne.
Il faut saisir l'identifiant de la personne, pas celui du bot. Les droits de dialogue restent
gérés séparément. L'autorisation d'un contact ne donne aucun accès à l'interface ni aux documents.
Utiliser un bot distinct par instance active : deux listeners sur le même bot provoquent un conflit.

Les anciens champs de politique d’accès (`allowed_user_ids`, `allowed_chat_ids`,
`require_group_mention`) restent lus sur les connexions migrées, mais ne font pas partie du
nouveau contrat de correspondance du bridge.

Sans liste renseignée, le bridge reçoit les messages humains et peut répondre sans configuration
supplémentaire d’identifiants. Les autorisations canoniques Galaris restent appliquées avant
l’admission et l’envoi. Une liste historique non vide conserve ses restrictions ; en groupe,
la mention du bot ou une réponse à son message reste requise par défaut. Le test de connexion
valide le token et l’identité du bot ; il ne prouve pas qu’un message a été reçu ou autorisé.

### 2. Exploitation

Le bridge appelle `getMe` lors de la validation de connexion, supprime un éventuel webhook sans
purger les messages, puis utilise `getUpdates` en long polling. L’offset est conservé en base par
connexion et avancé seulement après traitement déterministe de l’update. Les updates trop anciens
sont ignorés selon `MESSENGER_TELEGRAM_UPDATE_MAX_AGE_SECONDS`.

Telegram ne donne pas aux bots un historique arbitraire. `messenger_room_history` lit donc le
journal Galaris par lots paginés ; le curseur retourné permet de continuer vers les messages plus
anciens. Les photos, documents, fichiers audio et notes vocales restent référencés à distance et
ne sont téléchargés que par le pipeline de pièces jointes. Les albums sont regroupés sur plusieurs
réponses de polling adjacentes avec une courte fenêtre bornée.

Les réponses texte dépassant 4 096 caractères sont envoyées dans l’ordre en plusieurs messages.
Les erreurs réseau et `retry_after` sont réessayés au maximum trois fois. Une réponse TTS est
convertie en OGG/Opus puis envoyée avec `sendVoice`.

Référence : [Telegram Bot API officielle](https://core.telegram.org/bots/api).

## WhatsApp Business Cloud

Ce bridge cible exclusivement l’API officielle Meta. Il ne connecte pas un compte WhatsApp
personnel et n’utilise ni WhatsApp Web ni Baileys.

### 1. Préparer Meta

1. Créer une application Meta avec le produit WhatsApp et rattacher un WhatsApp Business Account.
2. Créer un utilisateur système et un token permanent disposant des permissions WhatsApp requises.
3. Relever le `phone_number_id`.
4. Choisir un verify token aléatoire et relever le secret exact de l’application Meta.
5. Exposer en HTTPS l’URL publique suivante :

   ```text
   https://galaris.example/api/whatsapp/webhook/<service_id>
   ```

6. Configurer cette URL et le verify token dans Meta, puis abonner le WABA au champ `messages`.

Dans l’onglet Messenger du Service, sélectionner `whatsapp`, puis renseigner `app_secret` et
`verify_token`. Dans le schéma de connexion, faire correspondre `access_token` et
`phone_number_id`; chaque connexion d’agent fournit ses propres valeurs.

Les paramètres techniques globaux restent :

```text
MESSENGER_WHATSAPP_GRAPH_URL=https://graph.facebook.com
MESSENGER_WHATSAPP_GRAPH_VERSION=v23.0
MESSENGER_WHATSAPP_WEBHOOK_MAX_BYTES=1048576
MESSENGER_WHATSAPP_HTTP_TIMEOUT_S=30
```

La version Graph est volontairement épinglée et doit être montée explicitement après lecture des
notes de migration Meta.

### 2. Connexion d’un agent

Renseigner sur sa connexion WhatsApp :

- `access_token` : token Meta permanent ;
- `phone_number_id` : identifiant du numéro, unique parmi les connexions actives.

Les anciens champs de politique et de template restent lus sur les connexions migrées, sans faire
partie du nouveau mapping d’identité. Les numéros sont normalisés en chiffres. Les logs n’affichent
qu’une empreinte HMAC de l’expéditeur, calculée avec le secret applicatif.

Une connexion avec les seuls `access_token` et `phone_number_id` reçoit les messages sans
liste de numéros supplémentaire. Le manager doit autoriser le dialogue dans **Superviser →
Permissions** avant que l’agent puisse répondre à un contact inconnu ; la réception reste visible
dans les conversations en attente. Une ancienne liste `allowed_phone_numbers` non vide conserve
ses restrictions à la réception et à l’envoi.
Le compte distant de l’agent est relié à son identité Galaris ; il n’est pas traité comme un
contact humain supplémentaire dans les contrôles de dialogue.

### 3. Sécurité et cycle du webhook

Le `GET` de souscription compare le verify token en temps constant. Chaque `POST` :

1. applique la limite de taille avant et après lecture ;
2. calcule le HMAC SHA-256 sur les octets bruts ;
3. compare `X-Hub-Signature-256` en temps constant ;
4. valide le schéma et route avec `metadata.phone_number_id` ;
5. persiste le `wamid` avant l’acquittement ;
6. ignore sans erreur les doublons déjà journalisés ;
7. met à jour les statuts `sent`, `delivered`, `read` et `failed`.

Le secret, la signature, le token, le contenu audio et les numéros complets ne sont jamais écrits
dans les logs normaux.

### 4. Fenêtre de 24 heures et médias

Une réponse libre ou un média ne peut partir que dans les 24 heures suivant le dernier message de
l’utilisateur. Hors fenêtre :

- le texte utilise `template_name` si celui-ci est configuré ; ce template doit être approuvé et
  accepter un paramètre texte dans son corps ;
- sans template, le bridge retourne une erreur explicite ;
- les médias proactifs nécessitent un template média approuvé, non automatisé par ce bridge.

Images, documents, vidéos et audio locaux sont téléversés sur `/{phone_number_id}/media`, puis
référencés par leur ID dans `/{phone_number_id}/messages`. Les URLs entrantes temporaires sont
résolues et téléchargées avec le token dans un flux borné avant mise en cache. Les notes vocales
TTS sont converties en OGG/Opus et envoyées avec `audio.voice=true`.

### 5. Vérifier sans exposer le serveur

Les tests locaux utilisent une base éphémère, des webhooks signés synthétiques et un transport
Meta simulé :

```bash
make tests-python ARGS='bridge/whatsapp/tests app/conversation/tests/test_contact_authorization.py'
```

Ils couvrent la réception, les doublons, l’accord ou le refus du manager, les réponses et les
erreurs de transport. Ils ne qualifient ni la configuration du compte Meta, ni la livraison
effective, ni la compatibilité de la version Graph avec le service réel. Sans webhook HTTPS
public accessible par Meta, la réception réelle reste impossible ; ce bridge ne possède pas de
mode polling. Il peut rester désactivé dans **Préférences → Messagerie**.

Référence : [collection officielle WhatsApp Business Platform de Meta](https://www.postman.com/meta/whatsapp-business-platform/overview).

## Matrix

### 1. Configurer le homeserver et le compte de l’agent

Dans **Préférences → Messagerie → Matrix**, renseignez le homeserver. Si aucun Service
n’utilise déjà le bridge `matrix`, le guide propose **Créer l’outil Matrix** aux utilisateurs
disposant du droit de modifier les Services. Ce bouton crée le Service `matrix`, reprend le
homeserver renseigné et configure les paramètres de connexion ci-dessous, sans identifiants
préremplis. Un Service Matrix existant, quel que soit son code, masque la création ; un code
`matrix` déjà occupé par un autre Service invite à vérifier sa configuration.
Ouvrez ensuite **Services → Connexions** pour configurer les comptes des agents.

Le Service sélectionne `matrix` et porte le réglage `homeserver`. Le timeout de sync demeure un
paramètre technique global. Chaque agent utilise sa propre connexion au Service :

- `user_id` : identifiant complet du bot, par exemple `@agent:example.org` ;
- `token` : token longue durée facultatif ;
- `password` : repli facultatif lorsque le token n’est pas fourni.

Avec un mot de passe, Galaris réutilise un appareil nommé **Galaris**, stable par installation
et compte Matrix. Les clients actifs de ce compte partagent le jeton obtenu, même entre connexions :
tester la réception ou envoyer une réponse ne crée pas d’appareil supplémentaire et ne
révoque pas le jeton du listener. Le motif d’un refus de connexion est affiché sans secret ;
un échec au démarrage marque la réception indisponible sans effacer son curseur.
Si le serveur indique une limite d’appareils déjà atteinte, déconnectez d’anciennes sessions
inutilisées depuis la page de compte Matrix, puis relancez le test de réception.

Les anciens champs de politique Matrix restent lus sur les connexions migrées, mais ne font pas
partie du nouveau contrat de correspondance.

Les allowlists vides ne retirent pas l’accès aux rooms dont le bot est déjà membre. En revanche,
`auto_join_invites` reste inopérant tant qu’au moins une allowlist explicite n’est pas renseignée.
Lorsque les deux listes existent, la room et l’expéditeur doivent être autorisés. Une invitation
annonçant le chiffrement de la room est toujours refusée.

### 2. Messages, réponses et reprise

Dans **Préférences → Messagerie → Matrix → Tester la réception**, la validation utilise
`whoami`, puis un instantané `/sync` filtré sur l’état de chiffrement des salons rejoints,
sans télécharger les messages ni avancer le curseur du listener. Si un salon autorisé est
chiffré, le contrôle affiche une erreur explicite : Galaris ne peut pas déchiffrer ses
messages et aucun round n’est créé pour ce salon. Le diagnostic n’interrompt pas la réception
des salons non chiffrés. Un nouveau contrôle réévalue la situation.

La réception continue repose sur un unique `/sync` par
connexion, partagé avec les événements d’appel. Son `next_batch` est conservé dans le journal
Galaris et n’avance qu’après admission complète du lot. Une connexion créée avant cette garantie
établit une seule baseline lors de l’upgrade ; une nouvelle connexion traite immédiatement son
premier lot. Un lot rejoué est dédupliqué par l’identifiant d’événement.

Le bridge prend en charge :

- texte, emotes, réponses `m.in_reply_to`, historique et annuaire utilisateurs ;
- images, documents, audio et vidéo référencés par URI `mxc://` ;
- upload streaming borné et download authentifié, avec repli pour les anciens homeservers ;
- notes vocales OGG/Opus envoyées comme `m.audio`, avec le marqueur vocal compris par les clients
  Element.

Les pièces jointes conservent l’URI du Service Matrix et ne sont téléchargées qu’à la demande dans un
temporaire serveur nettoyé après l’appel. Les noms, tailles annoncées et octets réellement
transférés sont bornés. Les `m.notice` ne créent
jamais de travail afin d’éviter les boucles entre bots. Une édition `m.replace` n’est pas interprétée
comme un nouveau message.

Le bridge ne possède pas les clés Megolm et ne revendique donc pas l’E2EE. Les événements et
fichiers chiffrés sont ignorés à l’entrée ; tout envoi vers une room chiffrée est refusé avant
l’upload ou l’émission pour éviter une fuite en clair. Les DM créés par Galaris utilisent une room
privée non chiffrée et sont enregistrés dans `m.direct`.

Référence : [spécification Matrix Client-Server](https://spec.matrix.org/latest/client-server-api/).

## OneBot 11

### 1. Configurer le compte et l’adaptateur

1. Dans **Services**, activer la Messagerie, sélectionner `one_bot` et renseigner le réglage
   Service `platform`, par exemple `qq`.
2. Associer `user_id` et `token` au schéma de connexion. Dans **Services → Connexions**,
   chaque agent fournit l’identifiant de son bot et son secret Bearer.
3. Configurer l’adaptateur en **WebSocket inverse Universal**, avec les messages au format
   **tableau de segments**. L’endpoint est `wss://votre-galaris/ws/onebot/<platform>/<user_id>` ;
   `ws://` convient sur un réseau local de confiance sans TLS. Un réseau local ou VPN joignable
   depuis l’adaptateur suffit, sans URL publique.
4. Envoyer `Authorization: Bearer <token>`, `X-Self-ID: <user_id>` et
   `X-Client-Role: Universal`. Les connexions séparées `API` et `Event` sont refusées.

Les anciens réglages globaux restent un mécanisme de compatibilité ; une nouvelle configuration
utilise le Service et les connexions de ses agents. **Tester la réception** appelle `get_login_info`
et vérifie l’identité du bot ; ce contrôle ne prouve pas qu’un message humain est arrivé.

### 2. Réception, droits et reconnexion

Les identifiants numériques sont normalisés en chaînes dans Galaris, qui conserve aussi les
identifiants alphanumériques des autres adaptateurs. Le compte du bot est relié à l’agent.
Chaque événement est revérifié contre la connexion active et sa configuration courante.
Le dialogue avec un contact inconnu attend l’accord du manager dans **Superviser → Permissions** ;
un refus ne produit aucune réponse. Le journal canonique déduplique les messages et fournit
l’historique paginé, sans exiger les extensions d’historique de NapCat ou Lagrange.

Les appels et réponses sont isolés par connexion, secret et socket. Une reconnexion remplace
l’ancien socket sans lui permettre de résoudre les appels du nouveau. Un envoi dont la réponse
est perdue devient incertain et n’est pas réessayé automatiquement. Les segments `text` utilisés
à l’envoi conservent comme texte toute chaîne ressemblant à un code CQ.

Le lecteur reste disponible pendant l’admission, avec une file de 64 événements et des trames
d’au plus 1 Mio. Une saturation ferme le socket avec le code `1013`. À la déconnexion, le
traitement dispose de cinq secondes pour vider la file ; un délai dépassé est journalisé.
OneBot ne fournit pas d’acquittement durable des événements : les messages encore absents du
journal lors d’une interruption ou envoyés pendant une déconnexion ne sont pas garantis
récupérables. Les fichiers et notes vocales ne font pas partie des capacités déclarées.

### 3. Vérifier localement

```bash
make tests-python ARGS='bridge/one_bot/tests app/conversation/tests/test_contact_authorization.py'
```

Le parcours commun utilise un adaptateur synthétique sur un vrai WebSocket local de l’API
assemblée : authentification, réception numérique, doublons, permissions, historique et réponse.
Les tests couvrent aussi l’isolation des sockets, les trames invalides, les délais et les
reconnexions. Un essai avec la version réelle de NapCat ou Lagrange reste nécessaire pour
qualifier son accès au compte distant et ses extensions propres.

Référence : [spécification officielle OneBot 11](https://github.com/botuniverse/onebot-11).

## Notes vocales communes

PyAV est une dépendance directe. La conversion n’appelle aucun binaire `ffmpeg` de l’hôte. Les
limites partagées se trouvent dans la zone avancée de **Préférences → Messagerie** :

```text
MESSENGER_CONTENT_MAX_MB=1000
MESSENGER_VOICE_MAX_DURATION_MINUTES=15
```

Le pipeline entrant existant télécharge la pièce jointe audio puis utilise le modèle de
transcription configuré. L’outil `messenger_send_audio_message` produit le TTS de l’agent et appelle
la capacité native `VOICE_NOTES` de Telegram, WhatsApp ou Matrix ; les autres bridges conservent le
fallback fichier.

## Appels vocaux Matrix

Avec une connexion Matrix active et `VOICE_ENABLED=true`, Matrix est aussi enregistré comme
`CallProvider`, en parallèle des autres fournisseurs vocaux configurés. Le bridge implémente les
événements VoIP v1 `m.call.invite`, `answer`,
`candidates`, `select_answer`, `negotiate`, `reject` et `hangup`, puis échange l’audio WebRTC en PCM
mono 48 kHz avec `app.voice`.

Prérequis :

- le compte bot est membre de la room ;
- la room contient exactement le bot et un interlocuteur ;
- les événements de signalisation ne sont pas chiffrés ;
- le homeserver expose idéalement `/_matrix/client/v3/voip/turnServer` avec des identifiants TURN ;
- la réponse automatique est activée sur la connexion Chat de l’agent et son driver prend en charge la voix.

L’auto-réponse respecte `VOICE_AUTO_ANSWER_ENABLED` et la durée de l’invitation. Le flux `/sync`
reste unique : un bus interne diffuse les événements d’appel au transport afin d’éviter deux
consommateurs concurrents du même curseur.

Ce mode couvre les appels Matrix VoIP classiques 1:1. Les rooms chiffrées, Element Call/MatrixRTC
et les appels de groupe ne sont pas pris en charge.

Référence : [spécification Matrix Client-Server — Voice over IP](https://spec.matrix.org/latest/client-server-api/#voice-over-ip).

## Mise à niveau et validation

Après modification de la configuration ou installation initiale :

```text
make upgrade-deps-back
make sync-db
make typecheck
make tests
```

Scénario manuel minimal pour chaque bridge : texte aller-retour, image, document, note vocale
entrante avec transcription, réponse vocale native, redémarrage sans rejeu, expéditeur refusé et
erreur distante sans secret dans les logs. Pour Matrix, lancer ensuite un appel depuis un client
compatible VoIP v1 et vérifier l’auto-réponse, l’audio bidirectionnel, l’interruption et le raccrochage.
