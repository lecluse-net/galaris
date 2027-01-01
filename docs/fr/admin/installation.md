<p align="right"><a href="../../en/admin/installation.md">English</a> · <strong>Français</strong></p>

# Installer Galaris

**Cloner le dépôt → `make install` → `make update` → renseigner le token OpenRouter
dans Fournisseurs → discuter avec Galaris.**

Sur une installation neuve, les modèles et le profil par défaut sont préconfigurés, et
l’agent **Galaris** est créé avec le premier compte administrateur.

## Prérequis

Un hôte Linux avec Docker démarré, le plugin Docker Compose, Git, GNU Make, OpenSSL
avec `flock` (`util-linux`) pour les verrous et `ss` (`iproute2`) pour vérifier les ports.
Rust, Node.js et PostgreSQL sont fournis dans les conteneurs.
Si `jq` est absent de l’hôte, Docker l’exécute dans un conteneur temporaire. Le premier lancement nécessite un accès à ghcr.io si l’image n’est pas déjà en cache.

Récupérez les sources depuis le dépôt officiel :

```bash
git clone https://github.com/lecluse-net/galaris.git galaris
cd galaris
```

## 1. Préparer l’installation

```bash
make install
```

Sur une installation neuve, la commande demande :

1. Inclure PostgreSQL ? **Oui par défaut** (`embedded`).
2. Quel port exposer ? **8484 par défaut**. Si le port TCP est déjà utilisé sur l’hôte
   ou publié par Docker, elle le signale et demande un autre port.

Elle crée `.env` avec `APP_HOST=http://localhost:<port>`, renseigne `<port>:8484` dans
`compose.override.yaml`, prépare la configuration et génère les secrets. Accepter les
valeurs par défaut suffit pour préparer une installation locale avec PostgreSQL intégré
sur <http://localhost:8484>, si ce port est libre.

Les fichiers existants sont conservés à la réinstallation. Si un override existe déjà sans
`.env`, ses ports sont conservés et le script invite à vérifier leur cohérence avec `APP_HOST`.
La construction et le démarrage auront lieu à l’étape 3.
Pour automatiser les choix : `make install POSTGRES_MODE=embedded INSTALL_PORT=8484`.
`POSTGRES_MODE=external` sélectionne une base externe. Un port explicite occupé ou invalide,
ou une fin d’entrée sans port utilisable, arrête l’installation sans créer la configuration.

## 2. Personnaliser la configuration si nécessaire

La configuration générée suffit pour une installation locale ; cette étape est facultative.
Modifiez `.env` uniquement si besoin. Exemple de configuration locale :

```dotenv
APP_HOST=http://localhost:8484
APP_ENV=prod
TZ=Europe/Paris
```

- **`APP_HOST`** : l’adresse utilisée pour ouvrir Galaris. Pour un serveur, indiquez votre URL
  publique, par exemple `https://galaris.example.org`, et configurez votre proxy HTTPS vers
  le port 8484. Cette variable ne crée ni le domaine ni le certificat.
- **`TZ`** : votre fuseau horaire.
- Gardez les autres valeurs par défaut, notamment `POSTGRES_MODE=embedded`, et les secrets générés.

La Console SSH locale est activée par défaut. Si vous utilisez uniquement des serveurs
SSH externes, ajoutez `SSH_EXECUTOR_ENABLED=false` dans `.env` avant le premier
`make update`. Sur une installation existante, lancez `make stop`, modifiez `.env`,
puis lancez `make update`. Pour réactiver la Console locale, retirez la ligne ou
remettez la valeur `true` en suivant les mêmes étapes.

Quand l’exécuteur est désactivé, Galaris ne crée plus de compte local pour les
nouveaux agents. Dans **Connexions**, renseignez directement le serveur SSH externe.
Les comptes et fichiers locaux existants sont conservés. Les connexions locales
restent indisponibles jusqu’à la réactivation.

Par défaut, `compose.postgres.yaml` fournit PostgreSQL 19 avec pgvector. Le volume
`postgres_data` est monté sur `/var/lib/postgresql`. Pour une base interne 17 ou 18
sur le volume standard, la mise à jour en ligne demande un arrêt planifié.
Vérifiez votre sauvegarde et prévoyez de la place pour une deuxième copie de la base,
y compris les index et les fichiers temporaires. Lancez `make stop` puis `make update`.

