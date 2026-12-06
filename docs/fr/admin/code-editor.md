<p align="right"><strong>Français</strong> · <a href="../../en/admin/code-editor.md">English</a></p>

# Configurer l’éditeur de code conversationnel

Le runtime `code-executor` supervise code-server 4.141.0, dont l’image et le digest sont
figés dans `code-executor/Dockerfile`. La passerelle intégrée au backend utilise
`/api/code/gateway/` sur la même URL que Galaris et revalide les sessions HTTP et WebSocket.
Ne publiez pas le broker sur 8766 ni les sockets Unix de code-server.

## Origines et accès

`APP_HOST` est l’unique origine publique, par exemple `https://galaris.example.net`.
Aucun sous-domaine, port IDE public ou paramètre `CODE_EDITOR_ORIGIN` n’est nécessaire.
En production, Nginx transmet les requêtes et WebSockets de `/api/code/gateway/` au backend,
avec le Host et le protocole externes. Cette route conserve les en-têtes de l’IDE sans
hériter de la CSP du shell ni du traitement des fichiers statiques de l’application.
En développement (`APP_ENV=dev` exactement), Vite assure le même routage ;
`APP_HOST=http://localhost:8484` convient. Les autres labels exigent HTTPS pour l’éditeur.

Le cookie IDE est propre au chemin de sa session et reste HttpOnly, `SameSite=Strict` et
Secure en HTTPS. La passerelle filtre cookies applicatifs et bearer avant de contacter
code-server. Le shell et l’IDE partagent toutefois une origine navigateur : code-server
et ses extensions frontend appartiennent donc au même périmètre de confiance que le shell.
L’isolation des dépôts et processus reste assurée par le broker et les namespaces Linux.
Après préparation de la configuration et de la documentation, appliquez les changements
avec la procédure de mise à jour habituelle, sur demande explicite.

Attribuez `CODE_ACCESS` aux rôles humains concernés. Le propriétaire de l’agent reçoit
un grant explicite sur chaque nouvel espace présenté ; l’agent reçoit son propre grant.
Les grants enregistrés restent précis, distincts des accès Chat et Agent ; le panneau
ne propose plus de gestion du partage.
Les tickets de lancement durent 60 secondes, s’utilisent une fois et passent dans le
fragment URL. Les cookies IDE sont limités à la session, HttpOnly, Secure en HTTPS,
et rattachés à la famille de connexion du navigateur.

## Console embarquée

Le broker accède aux volumes de `ssh-executor` sur un réseau privé, avec un credential
indépendant initialisé par `code-secrets`. Chaque processus IDE reçoit seulement le
checkout autorisé, ses métadonnées Git et son profil. Les profils modifiables reçoivent
en lecture seule `.gitconfig`, `.config/git` et `.ssh` du compte Unix. Les autres dépôts,
secrets Galaris et le socket Docker ne sont pas montés dans l’éditeur.

Le lanceur est un composant de confiance : Bubblewrap utilise des namespaces Linux,
des identités non système et aucun capability dans l’éditeur. Les exceptions seccomp,
AppArmor et systempaths de Compose s’appliquent au broker. Elles exigent un hôte Linux
qui autorise les namespaces utilisateur. Un hôte incompatible doit annoncer l’IDE
indisponible ; il ne peut pas simuler la consultation avec un réglage visuel.
La Console agent conserve son interdiction de forwarding SSH.

Le répertoire doit être un checkout Git non bare à l’intérieur du home canonique.
Le home entier et les symlinks qui en sortent sont refusés. Les worktrees sont reconnus,
y compris leurs métadonnées communes dans ce home. Le serveur vérifie les identités des
répertoires à la découverte et sur les descripteurs utilisés pour les montages : une
connexion modifiée ou un dépôt remplacé ne redirige pas silencieusement un ancien espace.

## Console SSH externe

