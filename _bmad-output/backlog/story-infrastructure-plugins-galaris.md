---
type: story
title: "Extensions des plugins et publication du catalogue"
status: draft
refined: false
documentation: true
---

# Extensions des plugins et publication du catalogue

Le [guide des bundles](../../docs/fr/dev/plugin-bundles.md), le
[guide auteur](../../docs/fr/dev/plugin-authoring.md) et la
[décision 0300](../decisions/0300-declarative-plugin-installation.md)
décrivent les contributions installables. Le [catalogue](../../back/app/plugin/catalogue.rs)
et le [registre Rust](../../back/app/plugin/registry.rs) font autorité pour le serveur.

## Travaux ouverts

- Étendre la vérification de l’import JavaScript dans Chromium à l’appel
  `createFormat(host)` et au montage avec le SDK de l’instance. Vérifier qu’une
  erreur laisse la version précédente utilisable et les révisions récupérables.
- Étendre le protocole installable de partage de fichiers aux autres familles
  de Services envisagées. Distinguer une nouvelle capacité, un protocole pour
  une capacité existante et son adaptateur d’exécution.
- Définir les droits, les limites et l’arrêt du code tiers isolé, puis la
  conservation des schémas propres après retrait. L’installation actuelle
  d’une archive signée ne démontre pas ces garanties.
- Déterminer les autorités, la rotation des clés et l’hébergement du catalogue
  officiel. Vérifier l’affichage de la fraîcheur de l’index et le traitement
  des versions installées dont la signature est ensuite révoquée.

## Familles de contributions

Un plugin est une unité de distribution ; il peut fournir plusieurs contributions
typées. Un même bundle pourrait associer un stockage, un Service préconfiguré, un lecteur
et un éditeur. Une famille n'impose ni un package distinct ni un nouveau domaine métier.
Les familles ci-dessous sont une cible de conception, pas des extensions déjà disponibles.

| Famille | Contributions envisagées | Domaine hôte / frontière |
|---|---|---|
| Interfaces File Share | Transports de stockage, navigation paginée, métadonnées, lecture/écriture, copie, déplacement, suppression et partage selon capacités réelles. Google Drive, Dropbox, Proton Drive, autres clouds ou stockages spécialisés. | `app.file_share` conserve les URI et opérations génériques ; `app.connection` possède configuration et secrets. |
| Fournisseurs | Modèles LLM, embeddings, reranking, image, vidéo, transcription et synthèse vocale. | Ports publics des domaines IA/média ; résolution, admission, coûts et suivi restent gouvernés par l'hôte. |
| Fiches de Service et outils | Définitions de Service préconfigurées, instructions, paramètres non secrets et outils appelables. Une fiche peut être purement déclarative. | `app.services` expose le Service et ses fonctions, `app.mcp` expose les outils et `app.connection` gère les comptes. |
| Capacités et protocoles de Service | Ajout d'un protocole à une capacité existante, contribution d'une capacité et de ses protocoles, ou fourniture d'un adaptateur d'exécution. | `app.services` compose le catalogue et les sélections. Les domaines hôtes possèdent les contrats d'exécution de leurs capacités. |
| Visualisation de fichiers | Lecteurs pour formats spécialisés, miniatures, inspection de métadonnées, navigation dans une archive ou un assemblage, rendu 2D/3D. | Extension des aperçus et lecteurs ; la source peut appartenir à n'importe quel provider File Share autorisé. |
| Édition de fichiers | Éditeurs spécialisés d'image, audio, vidéo, CAO ou scène 3D, opérant sur une URI externe sans imposer son import dans Documents. | Sauvegarde par le provider propriétaire ; capacités et contrôle de concurrence vérifiés avant de proposer l'édition. |
| Formats de document | Types créables et éditables dans la bibliothèque : CAO, MAO, image, vidéo, scène 3D et autres projets spécialisés. | `app.document` conserve identité, métadonnées, ACL, classification et révisions ; le plugin apporte le format et ses comportements. |
| Import, export et analyse | Convertisseurs de formats, OCR, extraction de texte/structure, indexation spécialisée et export d'un projet ou d'un rendu. | Ports des domaines Document, aperçu et acquisition/recherche ; dérivés traçables, bornés et soumis aux droits de la source. |
| Exécution agentique | Drivers, harnais, capacités et adaptateurs de runtimes externes. | Contrat `app.agent` ; persistance, transitions et leases restent dans `app.work`. |
| Canaux et événements externes | Bridges Messenger/voix, calendriers, webhooks et sources d'événements. | Traduction vers les façades canoniques, sans workflow Work parallèle dans le plugin. |
| Processus métier | Adaptateurs de moteurs, activités métier et préréglages de véritables workflows. | `app.process` possède définitions BPMN, historique et grants ; un outil technique isolé ne devient pas un Process. |
| Interfaces et packages métier | Vues, panneaux spécialisés, tableaux de bord, skills, modèles d'agents ou packs métier combinant plusieurs contributions. | Slots SDK et façades des domaines concernés ; aucun accès implicite aux données ou aux Services du fait du pack. |

