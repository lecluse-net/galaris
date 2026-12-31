<p align="right"><strong>Français</strong> · <a href="../../en/dev/desktop.md">English</a></p>

# Client desktop Electron

Le package indépendant `desktop/` réutilise l’interface du serveur et embarque
le sélecteur de serveur, les réglages MCP locaux, la barre d’onglets Vue/Quasar et le moteur Electron.
Le paquet Linux inclut aussi le pilote Wayland. Les vues distantes restent isolées des opérations locales.
Voir la décision [0292](../../../_bmad-output/decisions/0292-desktop-client.md) et le
[parcours utilisateur](../user/desktop.md).

## Construire et vérifier

```bash
make build-desktop    # préparer la version Linux locale pendant le développement
make start-desktop    # lancer la dernière version locale sans compiler ni installer de .deb
bash bin/desktop.sh install     # créer/actualiser package-lock.json dans Docker
bash bin/desktop.sh build    # types stricts et builds du lanceur/main/preload
make tests-desktop    # build, règles unitaires, parcours Electron sous Xvfb
bash bin/desktop.sh package  # AppImage et .deb x64 dans desktop/release/
bash bin/desktop.sh package-deb  # paquet local x64 dans artifacts/desktop/deb/
bash bin/desktop.sh package-windows # installateur Windows x64 non signé, Docker/Wine
```

Ces commandes n’utilisent pas la stack applicative ni ses secrets. Les dépendances sont
conservées dans un volume Docker identifié par le verrou. Les diagnostics et captures
synthétiques sont sous `artifacts/desktop/`. Les tests désactivent le sandbox Chromium
uniquement dans leur conteneur isolé ; le client livré conserve `sandbox: true`.

Fermez Desktop avant de lancer `make start-desktop`. Electron réutilise le profil
Galaris, y compris les identifiants du relais VNC, et ramène au premier plan
toute instance déjà ouverte. Sous Ubuntu avec AppArmor, le lancement local peut
nécessiter une autorisation `userns` pour le chemin absolu de
`artifacts/desktop/local/linux-unpacked/galaris-desktop`.

Pour tester le paquet Debian sous Ubuntu avec AppArmor, fermez Galaris et installez
le fichier `.deb` que vient de produire `package-deb`. Il remplace la version installée,
même si le numéro de version est identique. Ouvrez ensuite Galaris depuis le menu
des applications ou lancez `galaris-desktop --ozone-platform=wayland` dans votre session
Wayland. Le profil AppArmor du paquet s’applique à `/opt/Galaris/galaris-desktop`.
Un lancement direct depuis `linux-unpacked/` peut échouer avant le chargement de l’application.

Le lanceur réutilise les composants natifs Quasar de la référence graphique et la palette
Solaire partagée. Il suit le thème du système et propose les catalogues en/fr/zh selon sa
langue. L’interface distante conserve sa propre langue et ses réglages utilisateur.
Son titre HTML suit le titre de `PageHeader` via Quasar Meta, avec les libellés de navigation
autorisés et traduits en repli et la route parente la plus précise pour une page imbriquée.
Electron reprend les changements de
ce titre pour chaque onglet, y compris lorsqu’il est en arrière-plan.

`server.json` contient seulement l’origine du serveur dans le répertoire utilisateur Electron.
L’écriture atomique de ce petit fichier ne cède pas la main à une annulation concurrente.
Les cookies, caches et stockages web vivent dans une partition persistante distincte pour
chaque origine. L’HTTP est accepté uniquement en développement pour les adresses loopback.
Une connexion échouée conserve le dernier serveur enregistré et laisse le lanceur utilisable.