Galaris exécute `pg_upgrade --copy` hors ligne avec les binaires de l’installation
et de la cible. Il conserve les anciens fichiers sur le même volume et active
`19/docker` après la copie. DbAdmin synchronise ensuite le schéma.
Les anciens fichiers ne constituent pas une sauvegarde indépendante.
Après une migration depuis PostgreSQL 17, le répertoire actif `19/docker` se trouve
dans l’ancien répertoire de données. Supprimer cet ancien répertoire supprimerait aussi
la base active.
Après une interruption, laissez le site arrêté et relancez `make update`.
Si la copie est terminée, Galaris peut reprendre son activation.
Consultez `artifacts/updates/` en cas d’erreur. Ne supprimez pas le volume.

Avec `POSTGRES_MODE=external`,
ce fichier n’est pas chargé : renseignez `POSTGRES_HOST`, `POSTGRES_PORT`, `POSTGRES_DB`,
`POSTGRES_USER` et `POSTGRES_PASSWORD` pour votre base PostgreSQL 17, 18 ou 19 avec pgvector.
Galaris ne change jamais la version du serveur externe.
Si besoin, `compose.override.yaml` permet de personnaliser les **ports, volumes et réseaux** Docker.
Pour changer ensuite le port exposé, adaptez ce fichier avant de démarrer
(par exemple `8585:8484`) et indiquez l’adresse correspondante dans `APP_HOST`.
Les fournisseurs IA et leurs clés se configurent ensuite dans l’interface.

## 3. Démarrer Galaris

```bash
make update
```

Le service Compose `back` assure seul l’API, les connexions
WebSocket et les traitements de fond. `make update` détecte l’installation locale
sans changer de révision Git.

- **Projet neuf**. La commande initialise l’installation à partir des sources.
  Prévoyez des volumes neufs ou des répertoires de données vides et une base vide.
  DbAdmin Rust prépare le volume, initialise PostgreSQL et vérifie les secrets
  internes avant l’ouverture du service.
- **Installation Python depuis les sources**. Pour `0.3.1` et la révision Python
  de `main` (`9d41762d`), prévoyez un arrêt. Terminez les travaux en cours et
  vérifiez une sauvegarde cohérente de PostgreSQL, du volume de données, des
  fichiers sur disque séparé et des clés. Conservez les images et la configuration
  d’origine. Lancez `make update VERSION=<référence>` dans le même répertoire.
  Le nouveau script demande confirmation avant d’arrêter les services Python actifs.
  En cas de refus, les nouvelles sources restent sur disque. Le script n’arrête
  aucun service et ne lance pas la migration. Reprenez avec `make update`.
  Gardez les conteneurs arrêtés pendant la migration. Conservez le projet Compose,
  `APP_ENV`, les paramètres PostgreSQL,
  la clé de chiffrement et les montages de `backend`. Si la migration échoue,
  consultez `artifacts/updates/` et relancez `make update` avec les mêmes sources.
  Pour revenir à Python, restaurez ensemble la base et les fichiers d’avant
  migration. Les autres installations historiques nécessitent une version
  intermédiaire compatible.
- **Renommage du service sur une installation depuis les sources**. Si le service
  s’appelle encore `rust-backend`, lancez `make stop` avec les anciens fichiers
  Compose avant de changer de version. Remplacez ce nom par `back` dans vos
  surcharges locales, puis lancez `make update` avec les nouvelles sources.
  Gardez le conteneur arrêté pour que la mise à jour vérifie le propriétaire
  des données. Si DbAdmin échoue, relancez `make update` avec les mêmes sources.
- **Installation Rust existante**. Après un arrêt, `make start` réutilise les conteneurs
  installés et suppose la base à jour. Il ne lance jamais DbAdmin.
  `make restart` arrête les services puis suit les mêmes règles que `make start`.

Si les conteneurs sont incomplets ou incohérents, `make start` s’arrête.
Vérifiez `make status`, les montages et les journaux dans `artifacts/updates/`.
Ne supprimez pas les volumes ni les protections DbAdmin pour forcer le démarrage.

Après la bascule, vérifiez la connexion, la présence d’une réponse Chat après
rechargement et la fin d’un travail représentatif. Certains anciens parcours restent à qualifier.
Seule l’API Rust est disponible. Consultez l’historique des travaux encore en
attente avant de soumettre une nouvelle demande.

Pour un déploiement par images, téléchargez le lot GHCR qualifié par son empreinte OCI,
puis utilisez `make update RELEASE_DIR=<dossier>`. Suivez le
[parcours de publication et de téléchargement](../dev/reliability-operations.md).