La Console externe utilise le compte SSH déjà configuré sur une cible Linux amd64 ou
arm64. Le noyau doit autoriser à ce compte les espaces de noms utilisateur et les
montages isolés. Le mode édition applique les restrictions Landlock sur les sockets
abstraits et les signaux lorsque le noyau les fournit. Le binaire Rust embarque VS Code et communique par
un canal SSH signé vers un socket Unix privé. Le déploiement ne requiert ni Python,
ni Bubblewrap, ni Docker, ni service systemd utilisateur sur la cible.

Dans **Connexions**, ouvrez la Console de l’agent et cliquez sur **Installer ou mettre à jour
galaris-exec**. Galaris chiffre en base la clé privée propre à cette installation et
place sa clé publique dans le binaire. Chaque demande signée répond à un défi émis
par le binaire et expire rapidement.
Après avoir vérifié la nouvelle version, la mise à jour ferme les sessions d’éditeur de
la connexion avant de basculer, même lorsque l’ancien éditeur ne répond plus. Les profils
de récupération restent disponibles. Enregistrez les fichiers ouverts avant la mise à jour.

`make update` maintient les installations gérées des connexions actives. Galaris
vérifie l’archive et l’isolation avant de sélectionner la nouvelle version et sa clé,
puis retire les versions obsolètes. La maintenance automatique ferme aussi les sessions
d’éditeur. Les opérations Console en cours ne sont pas interrompues et peuvent retarder la bascule.
Le retrait d’une ancienne installation gérée vérifie
son appartenance au compte et l’identité de ses éventuelles ressources Docker.
Cette migration utilise `/usr/bin/python3` pour exécuter l’ancien désinstallateur
si des composants de cette version sont encore présents.

Pour retirer une installation, fermez les sessions ouvertes puis utilisez
**Désinstaller galaris-exec** dans la configuration SSH de la connexion. L’action
conserve les dépôts, les profils d’éditeur et les reçus de la Console.

L’éditeur continue de monter seulement les dépôts autorisés, leurs métadonnées et les
éléments Git et SSH nécessaires. En consultation, les montages restent en lecture seule
et le processus est privé de réseau. Le tunnel utilise la clé de transport Console ;
Git utilise les clés de forge du compte. `chat_repository_show` exige une Console
active et peut présenter un dépôt sans installer de logiciel.

## Exploitation, récupération et vérification

Si `make update` échoue à l’étape `editors`, consultez le diagnostic privé indiqué dans
`/data/update-diagnostics/`. Il conserve l’étape et les causes reconnues ainsi que les
sorties techniques masquées. Pour `sessions_active`, fermez les sessions de toutes les
connexions du même compte Unix, y compris les éditeurs masqués. Pour un échec systemd,
consultez le journal du service utilisateur sur la cible. Une fois la cause corrigée,
relancez la mise à jour.

Le backend réconcilie les sessions toutes les dix secondes. Les flux revérifient les droits
et la connexion à la même fréquence. Les profils IDE sont conservés après expiration ou
révocation pour permettre une récupération autorisée ; leur conservation n’accorde aucun
accès. Le panneau ne propose pas de suppression de session ; le nettoyage des profils
devenus inutiles relève d’une maintenance administrateur après sauvegarde des brouillons.
Les quotas refusent une nouvelle instance au lieu d’évincer un buffer potentiellement sale.
Le broker accepte au plus huit IDE actifs et 64 profils conservés au total. La limite
de huit par compte Unix concerne les IDE actifs, pas les profils arrêtés.
L'instance synthétique mesurée occupait environ 510 Mio avec
un IDE ; ces limites correspondent au plafond mémoire de 8 Gio par défaut. Les extensions
et les dépôts plus lourds peuvent augmenter cette consommation ; surveillez ce plafond.
Les logs techniques du runtime sont bornés à 1 Mio par session. Les profils eux-mêmes
peuvent contenir des données de travail ; dimensionnez et surveillez le volume `code_profiles`.

Un profil appartient à une session humaine : dépôt (connexion Console et checkout),
utilisateur Galaris, mode lecture/édition et famille de connexion du navigateur.
La réouverture réutilise la session active correspondante ou un profil arrêté du même
utilisateur/dépôt/mode. Les autres connexions actives restent indépendantes.
Le chemin interne est `/var/lib/galaris-code/sessions/<uuid>/profile/`, dans le volume
`code_profiles` de la Console embarquée ou `profiles` du runtime distant.