Le protocole local `galaris-desktop:` sert seulement les assets embarqués. Le preload expose
les opérations bornées du lanceur et des onglets ; chaque invocation vérifie la fenêtre,
le frame principal et l’URL exacte, avec des autorisations distinctes pour les deux interfaces.
Les onglets distants sont des `WebContentsView` sans preload ; seule la barre locale en
possède un. Chaque vue conserve son état pendant la sélection d’une autre vue, avec une
partition serveur commune. Les nouvelles fenêtres de même origine deviennent des onglets ;
les aperçus blob/data restent des fenêtres isolées. Une commande de fermeture d’onglet
ferme directement la vue, même pour le dernier onglet. La fermeture de la fenêtre,
le changement de serveur et l’installation continuent de respecter `beforeunload`.
Un refus conserve la vue concernée. Lorsqu’on quitte l’application,
le premier refus ouvre une confirmation native sur la fenêtre principale. **Annuler**
conserve les onglets encore ouverts. **Quitter sans enregistrer** les ferme tous et termine
le processus. Aucune liste d’onglets n’est persistée.
La session active les dictionnaires Hunspell `fr` et `en-US` sur Windows/Linux ; les mots
restent traités localement. Electron télécharge les dictionnaires depuis son CDN par défaut.
Le menu contextuel expose les suggestions, l’ajout au dictionnaire et les actions d’édition.
Les éditeurs `rich-text` conservent leur menu spécifique ; Maj+clic droit laisse passer
le menu natif sans modifier la sélection. Les liens internes ouverts en onglet sont isolés
de leur fenêtre d’origine, conformément aux consommateurs `noopener` existants.
Les aperçus n’ont aucun preload.
La barre locale est une vue native placée au-dessus des vues distantes. Dans le shell
Galaris (`.page-container`), un adaptateur isolé réserve sa hauteur dans le contenu et
observe le retrait gauche, le thème, la surface de la page et les modales ou aperçus
plein écran visibles. Il transmet uniquement
ces valeurs de présentation via des messages console bornés du frame principal de
l’origine sélectionnée, sans exposer d’API distante. Le processus principal borne le
retrait et recalcule les vues au changement d’onglet, au zoom et au redimensionnement.
Tant qu’une modale ou un aperçu plein écran est ouvert dans l’onglet actif, Electron
masque la barre et donne à la vue toute la zone de contenu. La barre revient à la
fermeture de la dernière modale ou du dernier aperçu.
Le menu latéral garde toute sa hauteur. En dessous de 1024 pixels CSS, ou sans ce shell
(connexion externe, ancienne interface), la barre reprend toute la largeur au-dessus
de la vue. L’adaptateur et ses observateurs disparaissent avec le document ; le serveur
n’a pas besoin d’être recompilé pour cette disposition.
Les permissions refusent les frames et origines tierces et demandent un accord natif pour
les capacités prises en charge. Les schémas de programmes locaux ne sont jamais transmis
à `shell.openExternal`. Les certificats invalides restent refusés.

## Relais MCP

Le processus principal découvre les configurations utilisateur connues et les fichiers
choisis dans le sélecteur natif. Il conserve l’empreinte de la configuration partagée
pour chaque serveur Galaris. Le renderer local reçoit les résumés et états des MCP.
Les commandes, arguments, URL locales et variables restent dans le processus principal.
Les instances `stdio` démarrent à la demande, par session MCP.

Le partage crée un Service HTTP sous le privilège `SERVICE_EDIT` de la session web.
La session sert à l’inscription explicite, puis le poste utilise un secret limité à ce
relais. Le serveur conserve un secret différent dans la configuration protégée du
Service. Les secrets côté poste utilisent le coffre du système lorsqu’il est disponible.
Sous Linux sans coffre utilisable, les réglages utilisent un fichier utilisateur en mode
`0600`.

Sur le réseau, le poste récupère les demandes et envoie les réponses par POST HTTPS sur
l’origine existante de Galaris, via la pile réseau Chromium. Le backend accède au MCP
représentant le poste par son endpoint HTTP authentifié sur le port d’écoute interne
existant. Les droits de connexion et de fonction suivent le chemin MCP habituel.
Les requêtes en transit sont chiffrées, expirent, sont réclamées une fois et sont supprimées après livraison
ou expiration. Les vues HTML suivent le même relais que les outils. Le processus principal
refuse les lectures de ressources dont l’URI utilise le schéma `file:`. Les notifications
spontanées et les demandes de sampling ou d’elicitation restent locales.