## 4. Renseigner le token OpenRouter et discuter

1. Ouvrez l’adresse définie dans `APP_HOST` — <http://localhost:8484> avec les valeurs ci-dessus.
2. Cliquez sur **Connexion** pour créer le premier compte administrateur. Tant qu’aucun
   utilisateur n’existe, ce bouton ouvre l’inscription ; ensuite, il ouvre la connexion habituelle.
   L’agent **Galaris** est créé automatiquement pour ce premier administrateur.
3. Sur **Bienvenue sur Galaris**, choisissez la langue par défaut si nécessaire. Depuis
   **Configurer un LLM**, ouvrez **Fournisseurs & modèles** (`/llm?tab=providers`).
4. Dans l’onglet **Fournisseurs**, sélectionnez **OpenRouter**. Saisissez votre clé OpenRouter
   dans **Jeton / clé API** et enregistrez. Laissez la clé de gestion facultative vide.
   Utilisez **Tester la connexion** pour vérifier la clé.
5. Revenez sur la page de bienvenue (`/welcome`) et sélectionnez **Configuration terminée — ouvrir l’accueil**.
6. Ouvrez **Discussion** (`/chat`), choisissez **Galaris** et envoyez votre premier message.

**Galaris est prêt à discuter : votre token OpenRouter est le dernier réglage nécessaire.**
Sur une base neuve, le fournisseur **OpenRouter**, huit modèles et le profil **Défaut** sont
déjà configurés ; l’agent Galaris utilise ce profil. Vous pourrez ensuite personnaliser cette
configuration. Le token est celui de votre compte OpenRouter ; aucune clé ni aucun compte
OpenRouter n’est fourni avec Galaris.

Seul le Chat interne est activé à l'installation. Pour utiliser Nextcloud Talk, Matrix,
OneBot, Telegram ou WhatsApp, activez et configurez le canal dans **Préférences → Messagerie**.
Les mises à jour conservent les choix de canaux déjà enregistrés.

### Configuration fournie

Les quatre niveaux texte utilisent DeepSeek V4.1 Flash avec les efforts de raisonnement
`none`, `low`, `medium` et `high`. Le profil propose également GPT 5.4 Nano pour les documents,
Nemotron 3 Nano Omni pour l’analyse audio et vidéo, Nano Banana Pro pour les images, Whisper pour
la transcription, Qwen3 Embedding 4B pour les vecteurs, Jev 1.13 pour les décisions
et Lyria 3 Clip Preview pour la musique.
La génération de sons reste non configurée. Les tarifs peuvent être actualisés depuis le fournisseur.

Cette sélection est une proposition modifiable et supprimable. Pour supprimer le profil,
créez d'abord un autre profil, éventuellement vide : Galaris conserve toujours au moins un profil.
Les mises à jour ne réinstallent pas les éléments supprimés et ne remplacent pas vos réglages.
Les bases déjà installées ne reçoivent pas cette configuration rétroactivement.

## Ensuite

`make health` vérifie la disponibilité de l’API, de PostgreSQL et des traitements de fond
via le point d’entrée local. La commande renvoie un code non nul si un contrôle échoue,
y compris en mode dégradé.

`make stop` arrête les conteneurs sans les supprimer ; `make start` les relance.
`make build` construit les images seules, sans modifier les conteneurs.
`make uninstall` supprime les conteneurs et réseaux du projet et propose trois confirmations
distinctes, toutes à **non par défaut** :

- supprimer les volumes gérés par Compose : `oui` ou `yes` efface définitivement leurs
  données, y compris PostgreSQL embarqué et les fichiers stockés ;
- supprimer les images locales générées par Compose pour le projet (`--rmi local`) :
  elles devront être reconstruites au prochain démarrage ;
- supprimer les conteneurs orphelins du même projet, absents de la configuration actuelle.

Entrée, un refus ou l’absence d’entrée conserve chaque ressource facultative. Les images
avec un tag explicite, notamment PostgreSQL et search, et le cache de construction partagé
sont conservés. Aucun `prune` global n’est exécuté. La configuration, les dossiers montés
depuis l’hôte et les bases ou volumes externes restent conservés. Si vous conservez les volumes,
gardez aussi une sauvegarde vérifiée. Après désinstallation, `make update` refuse
d’initialiser un stockage déjà peuplé. Pour un arrêt temporaire, utilisez `make stop`.