Après une expiration, **Réessayer** revérifie les droits, la famille de connexion et
l'identité du dépôt, relance au besoin le même profil et renouvelle le cookie sans
remplacer l'iframe. Si le processus IDE a été arrêté, le panneau garde cette fenêtre et
ouvre une fenêtre de récupération sur le même profil. Le client natif ne rétablit pas
ses anciennes connexions IPC après un redémarrage complet. L'utilisateur peut retrouver
et copier ses brouillons depuis la fenêtre précédente. Une nouvelle panne exige une
confirmation avant remplacement de la fenêtre de récupération, jamais de l'originale ;
il y a au plus deux iframes par dépôt ouvert. Une panne réseau conserve le buffer ;
un droit retiré reste refusé.

### Archiver et récupérer un profil

Cette maintenance s'effectue seulement lors d'une intervention administrateur autorisée.
Enregistrez les fichiers et fermez les onglets Galaris qui utilisent l'éditeur avant
d'arrêter son runtime. L'outil refuse de modifier les profils tant que le broker tourne,
ainsi que les profils encore montés par un processus IDE orphelin. Il ne modifie pas les dépôts.

Pour la Console embarquée, créez un répertoire de sauvegarde privé, puis :

```bash
mkdir -p artifacts/ide-backups
chmod 700 artifacts/ide-backups
docker compose stop code-executor
docker compose run --rm --no-deps --entrypoint python3 \
  -v "$PWD/artifacts/ide-backups:/backup" code-executor \
  /opt/galaris-code/profiles.py list
```

L'outil ne fait aucun appel réseau. Pour les commandes suivantes, reprenez la commande
`run` en remplaçant `list` par l'action voulue :

- `archive <uuid> --output /backup/<uuid>.tar.gz` sauvegarde le profil sans le retirer.
- `retire <uuid> --output /backup/<uuid>.tar.gz` crée d'abord une archive privée complète,
  puis retire le profil du quota. Une erreur de sauvegarde ou une archive déjà existante
  laisse le profil intact. Aucun brouillon n'est supprimé automatiquement.
- `restore /backup/<uuid>.tar.gz` restaure sous le même UUID, sans écraser un profil existant.

Conservez ces archives privées sur un stockage sauvegardé. Relancez ensuite
`docker compose start code-executor` et rouvrez le dépôt avec l'utilisateur autorisé.

`make tests-code` vérifie les montages, la consultation, les worktrees et le cycle Git sur
une forge SSH synthétique. Les tests backend Code utilisent la base PostgreSQL éphémère
de `make tests`. Les parcours du panneau utilisent les composants réels avec des fixtures
explicites ; les essais natifs de `compose.code-tests.yaml` utilisent code-server réel.
Ces tests ne déploient aucune installation existante.

La qualification navigateur exerce la sauvegarde réelle à travers la passerelle dans
Chromium, Firefox et WebKit. Les webviews Markdown natives sont qualifiées séparément
lorsqu'elles fonctionnent. Avec cette version upstream, le chargement des ressources de
l'aperçu Firefox échoue via son CDN virtuel ; cette limite est acceptée pour la première
livraison stable. Utilisez Chromium ou WebKit pour cet aperçu ; l'édition source Firefox
reste prise en charge. Un scénario distinct en échec attendu surveille cette limitation
sans masquer les régressions d'édition ou de reprise. Un problème
upstream connexe est suivi dans [code-server #7913](https://github.com/coder/code-server/issues/7913).
L'image ne contient pas non plus les assets navigateur VSDA facultatifs ; l'édition
native utilise son fonctionnement de secours.

Galaris et son extension de navigation conservent CeCILL 2.1. Les notices MIT de code-server,
VS Code OSS et les notices tierces restent dans l’image upstream ; l’extension embarque
la licence Galaris. Aucun Marketplace Microsoft n’est ajouté ; le catalogue upstream
reste celui de code-server. Vérifiez les licences des extensions supplémentaires distribuées.