## Capture ponctuelle dans le Chat

Le processus principal associe une clé éphémère à l’onglet desktop qui envoie un
message du Chat. Il établit la présence via le même point d’entrée HTTPS et ajoute
la clé à la requête du message. Le backend associe cette présence à un compte et à
une famille de session web active. Si un tour fusionne des messages de provenances
différentes, le catalogue n’expose pas `chat_screenshot`. La garde de l’outil relit
la session et les droits de la discussion avant la demande, puis pendant l’attente.

Hors partage VNC, seule la fenêtre locale d’autorisation reçoit la permission Electron de capture
après sélection et geste utilisateur. Elle en extrait une image JPEG bornée et
arrête immédiatement la piste. La prévisualisation reste locale jusqu’à la
confirmation. La réponse chiffrée en transit dans PostgreSQL est supprimée à la
consommation ou à l’expiration. Après validation du tour courant, le Service Chat
enregistre les octets dans le stockage de fichiers gérés du serveur. L’outil renvoie
l’URI canonique `file://<uuid>`, le nom et le type MIME. L’agent peut joindre le fichier
en utilisant cette URI. La fermeture de l’onglet, la déconnexion et l’expiration
invalident les demandes en cours.

## Captures pendant le partage VNC

Le processus principal de Desktop ouvre un seul WebSocket sortant sur
`/ws/desktop-vnc`, avec le même hôte et le même port que Galaris. La première
trame authentifie le compte et le poste. Les jetons restent hors de l’URL.
L’enregistrement, le consentement, les demandes MCP, les commandes, les JPEG
et les captures automatiques du Chat passent par ce canal. Le proxy doit
transmettre la mise à niveau HTTP sur le chemin `/ws/`. Le client installé
utilise WSS. WS en clair reste limité au développement sur la boucle locale.
Aucun port entrant, serveur VNC réseau ou tunnel RFB n’est nécessaire.

Le menu natif regroupe l’activation, l’état, les erreurs et l’arrêt. Une vue locale
isolée (`WebContentsView` sans preload), détachée de toute fenêtre, conserve une
seule piste vidéo sans audio, sélectionnée via le portail PipeWire sous Wayland.
Chaque demande autorisée utilise la piste en cours. Les contrôles serveur et le
stockage du Chat restent applicables. Le relais WebSocket expose aussi `vnc_open`,
`vnc_status`, `vnc_screenshot` et `vnc_close` via le point d’entrée MCP de l’agent.
Il renvoie un bloc image JPEG borné, absent du reçu persistant. La fermeture d’une
session agent libère sa réservation. Seul le poste peut activer le partage.

`vnc_open` et `vnc_status` indiquent le mode d’observation avec `view_only`.
Pour chaque capture, Desktop attend jusqu’à 400 ms que la vidéo présente une
trame. Si le bureau reste immobile, le JPEG disponible reste consultable avec
`refreshed=false`. Seul `refreshed=true` confirme la présentation d’une trame
pendant la demande, sans garantir un changement visuel. Le compteur `frame`
numérote les captures. Une nouvelle demande de fermeture de la dernière session
fermée par son propriétaire laisse la session suivante intacte.

Les coordonnées partent du coin supérieur gauche du JPEG (`width`, `height`).
`source_width` et `source_height` décrivent la piste vidéo avant réduction.
Quand ces dimensions changent, `geometry_generation` augmente, même si le JPEG
garde la même taille. Desktop écarte une capture redimensionnée pendant l’encodage.
Le serveur vérifie la session, les dimensions du JPEG décodé et la limite de
375 000 octets. Les anciens clients peuvent omettre les deux dimensions source.
Le portail conserve son repère local. Les coordonnées globales du poste et le
pilotage des entrées ne sont pas disponibles via ce partage.

## Prototype de contrôle Wayland