`make uninstall FORCE` répond automatiquement **oui aux trois confirmations**, sans lire
l’entrée utilisateur. Les volumes et leurs données sont donc définitivement supprimés,
ainsi que les images locales Compose et les conteneurs orphelins du projet.

Pour construire et déployer le checkout courant :

```bash
make update
```

Si l’ancienne commande `make update VERSION=…` exige encore `compose.rust-only.yaml`,
récupérer la nouvelle version avec Git dans le même répertoire, puis lancer
`make update`. L’ancien sélecteur refuse les versions qui ont supprimé ce fichier.

Pour les mises à jour suivantes, choisir directement un tag ou une branche,
quel que soit `APP_ENV`.

```bash
make update VERSION=<branche-ou-tag>
```

Pour consulter les cibles disponibles avant de choisir :

```bash
make update VERSIONS
```

Cette commande interroge le dépôt Git distant configuré et liste tous les tags (versions les
plus élevées d’abord), puis toutes les branches par ordre alphabétique. Elle ne modifie pas les
sources locales et ne lance aucun déploiement, même avant `make install` ou avec des changements
locaux. Un checkout Git et l’accès au dépôt distant sont nécessaires.

### Mises à jour en ligne

Sur un projet neuf, la première exécution de `make update`
met en place la passerelle Nginx. Elle reprend les ports publiés du frontend vers 8484.
En développement comme en production, la passerelle conserve le port pendant le
remplacement du frontend et de l’API. Seul le développement utilise Vite pour le
rechargement à chaud. Sur un réseau Docker externe, un proxy de développement peut
joindre la passerelle sous le nom du frontend sans publier de port sur l’hôte.
Conservez `artifacts/online/` avec l’installation et prévoyez assez de mémoire et de
connexions PostgreSQL pour deux instances du serveur Rust pendant la bascule.

Sur un site en service, `make update` vérifie la base en lecture seule et prépare le nouveau serveur
pendant que l’ancien répond. Les nouvelles requêtes changent de serveur après vérification.
Une fois la nouvelle route vérifiée, la passerelle ferme les connexions de l’ancienne route
sans attendre la déconnexion des clients. Les sessions temps réel peuvent se reconnecter.
Si un transfert a été interrompu, vérifiez son résultat avant de le relancer. Les tâches en file
attendent que l’ancien serveur termine ses traitements protégés avant de reprendre.
Les ressources web de la version précédente restent disponibles.

- Sur une ancienne installation sans passerelle ou si un changement est incompatible,
  la commande refuse la mise à jour et laisse le site en service. Planifiez une interruption,
  sauvegardez la base, les fichiers et les clés, puis lancez `make stop` suivi de `make update`.
  Conservez `RELEASE_DIR=<dossier>` pour les images qualifiées.
- En cas d’interruption, consultez le dernier journal dans `artifacts/updates/` et relancez
  `make update` avec les mêmes sources ou le même lot, sans changer de version. Gardez
  les deux conteneurs et le fichier `artifacts/online/pending` jusqu’à la reprise.
- Vérifiez le Chat, la réception d’un message et le traitement d’une mission. Contrôlez
  que `/api/health/ready` renvoie `status=ready` et `rollout=active` après la bascule.

Cette procédure couvre les versions applicatives compatibles sur un même hôte.
Les opérations sur PostgreSQL, la passerelle ou l’hôte demandent une maintenance distincte.

### Mise à jour d’une installation déjà arrêtée

Depuis les sources, `make update` construit les images, vérifie les montages et
applique le schéma, les migrations de données, les données de référence et les
privilèges avec DbAdmin Rust. Elle vérifie la disponibilité de `back`
via le frontend, puis actualise l’index documentaire.

Conservez une sauvegarde vérifiée d’avant migration, ses clés de chiffrement et le
stockage de fichiers correspondant. Si la convergence échoue, les services restent
arrêtés. Sur une installation existante, relancez `make update` avec les mêmes sources.
Tant que la migration est en attente, `make start` et `make restart` refusent le démarrage.
DbAdmin examine la base et applique les changements restants avant
la reprise du service. Laissez le marqueur en place. Si la convergence échoue encore,
consultez le journal pour identifier la cause. Pour
revenir à une version précédente, restaurez d’abord la base et les fichiers
d’avant migration. Ne démarrez jamais l’ancienne image sur une base migrée.

