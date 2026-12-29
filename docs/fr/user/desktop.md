<p align="right"><strong>Français</strong> · <a href="../../en/user/desktop.md">English</a></p>

# Installer Galaris sur Windows ou Linux

[Retour au guide utilisateur](README.md)

Le client desktop ouvre votre serveur Galaris dans une fenêtre dédiée. Le serveur et
une connexion réseau restent nécessaires ; l’installateur n’installe pas le serveur.
La PWA et l’accès navigateur restent disponibles.

## Installer et se connecter

Dans les [Releases GitHub](https://github.com/lecluse-net/galaris/releases), repérer la
version stable `desktop-X.Y.Z` la plus élevée et choisir le fichier adapté à votre système x64.
La publication marquée **Latest** correspond au serveur et ne fournit pas d’installateurs Desktop.

- **Windows :** lancer `Galaris-<version>-x64.exe`, puis ouvrir Galaris depuis le menu Démarrer.
- **Ubuntu avec AppArmor :** installez `Galaris-<version>-amd64.deb` et lancez Galaris
  depuis le menu des applications. Le paquet fournit le profil nécessaire au bac à sable
  de Chromium. Si vous voyez « No usable sandbox » ou « SUID sandbox helper » en lançant
  une copie autonome, utilisez le paquet installé et gardez le bac à sable activé.
- **Linux avec AppImage :** placer `Galaris-<version>-x86_64.AppImage` dans un dossier personnel
  accessible en écriture, autoriser son exécution dans les propriétés du fichier et l’ouvrir.
  Selon la distribution, le support FUSE des AppImages peut être nécessaire.
- **Debian/Ubuntu :** `Galaris-<version>-amd64.deb` est une alternative intégrée au système.

Au premier lancement, saisir l’adresse **HTTPS** de Galaris fournie par votre administrateur,
par exemple `https://galaris.example.org`, puis **Se connecter**. Utiliser l’adresse de base,
sans chemin ni paramètres. Les certificats HTTPS doivent être reconnus par le système.
S’authentifier ensuite dans l’interface Galaris habituelle.

Le client retrouve le serveur au prochain lancement et conserve sa propre session, séparée de
celle du navigateur. Les règles de durée et de révocation des sessions restent celles de Galaris.
Chaque adresse de serveur possède ses propres cookies et données locales. Pour changer de
serveur ou réessayer après une erreur réseau, utiliser **Galaris → Changer de serveur…**.
Fermer cette fenêtre de configuration ramène à la fenêtre Galaris déjà ouverte.

## Partager un MCP local

Ouvrir **Galaris → MCP locaux** dans le menu du client. **Découvrir** lit les
configurations utilisateur de Claude Desktop, Codex, Visual Studio Code et Cursor.
Pour une autre application ou une configuration de projet, utiliser **Importer une
configuration** et choisir un fichier MCP JSON ou TOML. La découverte se limite à
ces fichiers de configuration. Les serveurs découverts restent privés.

Activer l’interrupteur du MCP voulu. Le compte connecté doit pouvoir modifier
les Services. Le serveur sélectionné ajoute alors un **Service MCP HTTP** portant le
nom détecté. Dans **Services & connexions**, créer ou choisir une Connexion pour
l’agent, tester la découverte et régler les permissions des fonctions. Pour les
utiliser dans le Chat, autoriser aussi les outils voulus dans **Outils en conversation**.

Le code du Service reprend le nom affiché dans **MCP locaux**. Par exemple, `inventaire`
expose la fonction `stock` sous `inventaire_stock`. Les espaces et les caractères incompatibles
sont adaptés au format des noms d’outils. Si le code est déjà pris, choisir un autre nom dans la
configuration locale. Pour un ancien Service MCP au code `desk_…`, désactiver puis réactiver le
partage pour renommer sur place le Service avec ses connexions et permissions de fonction. Les
prochains appels utilisent le nouveau code. Si le nom est réservé ou déjà pris, le relais reste
utilisable avec son ancien code.

Les outils du MCP s’exécutent avec les droits de l’application locale. Le relais
refuse les lectures directes de ressources `file://` sur le poste.

La Connexion de l’agent se crée sans compte ni mot de passe. Si le MCP demande un
jeton, renseigner ses en-têtes HTTP dans le fichier MCP local ou utiliser une variable
d’environnement disponible dans le client. Par exemple, `bearer_token_env_var` donne
le nom de la variable qui fournit le jeton. Le client présente ces identifiants au MCP
sur le poste. Si le MCP HTTP ou SSE refuse l’accès au moment du partage, le client
affiche le refus avant d’enregistrer le Service. Corriger la configuration, puis choisir
**Découvrir** et réessayer. Les commandes `stdio` utilisent leur environnement configuré.

Le client prend en charge les commandes `stdio` et les endpoints Streamable HTTP
ou SSE en boucle locale. Le poste contacte uniquement l’adresse HTTPS de Galaris
pour le relais. Aucun port entrant supplémentaire n’est nécessaire. Si le réseau
filtre le trafic HTTPS, il doit autoriser les requêtes du client vers votre instance.

Le partage est propre au poste et au serveur sélectionné. Fermer le client ou mettre
le poste en veille rend les MCP indisponibles. Une modification de la configuration
détectée par **Découvrir** suspend le partage jusqu’à une nouvelle approbation.
Désactiver le partage conserve le Service et les réglages de Connexion.
Supprimer le Service dans Galaris révoque le relais côté serveur.

## Autoriser des captures à la demande

Desktop ouvre une connexion WebSocket sécurisée vers l’adresse habituelle de Galaris.
Le poste ne reçoit aucune connexion entrante. Il n’y a aucun port VNC à ouvrir ou à
rediriger. Si un proxy filtre les connexions, il doit autoriser le passage de HTTPS
à WebSocket sur `/ws/desktop-vnc`. Si la liaison est interrompue, relancez le partage.

Une fois connecté, cochez **Galaris → VNC · Autoriser les captures sans confirmation**.
Sous Linux Wayland, choisissez l’écran ou la fenêtre dans le sélecteur du système.
Sous Windows et Linux X11, le partage utilise l’écran principal. Tout ce qui apparaît
sur la source partagée peut être visible, y compris les notifications.

Le compte doit pouvoir modifier les Services pour enregistrer le relais `vnc`.
Desktop enregistre ce relais automatiquement. Tant que le partage est actif,
le serveur peut demander plusieurs
captures sans nouvelle validation sur le poste, y compris depuis le Chat. Le client
envoie une image par demande. Cette option ne donne pas accès au clavier ni à la souris.

Si vous redimensionnez la fenêtre partagée pendant une capture, l’agent peut devoir
demander une nouvelle image. Le partage reste actif sur la même source.

La coche dans **☰ → Galaris** indique que le partage est actif. Décochez l’option
pour l’arrêter. En cas d’échec, rouvrez ce menu pour connaître la raison et réessayer.
L’arrêt de la source depuis le système, un changement de serveur ou un redémarrage
du client désactivent aussi le partage.

## Autoriser le contrôle sous Wayland

Sous Linux Wayland, le contrôle se limite au **chat privé avec l’agent autorisé**.
Activez le partage uniquement dans Desktop. L’agent du chat reçoit les outils
VNC autorisés pour la durée du partage, sans connexion à créer côté serveur.
Utilisez un agent interne avec un modèle compatible avec les images et les outils.
Le compte doit pouvoir enregistrer le relais dans les Services.

1. Arrêtez tout partage en cours. Ouvrez votre conversation directe avec l’agent
   dans Desktop, en mode standard.
2. À droite des onglets de Desktop, ouvrez le menu de partage et choisissez
   **VNC · Autoriser les captures, le clavier et la souris**.
   Desktop enregistre le relais et vérifie les droits de l’agent avant
   d’ouvrir la fenêtre du système. Autorisez un seul écran,
   le clavier et la souris.
3. Le témoin est gris à l’arrêt, orange pendant la demande et vert pendant le
   partage. Envoyez ensuite votre consigne dans ce chat. Selon ses droits,
   l’agent peut demander une capture à tout moment, déplacer la souris, cliquer
   puis demander une nouvelle image pour vérifier le résultat.
4. Cliquez sur **Arrêter le partage du bureau** à droite des onglets de Desktop.
   Changer de conversation ou d’onglet, verrouiller le poste ou suspendre
   la session coupe également le contrôle. Si les droits requis sont retirés,
   Desktop arrête le partage au prochain contrôle des droits,
   même si le chat reste inactif.

Le clavier agit sur l’application qui a le focus, même si elle change d’écran.
Utilisez un bureau de test sans données sensibles. Si vous avez lancé le partage
manuellement, il reste actif après la fermeture de la session de l’agent.
Les travaux autonomes, les discussions de groupe,
le mode Deep et les clients MCP externes ne peuvent pas piloter le poste.

### Laisser l’agent démarrer et arrêter le partage

Dans le chat privé, ouvrez **☰ → Galaris** et cochez **VNC · Autoriser l’agent
de ce chat à lancer le partage de l’écran, du clavier et de la souris**.
Cette option est décochée par défaut. Le témoin bleu indique que l’agent peut
demander le partage. À ce stade, Desktop ne capture rien.

Envoyez votre consigne. Quand l’agent appelle `vnc_open`, Wayland vous demande
de choisir l’écran et d’autoriser le contrôle. Le témoin passe au vert une fois
le partage actif. L’agent peut demander des images avec `vnc_screenshot` et
agir avec `vnc_mouse`. Avec `vnc_close`, il libère l’écran et le témoin
redevient bleu. Toute nouvelle ouverture repasse par le sélecteur système.

Décochez l’option pour retirer l’autorisation, même pendant une demande.
L’arrêt manuel d’un partage en cours la retire aussi. Elle se termine en cas de
changement de chat ou d’onglet, à la fermeture du client ou après cinq minutes
sans nouvel envoi dans le chat.

Si l’option échoue, vérifiez la disponibilité du portail RemoteDesktop et des
[bibliothèques du pilote](../dev/desktop.md). Les captures seules restent
accessibles par l’autre option du menu.

## Montrer une partie de son écran à un agent

Pour une capture ponctuelle, vous n’avez aucun partage à activer. Dans une
discussion lancée depuis Desktop, l’agent appelle l’outil MCP `chat_screenshot`
du Service **Chat**. La demande s’ouvre sur le poste et dans la session qui
a envoyé le message. L’outil est réservé
aux tours de discussion textuels du Chat interne.

Lorsque le partage VNC est désactivé, choisir un écran ou une fenêtre, prendre la capture et vérifier son aperçu. Seul
le bouton **Envoyer la capture** téléverse l’image vers le serveur Galaris.
**Refuser** ou fermer la fenêtre annule l’envoi. Chaque demande nécessite une
nouvelle décision. Galaris enregistre l’image comme fichier privé de l’agent
et renvoie une URI `file://…` que l’agent peut joindre à son message.

## Onglets et orthographe

À gauche des onglets, les flèches **Précédent** et **Suivant** parcourent l’historique
de la page dans l’onglet actif. Elles sont désactivées lorsqu’aucune page n’est disponible
dans ce sens. Le bouton **Recharger** ou **Ctrl+R** recharge la page de l’onglet actif.
Le bouton **☰** ouvre les menus de l’application (changement de serveur,
mises à jour, édition, onglets et affichage) ; la barre de menus classique est masquée.
Les raccourcis **Alt+Gauche** et **Alt+Droite** restent disponibles.
Sur un écran large, cette barre compacte se place à droite du menu latéral, au-dessus
du titre de la page, et suit le repli du menu. Seul l’onglet actif rejoint la page ; les
autres restent espacés de son bord. En fenêtre étroite, ou sur une page externe,
la barre occupe toute la largeur au-dessus du contenu.
Les modales et les aperçus plein écran masquent la barre d’onglets. Elle revient à la
fermeture de la dernière fenêtre superposée.

Le bouton **+**, après le dernier onglet, ou **Ctrl+T** ouvre une nouvelle page Galaris. **Ctrl+W** ferme l’onglet
courant ; **Ctrl+Tab** et **Ctrl+Maj+Tab** changent d’onglet. Les liens internes ouverts
avec Ctrl+clic, le bouton central ou « Ouvrir le lien dans un nouvel onglet » restent dans
la fenêtre. Chaque page conserve sa navigation et ses brouillons pendant les changements
d’onglet. Les onglets partagent la session du serveur ; au redémarrage, seule sa page
d’accueil est rouverte. Fermer un onglet est immédiat, même avec VS Code ouvert.
Le dernier onglet ferme la fenêtre sans confirmation.
Chaque onglet affiche le titre de sa page courante et suit les changements
de page et de langue. Cette information vient de l’interface servie par Galaris : le
serveur doit aussi être à jour pour remplacer l’ancien titre uniforme « Galaris ».

La vérification orthographique français/anglais est activée dans les champs de texte
qui l’autorisent. Un clic droit sur un mot souligné propose des corrections et **Ajouter
au dictionnaire**. Les champs de texte enrichi hors Documents conservent leur menu
spécifique : utiliser **Maj+clic droit** pour accéder aux suggestions natives.
Les éditeurs de code peuvent désactiver cette vérification. Le premier
chargement des dictionnaires nécessite Internet ; le texte saisi n’est pas envoyé au
service de téléchargement des dictionnaires.

## Mises à jour

L’interface et les fonctionnalités web arrivent du serveur, comme pour la PWA. Une mise à jour
du serveur ne nécessite pas de réinstaller le client. Un rechargement peut être nécessaire.

Le client **Windows** et l’**AppImage Linux** recherchent séparément leurs mises à jour dans
les publications officielles `desktop-X.Y.Z` au démarrage, puis toutes les six heures. Le téléchargement se
fait en arrière-plan. Une fois prêt, choisir **Redémarrer pour mettre à jour**, après avoir
enregistré le travail en cours, ou **Plus tard**. Aucune installation n’est déclenchée par la
simple fermeture du client. **Galaris → Rechercher les mises à jour** permet de vérifier ou
de réessayer manuellement. Un téléchargement échoué n’empêche pas d’utiliser Galaris.
L’AppImage doit rester accessible en écriture à son utilisateur.

Si un éditeur signale des modifications non enregistrées, enregistrez-les avant de changer
de serveur ou de redémarrer pour installer une mise à jour.

Le paquet **Debian** ne se remplace pas automatiquement : télécharger le nouveau `.deb`
officiel et l’installer par-dessus l’ancien. Choisir l’AppImage pour les mises à jour intégrées.
Les versions de développement ne recherchent pas de mises à jour.
Si vous avez installé un aperçu construit avant l’arrivée de ce canal de mise à jour,
remplacez-le une fois manuellement par un installateur officiel. L’ancien aperçu ne peut
pas détecter ces publications Desktop.

## Permissions et limites

Le client demande une autorisation avant l’usage du micro, de la caméra, des notifications ou
de la lecture du presse-papiers par le serveur sélectionné. Les permissions du système
d’exploitation restent applicables. Les liens externes ouverts dans une nouvelle fenêtre
utilisent le navigateur habituel ; les aperçus de ressources restent isolés dans le client.
Les parcours de connexion OAuth conservent leur navigation HTTPS dans la même fenêtre.

Fermez la fenêtre principale ou choisissez **Galaris → Quitter** (**Ctrl+Q**) pour quitter
le client. Si un onglet signale des modifications non enregistrées, choisissez **Quitter sans
enregistrer** pour fermer l’application et abandonner ces modifications, ou **Annuler** pour
revenir à l’onglet. Cette version ne fonctionne pas dans la zone de notification et ne garantit
pas la réception de notifications quand elle est fermée.
Les appels et les notifications nécessitent une qualification sur votre système ; les tests
automatisés ne vérifient ni les périphériques physiques ni la livraison Web Push.

Les conversations, travaux et documents restent sur le serveur. Une désinstallation n’est pas
une déconnexion garantie : sur un appareil partagé ou cédé, se déconnecter dans Galaris avant
de désinstaller. Le changement de serveur conserve sa session locale pour un retour ultérieur.

En cas d’échec, vérifier l’adresse, le réseau et la validité du certificat. Ne pas désactiver
les protections HTTPS. Ne jamais transmettre de mot de passe ni de cookie au support.