Le contrôle manuel lance `galaris-wayland` dans un processus distinct.
Le paquet Linux fournit ses sources et sa licence dans `resources/wayland-source`.
Le pilote utilise les bibliothèques système LibVNCServer, LibVNCClient, GLib,
GdkPixbuf et PipeWire. Sur Debian, vérifiez notamment `libvncserver1`, `libvncclient1`,
`libpipewire-0.3-0` et un portail `xdg-desktop-portal` compatible RemoteDesktop et
ScreenCast. Le pilote demande un moniteur, sa taille logique et les deux périphériques.
Il refuse toute sélection incomplète. Le flux doit fournir des pixels RGB ou BGR
sur quatre octets en mémoire accessible au processeur. Un changement de format
met fin au partage. Voir la [décision 0345](../../../_bmad-output/decisions/0345-desktop-wayland-control.md).

Le menu à droite des onglets de Desktop gère l’autorisation. Le monde isolé
de Desktop identifie la conversation privée grâce aux attributs du Chat.
Le serveur associe une nouvelle session de capture à l’onglet, au salon direct,
au propriétaire de l’agent et au relais `vnc`. Le partage autorisé dans Desktop
fournit les outils au chat privé sans créer de connexion persistante pour l’agent.
Les restrictions du service et celles d’une éventuelle connexion existante s’appliquent.
Seule l’empreinte de cette autorisation figure dans `control_binding`.
Le serveur revérifie les droits toutes les cinq secondes sur le WebSocket.
Un refus ou la rupture du canal coupe le partage. Desktop ne reconnecte pas
automatiquement la session et ne rejoue aucune commande.

La case native `vnc-agent` autorise le démarrage par l’agent du chat privé courant.
Elle établit le même relais sans ouvrir le portail. Dans ce mode, `vnc_open`
lance le pilote et `vnc_close` le libère en conservant l’autorisation locale.
La révocation ferme le relais et annule une éventuelle sélection en cours.

Un nouveau message dans cet onglet permet au moteur interne Rig de proposer
les outils autorisés si le modèle accepte les images. Quand `vnc_open` est disponible,
chaque appel au modèle reçoit le skill `galaris-vnc` dans le prompt système.
Il explique comment observer, agir, vérifier le résultat et signaler un refus.
Les outils soumis à approbation restent exclus. Une capture alimente l’appel multimodal
suivant. Le journal conserve les métadonnées sans le JPEG. Les appels MCP
externes restent limités à l’observation distincte.

Avec `view_only=false`, l’agent peut appeler `vnc_type`, `vnc_press` et
`vnc_mouse` sous ses droits MCP. Chaque action exige le numéro `frame` de la dernière capture avec
`refreshed=true` et le consomme dès le début de l’envoi. La souris exige aussi
la même `geometry_generation`. Le pilote reçoit les événements clavier et
souris au format attendu par RFB. Lors d’une fermeture par le propriétaire ou
d’une révocation locale, Desktop interrompt la séquence et tente de relâcher
les touches et boutons avant de fermer le pilote. Une erreur de transmission
interdit tout rejeu automatique et met fin au partage. Au bout de cinq secondes,
Desktop interrompt une action encore en cours et tente de relâcher les entrées.
Des caractères peuvent déjà avoir été saisis.

Sur un bureau Wayland de test, vérifier le refus du portail, puis autoriser
le contrôle. Depuis le chat privé, demander à l’agent d’ouvrir la session, localiser un
éditeur dans le JPEG et cliquer. Reprendre une capture avant de saisir
`Bonjour, été !`, puis relire l’image. Tester une échelle fractionnaire et
la révocation en cours de saisie. Vérifier séparément la réception du JPEG
dans la requête du modèle multimodal. Ces essais réels restent à qualifier.

## Distribution et mises à jour

`electron-builder` produit NSIS Windows, AppImage et Debian Linux. Le client repère
le tag stable `desktop-X.Y.Z` le plus élevé au-dessus de sa version dans les publications
publiques de `lecluse-net/galaris`. Il ignore les tags serveur, les brouillons et les
préversions, puis confie le flux `latest.yml` ou `latest-linux.yml` de cette publication à
`electron-updater`. L’URL du serveur choisi ne peut pas modifier ce flux. Windows et
AppImage téléchargent automatiquement et proposent un redémarrage explicite. La fermeture
seule n’installe rien. Le paquet Debian reste une mise à niveau manuelle. Les sessions
utilisateur sont conservées pendant une mise à jour.