Chaque tentative écrit un fichier privé `artifacts/updates/update-*.log`, dont le chemin
est affiché au terminal. Il conserve les étapes, les codes de sortie, la sortie de la
migration, les identités d’image et les journaux du backend depuis le début de la tentative,
sans limite aux dernières lignes. Les erreurs DbAdmin fatales et non fatales restent ainsi
consultables dans ce fichier, même si le backend ne démarre pas ou si la tentative suivante
recrée son conteneur. Les secrets reconnus sont masqués avant écriture et les 100 derniers
journaux sont conservés. En cas d'échec, transmettre ce fichier suffit pour consulter ces
erreurs ; aucune requête SQL n'est nécessaire. Une collecte incomplète est signalée et
fait échouer une mise à jour autrement réussie, sans remplacer une erreur initiale.
Les anciens journaux qui ne contiennent que les étapes ne peuvent pas reconstituer les
sorties qu'ils n'ont pas enregistrées.

Sans `VERSION`, aucune récupération ni sélection Git n’est effectuée : les sources présentes
sont utilisées, y compris avec des modifications locales, un tag détaché ou sans upstream.
Avec `VERSION`, `.git` doit exister dans l’installation (répertoire ou fichier de worktree).
Le tag exact est prioritaire sur la branche du même nom ; une référence
inconnue provoque une erreur avant toute action sur les conteneurs.

Les sources modifiées localement bloquent la récupération Git ; `.env` et les overrides
ignorés sont conservés. Pour appliquer la configuration, utilisez `make update`.
Sans `.git`, `make update` construit les sources présentes et refuse `VERSION`.
`APP_ENV` choisit le comportement applicatif et les images à construire, jamais les branches
autorisées. `make update RELEASE_DIR=<dossier>` déploie un lot qualifié hors `dev`, sans `VERSION`.

Si une mise à jour de la séparation Memory/Document a été arrêtée sur une contrainte
`memory_items.share_id` ou `share_kind` lors de la création de contacts, récupérez le correctif
puis relancez `make update`. DbAdmin reprend le transfert et la préparation des anciennes
colonnes automatiquement ; les archives et les droits existants restent conservés.

## Sauvegarde et restauration

```bash
make save
make save FILE=/sauvegardes/galaris.tar.gz
make restore /sauvegardes/galaris.tar.gz
# Équivalent, notamment pour un chemin contenant des espaces :
make restore FILE=/sauvegardes/galaris.tar.gz
```

Sans `FILE`, l'archive est créée dans `artifacts/backups/`. Par défaut, elle contient un dump complet de
la base (tous les schémas, dont les archives de migration), `/data` sauf **`/data/files`**,
la configuration et les clés de récupération, un manifeste et des sommes SHA-256. Les liens
symboliques sont conservés sans suivre leur cible. Les sockets ne sont pas des fichiers
persistants et ne sont pas archivés. L'archive contient des secrets ; ses droits sont `0600`.
Elle n'est pas chiffrée et doit être stockée dans un emplacement protégé.

Conservez l’image installée de `back` et le conteneur qui partage la racine
`/data` (`ssh-executor` par défaut, `ide` si la Console locale
est désactivée). La sauvegarde et la restauration exécutent le binaire
Rust et ses clients PostgreSQL (`pg_dump`, `pg_restore`, `psql`) dans un conteneur
temporaire.

Pour un déploiement par images, gardez le dossier `RELEASE_DIR` complet à son
emplacement initial et les images qualifiées. L’outillage de déploiement et de maintenance utilise
`galaris-instance release promote` dans l’image Rust
pour contrôler les preuves et la configuration Compose effective hors ligne.

Le script `bin/backup.sh` choisit les fichiers. Le module `core.backup` coordonne l’archive et appelle DbAdmin pour le dump PostgreSQL, sans synchroniser le schéma.
La commande `make save` suspend les services applicatifs actifs pour figer leurs écritures.
PostgreSQL reste disponible.
Après sauvegarde, ces services sont relancés, même si la copie échoue. Un verrou commun interdit
les sauvegardes, restaurations et déploiements concurrents depuis ces commandes.

Pour inclure `/data/files` dans une seule archive, précisez la même option sur les deux commandes.

```bash
make save INCLUDE_FILES=1 FILE=/sauvegardes/complete.tar.gz
make restore INCLUDE_FILES=1 FILE=/sauvegardes/complete.tar.gz
```

**La restauration complète remplace aussi les fichiers**, y compris ceux créés depuis la sauvegarde.
L’archive de secours les inclut. Si l’option ne correspond pas au contenu de l’archive, la
restauration échoue avant l’arrêt. Cette option exige une image compatible et un répertoire
`files` réel dans la racine partagée. Les montages séparés nécessitent rsync.