Premières qualifications avec quatre bundles synthétiques construits hors du dépôt.
Une fiche de Service éprouve la distribution de données. Un fournisseur IA éprouve le
chargement backend. Un protocole de Service éprouve l'éditeur, la Connexion et le dispatch.
Un format documentaire simple éprouve le chargement frontend et la récupération des données
après retrait. Un connecteur File Share et un lecteur de fichiers vérifient ensuite que la
composition couvre aussi les ressources externes.

### Réemploi de connecteurs de stockage

Évaluer un bridge Galaris vers **Rclone** afin de réutiliser ses connecteurs Google Drive,
Dropbox et d'autres stockages, plutôt que réimplémenter chaque API. Le plugin expose des
profils de fournisseurs explicites ; les locators Rclone et sa configuration restent internes.
Le schéma d'une connexion reste le code du Service, conformément au contrat File Share.
Une interface commune ne prouve pas des garanties identiques : qualifier pagination,
identité des fichiers de même nom, exports Google Docs/Sheets/Slides, renouvellement OAuth,
fraîcheur des métadonnées, taille des transferts et écritures concurrentes par fournisseur.

Pour **Proton Drive**, comparer ce réemploi à un bridge vers le **CLI officiel Proton**.
Lors de la revue, le backend Rclone Proton est classé expérimental et documente des limites
de cache en présence d'autres clients ; le SDK Proton direct n'est pas encore présenté
comme prêt pour les applications tierces en production. Le CLI officiel fournit une piste
de prototype, pas une intégration Galaris déjà qualifiée. Vérifier connexion par navigateur,
persistance/renouvellement de session et fonctionnement sans interface graphique dans Docker.
Références à revalider au prototype : [support Rclone](https://rclone.org/tiers/),
[backend Proton](https://rclone.org/protondrive/),
[CLI Proton](https://proton.me/support/drive-cli),
[SDK Proton](https://github.com/ProtonDriveApps/sdk#current-status).

La première expérience vise Google Drive via Rclone : connexion, navigation, lecture,
création, modification et copie vers un autre provider, avec refus d'accès et conflits.
Comparer ensuite Dropbox et Proton sans annoncer les opérations non vérifiées. Galaris
conserve l'isolation des connexions/agents, les secrets côté serveur, les limites de
transfert et les erreurs explicites. Les binaires doivent être versionnés et fournis par
l'image/SDK au premier palier, ou par un service externe supervisé explicitement supporté ;
le plugin n'installe pas arbitrairement des dépendances au démarrage.

### Services préconfigurés

Un plugin peut distribuer une définition de Service, ses schémas, libellés FR/EN,
instructions et paramètres non secrets. Une fiche sélectionne des protocoles disponibles,
qu'ils soient intégrés à Galaris ou fournis par un plugin. Elle déclare ses dépendances de
contribution avec leurs versions compatibles. Le même protocole peut servir à plusieurs fiches
et être ajouté directement à un Service existant par son administrateur.

L'activation publie la fiche dans le catalogue existant. L'enregistrement explicite dans
l'éditeur crée une copie locale avec provenance, selon le [contrat des fiches YAML][catalogue].
Une nouvelle version peut proposer des valeurs actualisées. L'administrateur choisit les
changements à appliquer à sa copie. Les secrets, sessions et comptes sont configurés dans
les Connexions et restent locaux. Installation, activation, création d'une Connexion et
autorisation d'appel correspondent à quatre décisions distinctes.

### Capacités et protocoles de Service

La [décision 0274][capacites] distingue la fonction rendue (par exemple Messagerie) de
son protocole (par exemple OneBot). `GET /api/services/capabilities` alimente déjà le menu
**Ajouter un protocole**. Les sélections ont la forme `protocole.capacité` et chaque Service
choisit au plus un protocole par capacité. Le code actuel associe les capacités intégrées
à des champs typés tels que `mcp_config`, `file_share_config` et `mail_config`. La
conservation d'un identifiant externe fournit la portabilité du Service. Son exécution
exige un adaptateur enregistré.

| Contribution | Contrat proposé |
|---|---|
| Capacité | Code stable, libellés FR/EN et contrat d'opérations. Une capacité intégrée garde son domaine hôte. Une nouvelle capacité peut publier ses propres fonctions via Services/MCP. Une intégration à une surface métier de Galaris exige un port explicite de ce domaine. |
| Protocole | Identifiant `protocole.capacité`, version de contrat, schéma des réglages fixes et rôles de Connexion avec types, caractère obligatoire, contraintes et paramètres génériques suggérés. Déclaration des opérations, de la sonde et du mode entrant/sortant selon les fonctions réellement fournies. |
| Implémentation | Point d'entrée backend ou endpoint isolé, version du contrat supportée et opérations typées. Un protocole peut réutiliser une implémentation présente. Un nouvel adaptateur File Share ou Messenger se branche sur le port du domaine concerné. |
| Sélection du Service | Protocole choisi, version du schéma de configuration, `settings` et `param_map`. L'identité de la Connexion et les valeurs résolues appartiennent au contexte d'exécution. |

**Configuration.** OneBot fournit le modèle pour les champs fixes et les références.
`settings` contient les choix communs au Service, par exemple une plateforme.
`param_map` associe chaque rôle technique à un paramètre ordinaire, par exemple
`user_id` ou `token`. L'éditeur standard rend les champs à partir du catalogue et
réutilise les sélecteurs de paramètres. La création d'un paramètre exige une action
explicite. Deux rôles ou protocoles peuvent référencer le même `login`, `password`
ou `token`. Le serveur valide types et références et vérifie leurs usages avant
suppression. Les valeurs propres au compte et les secrets sont saisis dans l'éditeur
standard de Connexion. La validation s'applique aussi aux fiches YAML, imports et API.

**Persistance et compatibilité.** Ajouter à la surface Services une collection
`protocol_configs` indexée par identifiant de sélection, avec une enveloppe versionnée
pour les protocoles externes. Les champs intégrés restent la source de leurs réglages au
premier palier. Le catalogue et la résolution proposent une lecture commune de ces deux
origines, avec une configuration canonique par sélection. Les identifiants et configurations
indisponibles restent exportables et survivent à l'enregistrement par un client ancien.
Une mise à jour historique qui ignore `protocol_configs` ne peut effacer ni ses entrées
ni leurs références de paramètres. Le retrait explicite passe par le nouveau contrat.
Leurs opérations et leur sélection pour de nouveaux Services sont indisponibles tant que
l'implémentation compatible manque. Une configuration orpheline reste visible et peut être
détachée explicitement. Une éventuelle migration de champs intégrés vers l'enveloppe se
qualifie protocole par protocole avec DbAdmin.

**Exécution.** Galaris résout le protocole, la fonction et une Connexion précise. Il
applique les autorisations de l'acteur, les modes Actif/Bloqué/Sur demande, les accords
de contexte et les ACL, puis appelle l'adaptateur avec les seules données nécessaires.
Les opérations sur les ressources respectent les contrats File Share, Messenger ou du
domaine concerné. Réutiliser le port de sonde existant pour tester une connexion enregistrée,
avec délais bornés et diagnostics expurgés. Pour une entrée asynchrone, Galaris expose un
point d'entrée gouverné et transmet les événements au domaine propriétaire de la réception,
avec authentification, isolation par Connexion et idempotence des doublons. Le SDK définit
l'arrêt des écouteurs et l'invalidation des appels tardifs. L'identité des Services système
et leurs protections sont réservées à Galaris.

[catalogue]: ../../docs/fr/dev/service-catalog.md
[capacites]: ../decisions/0274-provider-tool-protocols.md

### Lecteurs, éditeurs et formats documentaires

Séparer trois contrats composables : **visualiser une ressource**, **éditer son format**
et **créer un type de Document révisé**. Un lecteur seul reste utile sans éditeur ; un éditeur
de fichier externe ne crée pas automatiquement de Document. Exemple de bundle CAO : lecteur
d'assemblages, miniature, import/export, éditeur et type documentaire partageant le même codec.
Autres cas : session MAO multipiste avec médias liés, image à calques, montage vidéo avec
sources et rendus, scène 3D avec géométries, matériaux, textures et animations.

Le descripteur de contribution précise formats/MIME et versions acceptés, détection bornée,
capacités lecture/édition/création/export, version du codec et du schéma de contenu,
composant frontend et éventuel convertisseur/runtime serveur. La sélection entre plusieurs
lecteurs/éditeurs est déterministe, respecte le choix utilisateur et ne remplace pas implicitement
les formats natifs. Définir un port d'édition pour l'UI et, si pertinent, des opérations typées
utilisables par les agents, soumises aux mêmes validations et autorisations.

Les [formats de document](../../docs/fr/dev/document-formats.md) disposent désormais d'une
façade extensible sous l'autorité de `app.document`, avec catalogue de capacités et TCK.
Le chargeur de plugins devra utiliser ces mêmes ports et associer les preuves à son bundle
effectif ; aucune installation dynamique ni certification de code tiers n'est livrée par ce socle.
Les nouveaux formats
apparaissent dans la bibliothèque commune et réutilisent partage, classification, recherche,
historique et révisions ; ne pas créer une bibliothèque ou des ACL parallèles par format.

Les binaires restent des fichiers immuables de `core.storage` retenus par leurs révisions.
Un projet multifichier demande un snapshot cohérent de son fichier principal et de ses assets,
avec références validées et sans accès implicite aux fichiers externes. Arbitrer archive autonome
ou manifeste d'assets immuables avant le premier type multifichier ; toute sauvegarde publie
une révision complète ou conserve la précédente en cas d'échec. Une référence externe ne transmet
jamais ses droits ; les snapshots et rendus ne doivent pas contourner ces droits.
Les Documents Texte et Données gardent leurs contrats ; les Process restent des ressources
BPMN de `app.process`, sans nouveau type documentaire exécutable pour les héberger.

Contrat de sauvegarde : validation du format, contrôle de révision/ETag adapté au propriétaire,
conflit explicite, état modifié conservé après erreur et fermeture/navigation gérées sans perte
silencieuse. Pas de promesse de collaboration temps réel ni d'édition sans perte pour tout format.
Un export avec perte est explicite et ne remplace pas le projet natif sans choix utilisateur.
Le lecteur conserve un mode lecture seule lorsque l'édition ou l'autorisation manque.

Les aperçus, miniatures, caches et rendus sont des dérivés distincts du projet source.
Réutiliser les [aperçus de plugins](../../back/app/plugin/preview.rs) en préservant la source.
Les parseurs, codecs et moteurs lourds requièrent limites de taille/CPU/mémoire/temps et,
selon leur confiance, un worker isolé. Le réseau et les secrets ne sont accessibles que par
les capacités accordées ; un asset ou projet ne peut pas charger librement scripts ou plugins.
Le frontend respecte les mêmes garanties d'isolation que les autres contributions du bundle.

Après désactivation ou retrait, conserver type/version du contenu, métadonnées, révisions
et assets. Prévoir une fiche générique et un téléchargement/export des originaux encore
autorisés sans exécuter le plugin absent ; signaler l'éditeur indisponible et permettre sa
réinstallation compatible. Ne pas convertir silencieusement un projet en Texte/Données.


## Isolation et dépendances des contributions

Pour un runtime isolé, définir un adaptateur qui traduit les contrats du SDK
en appels versionnés et bornés. L’hôte valide les entrées, les sorties et les
permissions dans le contexte courant. Exclure l’accès direct aux secrets globaux,
à la base et à la session du navigateur. Qualifier les dépendances, leur
supervision et leur arrêt, y compris si une requête est en cours au retrait.
Les artefacts publics doivent être séparés des données de l’instance.

## Données et schéma

| Politique | Application |
|---|---|
| Référentiel géré par le plugin | Par exemple un profil fournisseur et ses métadonnées. L'hôte traduit les données déclaratives vers un dataset DbAdmin validé par le domaine propriétaire. Réconciliation par clé naturelle, provenance et liste de champs possédés. Une collision avec une donnée locale bloque la contribution. |
| Modèle ou initialisation unique | Par exemple une fiche de Service, un document modèle ou une définition de workflow. Le domaine crée la copie sur demande avec un reçu d'import idempotent. Réimporter ou mettre à jour le plugin préserve les modifications, les suppressions et les droits révoqués localement. |
| Données d'usage | Les Services configurés, les Connexions, les Documents et révisions, et les runs appartiennent à leurs domaines respectifs. Le retrait du plugin conserve leurs identités, références et historique. |

Le premier palier contribue des données aux domaines existants via ces contrats. Les
tables propres aux plugins sont un lot ultérieur. DbAdmin reste l'autorité sur `public`.
Séparer `schema_installed` de `runtime_enabled` et conserver dans la cible de schéma une
description validée des objets après retrait du code. Qualifier une représentation de
schéma indépendante du runtime avant d'autoriser ces tables. Les transformations suivent
les contrats DbAdmin d'expansion et de contraction, avec vérification de périmètre,
idempotence et postconditions. Une action indispensable en cours doit pouvoir reprendre
avant le retrait de son code. Les jeux de données permanents et réconciliations du
plugin cessent de s'appliquer après désactivation. Les domaines conservent leurs références.
[Contrat DbAdmin](../../docs/fr/dev/dbadmin.md)


## Critères de réception

Le TCK associe au digest du bundle les preuves d'intégrité, reproductibilité,
compatibilité, RBAC, parité FR/EN et reprise du cycle de vie. Les scénarios de réception
qualifient les garanties métier.

- **Services et protocoles.** Réimporter une fiche en préservant les réglages locaux et
  les droits. Ajouter un protocole qui réutilise un paramètre d'un autre protocole.
  Tester deux Connexions, dont un refus pour un autre agent, et la déduplication d'un
  événement entrant. Retirer le plugin, enregistrer une modification du Service avec un
  ancien client et vérifier la conservation de la configuration et le fonctionnement du
  protocole restant. Réinstaller une version compatible et réutiliser la même Connexion.
- **Fournisseurs et stockage.** Vérifier résolution du modèle, accès à la Connexion et
  remontée d'erreurs expurgée. Qualifier isolation de deux Connexions de stockage et
  copie entre fournisseurs.
- **Lecteurs et formats.** Vérifier la préservation de la source lors d'un aperçu,
  les conflits et refus de sauvegarde, puis la récupération des originaux et révisions
  après retrait de l'éditeur. Pour un format multifichier, qualifier un cycle complet avec
  assets et une sauvegarde interrompue.
- **Versions et retrait.** Refuser les incompatibilités structurelles, même en dev.
  Tester le forçage hors plage, le changement de branche et le passage à un environnement
  appliquant les protections de production. Qualifier le retrait avec dépendants, appels
  en vol ou redémarrage interrompu, puis la reprise et le nettoyage des artefacts.
- **Interface de gestion.** Ouvrir la fiche d'un seul plugin qui contient deux
  fournisseurs IA et trois formats de document, retrouver chaque contribution par son
  libellé et comparer deux versions du même code. Vérifier les refus serveur pour
  les opérations réservées et la reprise du suivi après rechargement.

Employer uniquement des ressources synthétiques et exercer le parcours dans l'application
assemblée, y compris permissions, clavier, petit viewport et dépendance indisponible.
Cartographie du dépôt déterministe ; release externe avec son propre rapport et inventaire runtime.

Arbitrages avant implémentation : autorités de signature, format exact des paquets,
source d'identité de la révision hôte hors checkout, partage des runtimes frontend,
superviseur borné, délai de rétention des artefacts et politique de sauvegarde/purge.
La représentation du schéma après retrait et les migrations de configurations intégrées
relèvent de leurs lots respectifs.
Pour les formats spécialisés : registre et migration des formats, identité des assets,
snapshot multifichier, choix de lecteur/éditeur, récupération sans plugin, licences des
codecs et répartition frontend/worker/service externe. La collaboration temps réel et les
formats couverts seront qualifiés séparément, sans prérequis implicite pour tout plugin.

## App Store — catalogue administré et publication officielle

Le client du catalogue administré est configuré par URL et par clé publique. Il vérifie
la signature et l'expiration de l'index, conserve le dernier numéro accepté et applique
les révocations cumulatives aux acquisitions. Voir le [contrat de publication actuel](../../docs/fr/dev/plugin-bundles.md).

Une première version peut être un **catalogue officiel administré**. Dans la page
Plugins, un onglet **Catalogue** réutilise la fiche de plugin et ses capacités,
avec recherche par famille et affichage des versions, de l'éditeur et de la compatibilité.
L'administrateur sélectionne une version. Galaris télécharge l'archive vérifiée et
l'ouvre dans le parcours d'installation local. Les permissions et l'activation
restent décidées sur l'instance.

L'architecture à qualifier comprend un pipeline de publication, un index signé et un
stockage d'archives immuables adressées par empreinte. Le pipeline valide le manifeste,
le droit de publier sous ce code, la provenance et les preuves de qualification requises.
L'index publie les fiches par version, le digest, les dépendances, les contraintes de
compatibilité et les avis de retrait ou de révocation. Le client vérifie l'index et
l'archive, et conserve un cache local du dernier index validé. Si cet index expire,
la consultation indique son ancienneté et les nouvelles acquisitions attendent une
validation à jour. Les imports locaux et le suivi des plugins installés restent accessibles.

Avant ouverture aux éditeurs tiers, définir les autorités de signature et la rotation
des clés, la délégation par espace de noms, le traitement d'une révocation d'une
version déjà installée, ainsi que les conditions d'acceptation du code et de son
isolation. Évaluer [The Update Framework (TUF)](https://theupdateframework.github.io/specification/latest/)
pour les métadonnées signées, leur expiration et la résistance au rejeu d'un ancien index.
Qualifier ensuite les catalogues privés ou fédérés, avec la même identité de plugin
et le même installateur.