Les échecs de mise à jour et de démarrage sont conservés localement dans
`desktop-update.log`, à côté de `server.json`, avec étape, version, cause, code d’erreur,
statut de sortie lorsqu’il est fourni et pile. Deux fichiers bornés sont conservés ; les
identifiants et paramètres sensibles des URL sont retirés avant écriture. Une erreur de
stockage du diagnostic est signalée dans le lanceur sans masquer l’erreur initiale.
Aucune télémétrie externe n’est ajoutée par le client.

Le workflow `Desktop client` vérifie et construit des aperçus sur les runners natifs Linux
et Windows. `Publish release` continue de publier les sources du serveur à partir des
tags `X.Y.Z`, avec le changelog du serveur. Il ne construit pas les installateurs Desktop.

Pour préparer une nouvelle version Desktop, exécuter une seule fois
`bash bin/desktop.sh prepare-release patch` pour un correctif (0.4.0 → 0.4.1)
ou `bash bin/desktop.sh prepare-release minor` pour une nouveauté (0.4.0 → 0.5.0).
La commande incrémente la version Desktop dans les deux manifestes sans créer de commit
ni de tag. Les compilations Linux et Windows réutilisent cette version indépendamment du serveur.
Vérifier qu’elle dépasse la dernière version Desktop publiée. Exécuter `make release-check RELEASE_REF=<commit>`
sur le commit final avant de créer ou de pousser le tag `desktop-X.Y.Z` correspondant.
Le tag déclenche le workflow gardé `Publish desktop`, qui peut aussi être lancé manuellement
pour un tag existant. Il qualifie à nouveau le commit exact, construit NSIS Windows, AppImage
et Debian x64 à partir de ces sources et ajoute les trois installateurs, le blockmap NSIS et
les deux manifestes de mise à jour à un seul brouillon. Il vérifie que le transfert est complet
avant de publier, sans définir cette version comme dernière release du dépôt. Les téléchargements
officiels sont joints à la publication `desktop-X.Y.Z` dans les
[Releases GitHub](https://github.com/lecluse-net/galaris/releases).

Si le transfert échoue après création du brouillon, il reste privé. Vérifier avec
`gh release view desktop-X.Y.Z --json isDraft`. S’il s’agit toujours d’un brouillon,
le supprimer avec `gh release delete desktop-X.Y.Z` sans `--cleanup-tag`, puis relancer
le workflow pour le tag inchangé. Ne pas modifier ni supprimer une publication existante.
Aucun build ne publie directement via electron-builder. Les tests fonctionnels restent
dans `Desktop client`, séparément des deux workflows de publication.

Pour une publication Windows signée, configurer les secrets GitHub
`DESKTOP_WINDOWS_CERTIFICATE` (PFX encodé base64 ou URL reconnue par electron-builder) et
`DESKTOP_WINDOWS_CERTIFICATE_PASSWORD`. Le workflow de publication exige la signature et
échoue si elle manque ; les builds de prévisualisation peuvent rester non signés.
Le certificat et son identité d’éditeur doivent rester cohérents pour les mises à jour.
Ne jamais placer de certificat ou jeton GitHub dans le dépôt ou les assets distribués.

Avant livraison, vérifier sur Windows et Linux réels : installation, relance, connexion,
micro/caméra, appels, téléchargements, notifications et passage d’une version publiée à la
suivante avec conservation de session. Les tests synthétiques de mise à jour couvrent les
contrôles concurrents, l’échec/réessai, la progression et le redémarrage choisi. Le vrai
moteur télécharge un fichier synthétique, refuse une empreinte corrompue et réussit au réessai ; ils ne
prouvent pas l’installation signée sur un poste réel ni les périphériques physiques.