Le format complet (version 2) écrit le TAR de données par blocs ordonnés de 8 Mio maximum
(`data.tar.000000000000`, etc.) dans le même fichier gzip. La sauvegarde lit toutes les données
à chaque fois, services applicatifs arrêtés, sans créer de TAR intermédiaire sur disque.
La vérification et la restauration lisent également le TAR en flux. Prévoyez de la place
à côté de l’archive pour les dumps, la configuration et l’archive de secours. Le volume
de données doit pouvoir accueillir les fichiers entrants en plus des anciens. PostgreSQL
doit pouvoir héberger les deux bases pendant le remplacement.

Avant l’arrêt, Galaris vérifie les droits de création de base et de propriétaire, puis
compare la taille des fichiers entrants à l’espace libre sur le volume de données.
Ce minimum ne couvre ni les métadonnées, ni les écritures concurrentes, ni l’espace
nécessaire à PostgreSQL et aux archives.

Pour copier séparément `/data/files` au même point logique, utilisez `make save KEEP_STOPPED=1` :
les services restent arrêtés après l'archive. Effectuez alors le rsync séparé, puis `make start`.
PostgreSQL reste actif pendant cette maintenance. L'option conserve l'arrêt même si la
sauvegarde échoue, afin de permettre une décision de reprise explicite.

Avant l’arrêt, `make restore` vérifie l’intégrité, les chemins et la clé de chiffrement,
puis demande confirmation du remplacement. Répondez `y` pour poursuivre. En automatisation,
ajoutez `REPLACE=1` à la commande. Sans confirmation, les services restent dans leur état initial.

Les numéros de version de Galaris et PostgreSQL sont informatifs. La compatibilité est
éprouvée dans une base temporaire. Si la cible possède des tables applicatives, Galaris
recrée sa structure sans les lignes, importe les données et les séquences de l’archive,
puis rétablit les index et contraintes. **Les données actuelles sont remplacées**, même
dans les tables propres à la cible qui restent vides. Sur une base sans tables applicatives,
la structure provient du dump complet. Les extensions nécessaires doivent être disponibles
sur le serveur cible. Un import incompatible empêche le remplacement. Une restauration
vers une version plus ancienne peut échouer. Vérifiez la compatibilité applicative avant
de redémarrer, notamment sur une base initialement vide.

Si la clé diffère, récupérez `ENCRYPTION_MASTER_KEY` dans le membre
`secrets.json` de l'archive et configurez-la dans `.env` avant de relancer la commande. Une archive
`before-restore-*.tar.gz` conserve l'état courant. Le dump est restauré dans une base temporaire,
puis la base et les données sont remplacées. Un échec traité tente de rétablir l'état précédent
et conserve les diagnostics. Le rôle PostgreSQL doit pouvoir créer et renommer des bases ; les
rôles référencés par les ACL du dump doivent exister. Aucun privilège n'est élevé automatiquement.

**Reprise après interruption**. Si `artifacts/restore-state/pending` existe, conservez
ce journal, l’image installée, l’archive originale et les volumes en place. Laissez
les services applicatifs arrêtés et vérifiez que PostgreSQL est accessible. Relancez
la même commande `make restore FILE=...`. Cette exécution traite uniquement la reprise.
Galaris vérifie les identités des bases et du stockage. Si PostgreSQL a validé
le remplacement, Galaris conserve les données restaurées. Sinon, il rétablit les
données précédentes et signale que l’import reste à faire. Relancez alors la commande
pour effectuer cet import. Si la reprise échoue, consultez `artifacts/updates/`
sans supprimer le journal, les bases ou les répertoires temporaires.

Après restauration, les services restent arrêtés. En mode par défaut, `/data/files` n'est ni sauvegardé ni modifié :
coordonnez sa copie **rsync séparée** avec la sauvegarde et sélectionnez le binaire compatible
avant le redémarrage. La création d'une archive de secours ne protège pas d'une perte du disque
qui la contient ; conservez une copie extérieure. `make tests-backup` exerce ces commandes sur
une installation Docker entièrement synthétique.

Si le démarrage échoue, consultez `make log SERVICE=back` ou `make log`.

[Configuration avancée et exploitation](README.md) ·
[Guide utilisateur](../user/README.md) · [Toutes les commandes Make](../dev/make-commands.md)
