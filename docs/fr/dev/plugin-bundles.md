<p align="right"><strong>Français</strong> · <a href="../../en/dev/plugin-bundles.md">English</a></p>

# Bundles de plugins

Le manifeste `1` prend en charge des fiches de
[Service](service-catalog.md). Une version peut contenir plusieurs fiches. La sélection
d'une version publie ses fiches dans le catalogue local en une transaction. L'ouverture
d'une fiche dans l'éditeur crée une copie indépendante lors de l'enregistrement.
Les Services existants, Connexions et droits suivent leurs parcours habituels.
Le [guide auteur](plugin-authoring.md) fournit les sources des Samples et la commande
de signature.
L’[API Plugins](plugin-api.md) détaille les routes d’aperçu, d’installation et d’activation.

## Préparer une archive

Le ZIP contient un `manifest.json` UTF-8, sa signature Ed25519 binaire `manifest.sig`
et un fichier `services/<code>.yaml` autonome par contribution. Signer les octets
exacts du manifeste avec la clé privée de l'éditeur. Le SHA-256 de chaque fiche est
calculé sur ses octets et porté par son entrée dans le manifeste.

Le manifeste contient les champs suivants.

| Champ | Valeur |
|---|---|
| `format_version` | `1` |
| `code` | Code durable qualifié par l'éditeur, par exemple `example.studio` |
| `version` | Version stable `MAJEUR.MINEUR.CORRECTIF` |
| `label`, `description` | Objets avec les textes `en` et `fr` |
| `minimum_galaris_version`, `maximum_galaris_version_exclusive` | Bornes (incluse puis exclue) |
| `contributions` | Pour chaque fiche, `family: service_preset`, son `code`, son `label` FR/EN, `contract_version: 1` et son `sha256` hexadécimal |

La fiche YAML utilise le contrat du catalogue de Services, avec ses métadonnées
`catalog` et au moins un protocole disponible. Le code doit correspondre à celui de
la contribution. Galaris ajoute les informations d'origine à la fiche publiée.
L'archive est limitée à 2 Mio compressés, 4 Mio décompressés et 16 fiches.
Le backend Rust vérifie la structure de l’archive, la signature du manifeste,
les contrats de contribution et l’empreinte des fichiers. La lecture se fait en
mémoire sans extraction. Rust valide le JSON des modèles de données. Le lecteur de
Services décode les fiches YAML signées, refuse les alias et les clés dupliquées et
contrôle la portabilité. `ServiceCreate` valide les données décodées.

Configurer `PLUGIN_TRUSTED_PUBLISHERS` dans l'environnement du backend. Cette
valeur JSON associe le premier segment du code de plugin à la clé publique Ed25519
brute de 32 octets encodée en hexadécimal. La clé privée reste chez l'éditeur.
Une liste vide désactive les imports. Le retrait d'une clé retire ses contributions du
catalogue au démarrage suivant.

## Installer et vérifier

1. Choisir l'archive et vérifier les capacités, l'empreinte du signataire et la compatibilité.
2. Installer la version inactive, puis l'activer. Dans **Configurer → Services & connexions**,
   choisir sa fiche avec **Nouveau service**, puis **Configurer une copie**. Adapter
   les réglages et enregistrer le Service.
3. Dans **Plugins**, désactiver la version puis confirmer sa désinstallation. Le catalogue
   retire la fiche et le Service déjà enregistré reste utilisable.

Sur une branche hors de la plage déclarée, le forçage n'est proposé qu'en
`APP_ENV=dev`. Il est lié à l'archive et à la révision de l'image. Après changement
de branche, mettre à jour l'image pour exposer la nouvelle révision. Une image sans
révision connue n'accepte cette dérogation que pendant la vie du processus courant.
L'installateur vérifie toujours l'intégrité, le signataire et le contrat des fiches.

## Ajouter des contributions exécutables

Utiliser `format_version: 3` pour les contributions exécutables. La famille détermine
les chemins et les empreintes des fichiers.

| Famille | Fichiers et contrat |
|---|---|
| `document_format` | Contrat 2. Déclaration de codec Rust ou module WebAssembly et sa source initiale signée, avec `frontend/<code>.mjs`. |
| `llm_provider` | Contrat 2. Profil Chat Completions dans `backend/<code>.json`. |
| `preview_converter` | Contrat 2. Module WebAssembly dans `backend/<code>.wasm`. |
| `file_share_protocol` | Contrat 2. Déclaration de catalogue HTTP dans `backend/<code>.json`. |
| `data_template` | Contrat 1. `data/<code>.json` et `sha256`. La copie importée possède ses droits et ses révisions. |

Le code d'une contribution exécutable est celui du plugin ou un sous-code séparé
par un point. `PLUGIN_EXECUTABLE_PUBLISHERS` est la liste JSON des éditeurs auxquels
l'opérateur accorde la confiance d'exécution du serveur et du navigateur Galaris.
Le code est chargé après vérification de signature et activation explicite.

Après la mise à jour, le registre désélectionne les versions du manifeste 2
qui utilisaient le contrat d’exécution Python et journalise leur désactivation.
L’API les signale avec `legacy_executable` et refuse leur installation et leur
activation. Le registre conserve les archives installées et leurs événements.
Publier une nouvelle version au format 3 pour remettre la contribution en service.
Les fiches déclaratives et les modèles de données gardent leurs formats existants.

Le module web d’un format documentaire exporte
`createFormat(host)` et renvoie `editor`, `snapshot` et éventuellement `preview` et `embed`.
`host` fournit `vue`, `useI18n`, `solaire`, `saveBlobAsResource` et les composants
`QBanner`, `QBtn`, `QBtnToggle`, `QSpace`, `QSpinner` sous `host.quasar`. L'éditeur reçoit
`DocumentContentSource`. Le module web est public pendant l'activation.
La [façade frontend](../../../front/app/document/pluginHost.ts) liste les fonctions Vue
fournies par l'hôte et chargées à la demande.

Les plugins qui utilisent la barre commune prennent le composant dans
`host.DocumentToolbar`. Déclarer une version minimale de Galaris qui fournit
ce composant et vérifier l'ouverture de l'éditeur sur cette version.
[Contrat de la barre d'outils](document-formats.md)

Pour afficher le format en mode Intégré dans un autre document, déclarer `embed`
dans les surfaces du codec et renvoyer le composant `embed` depuis `createFormat(host)`.
Ce composant reçoit la source autorisée en lecture seule. Un éditeur peut lui-même composer
des références avec `host.DocumentLink`, `host.DocumentCard` et `host.DocumentEmbed`.
[Contrat des références](document-references.md)

Le registre Rust enregistre la sélection et ses événements dans la même
transaction PostgreSQL. L’API publie les contributions préparées après confirmation
du commit. Le worker Process relit la sélection au démarrage et la réconcilie
toutes les deux secondes sous le même verrou.
Il retire les contributions obsolètes avant de préparer leurs remplaçantes. Les
opérations déjà engagées peuvent se terminer.

Avant la sélection, Chromium charge chaque module autonome dans un contexte neuf,
sans accès à l'application ni requêtes réseau, et vérifie l'export `createFormat`.
Un échec d'import conserve la sélection précédente et ajoute un événement au journal.
L'appel de `createFormat(host)`, le montage et les interactions de l'éditeur restent
à qualifier dans le frontend assemblé. Les diagnostics de `/data/update-diagnostics`
gardent l'étape, la version et la cause expurgée des échecs de chargement et d'installation.
Au démarrage, l'API vérifie les archives sélectionnées avant de servir les requêtes.
La désactivation retire les contributions et leurs modules. Elle conserve les documents,
leurs révisions et les configurations locales.

## Convertisseurs Rust d’aperçu

Le manifeste `format_version: 3` accepte les fiches de Service, les modèles de données,
les formats documentaires, les fournisseurs LLM, les protocoles de fichiers et
les convertisseurs `preview_converter` de `contract_version: 2`. Pour un
convertisseur, le ZIP signé contient `backend/<code>.wasm`. Le bloc signé `wasm`
déclare `source_extension` en minuscules, avec le point initial, puis
`max_input_bytes` et `max_output_bytes`, compris entre 1 et 1 Mio.
L’éditeur doit disposer de la confiance d’exécution.

Le module exporte une mémoire `memory` et deux fonctions WebAssembly.

| Export | Contrat |
|---|---|
| `galaris_allocate(capacity: i32) -> i32` | Retourne l’adresse d’un tampon inscriptible de la capacité demandée. Une valeur négative indique un refus. |
| `galaris_preview(pointer: i32, length: i32, capacity: i32) -> i32` | Reçoit les octets source au début du tampon. Écrit le texte UTF-8 dans ce tampon et renvoie la longueur de sortie. Une valeur négative indique un refus. |

Le backend demande une capacité égale au maximum de la longueur d’entrée et
de la limite de sortie. Il vérifie les exports à l’activation et instancie un
nouveau module pour chaque aperçu. Le module ne déclare ni fonction de démarrage,
ni import de capacité, ni dépendance Python ou service externe. Le moteur borne
la mémoire linéaire à 16 Mio et l’exécution à 20 millions d’unités de calcul.
Les octets source proviennent du parcours autorisé de Documents, qui sert le
résultat en `text/plain` et conserve la pièce jointe d’origine. Un module invalide
ne remplace pas la version active.

## Fournisseurs LLM validés par Rust

Avec le manifeste 3, une contribution `llm_provider` de `contract_version: 2`
déclare le fichier signé `backend/<code>.json`. L’exemple **Sample Fournisseur IA**
sous `plugins/sample/provider/` utilise les trois champs du contrat.

| Champ | Valeurs |
|---|---|
| `base_url` | URL HTTPS du fournisseur ou HTTP sur `127.0.0.1` ou `[::1]`, sans identifiants, paramètres ni fragment. |
| `auth_type` | `api_key` pour une clé requise ou `optional_api_key` pour une clé facultative. |
| `protocol` | `chat_completions`. |

L’éditeur doit disposer de la confiance d’exécution. Rust valide le profil à
l’activation. L’administrateur configure la clé et les modèles depuis le
catalogue des fournisseurs. La passerelle effectue les requêtes Chat
Completions via le client HTTP Rust et décode les flux Chat bruts en Rust.
Les appels conservent les reçus de consommation et les contrôles d’accès
existants. La désactivation retire le profil du catalogue et
conserve la connexion et les modèles configurés.

## Protocoles de fichiers Rust

Avec le manifeste 3, une contribution `file_share_protocol` de
`contract_version: 2` déclare `backend/<code>.json`. Sa définition signée
indique `"protocol": "http_files"` et un tableau `files` de 1 à 256 chemins
relatifs. Chaque chemin comporte au plus 32 segments et 512 octets UTF-8.
Rust valide le catalogue à l’activation et déduit son arborescence de ces
chemins. Les fichiers sont consultables, listables par pages et téléchargeables en
lecture seule par leur URI canonique.

Le Service configure la racine HTTP ou HTTPS et associe le `token` du
transport à un paramètre de Connexion. L’agent y accède par sa Connexion
active. Rust vérifie le jeton Bearer par un `HEAD` sur le premier fichier
d’une collection avant de la lister. Il utilise `HEAD` pour les métadonnées
d’un fichier et streame le corps de `GET` sous la limite demandée, plafonnée
à 512 Mio. Les requêtes utilisent l’encodage identity et refusent les
redirections. Une interruption ou un dépassement supprime le fichier partiel.
L’éditeur doit disposer de la confiance d’exécution. La désactivation retire le
protocole et conserve le Service et ses Connexions.

## Formats documentaires avec un codec Rust

Avec le manifeste 3, une contribution `document_format` de
`contract_version: 2` signe le module `frontend/<code>.mjs` dans
`frontend_sha256`. Pour utiliser le codec intégré, signer le sélecteur
`backend/<code>.json` dans `sha256`. Le sélecteur `{"codec":"png"}` utilise
le codec du module Documents pour créer un canevas initial transparent, valider une image unique de 2048 pixels
par côté et 8 Mio au plus, et comparer les pixels visibles de deux révisions.
Le champ `version` continue d’identifier la version du format de document.
L’éditeur doit disposer de la confiance d’exécution.

Le module navigateur exporte `createFormat(host)` et est qualifié à
l’activation. Les droits, les révisions immuables et la vérification de la
révision attendue relèvent de Documents. La source et ses révisions restent
téléchargeables par les lecteurs autorisés après le retrait du plugin.

### Codec WebAssembly d’un éditeur

Pour embarquer son propre codec, signer `backend/<code>.wasm` dans `sha256`
et la source initiale non vide `backend/<code>.bin` dans `initial_sha256`.
Le bloc `wasm` déclare le type MIME `application/vnd.*` ou `application/x-*`,
l’extension `source_extension` en minuscules avec le point initial, puis les
limites `max_input_bytes` et `max_text_bytes` comprises entre 1 et 1 Mio.
Chaque fichier du ZIP, dont la source initiale, reste limité à 512 Kio.

Le codec expose la mémoire `memory` et l’allocateur `galaris_allocate` définis
dans le contrat d’aperçu, ainsi que les deux fonctions suivantes.

| Export | Contrat |
|---|---|
| `galaris_validate(pointer: i32, length: i32) -> i32` | Reçoit les octets source et renvoie zéro s’ils sont valides. Une autre valeur refuse la source. |
| `galaris_extract(pointer: i32, length: i32, capacity: i32) -> i32` | Écrit du texte UTF-8 sans caractère NUL au début du tampon et renvoie le nombre d’octets. Une valeur négative refuse l’extraction. |

Le runtime alloue le maximum de la longueur d’entrée et de la capacité de
sortie demandée, vérifie les bornes, puis restitue les octets source d’origine
à l’extracteur après la validation. Le module s’exécute dans une nouvelle
instance pour chaque appel, sans imports hôtes ni fonction de démarrage, avec
16 Mio de mémoire linéaire et 20 millions d’unités de calcul. À l’activation,
il valide et extrait la source initiale signée avant publication. Le texte
extrait alimente l’index de recherche de la révision courante. Une entrée
invalide ou une extraction hors limites refuse la sauvegarde en cours.

## Alimenter le catalogue

Déposer les ZIP signés approuvés dans `PLUGIN_CATALOG_DIRECTORY`, par défaut
`/data/plugins/catalog`. **Administrer → Plugins → Catalogue** affiche ces versions
et réutilise l'aperçu signé de l'import manuel avant l'installation inactive. Ce miroir
est géré par l'opérateur.

### Catalogue distant administré

`PLUGIN_CATALOG_REMOTE_URL` pointe vers un répertoire HTTPS administré. Configurez sa
clé publique Ed25519 avec `PLUGIN_CATALOG_REMOTE_PUBLIC_KEY` en hexadécimal. Le catalogue
sert `index.json`, `index.sig` et `archives/<sha256>.zip`. L'index a `format_version: 1`,
un `sequence` entier croissant, `issued_at` et `expires_at` en UTC (validité maximale de
sept jours), `releases` avec `manifest`, `digest` et `signer` obtenus lors de l'inspection
des ZIP approuvés, et `revoked`, la liste cumulative des digests retirés. Signez les octets
de l'index avec une clé distincte des clés éditeur. Le moteur Rust télécharge en HTTPS
et contrôle la signature et les manifestes des versions avant d’accepter un index.
Il refuse les redirections, les réponses compressées et les dépassements de délai ou de taille.

```bash
python -m plugins.sample.package sign-index catalogue.pem index.json index.sig
```

Publiez d'abord les archives par empreinte, puis le nouvel index et sa signature. Le moteur
Rust écrit le dernier index accepté de façon atomique dans le volume du catalogue. Un ancien numéro d'index ou
une révocation retirée ne peut le remplacer. L'index en cache reste utilisable jusqu'à
expiration. Le téléchargement vérifie à nouveau l'index, l'empreinte et la signature
de l'éditeur. L'API relève les révocations du catalogue chaque minute et désactive
les versions concernées. Le registre conserve le blocage par empreinte même après
l'expiration de l'index, une panne du catalogue ou la désinstallation. Une empreinte
révoquée ne peut plus être importée manuellement ni réactivée. Les documents, révisions,
Services locaux et Connexions conservent leurs données.

### Préparer une publication déclarative

Le préparateur utilise les clés éditeur de `PLUGIN_TRUSTED_PUBLISHERS` pour vérifier
les ZIP. Pour chaque `<nom>.zip`, fournir `<nom>.qualification.json` et sa signature
Ed25519 binaire `<nom>.qualification.sig`, émise par une autorité distincte de l'éditeur
et du catalogue. L'attestation a `format_version: 1`, `digest` (SHA-256 du ZIP),
`source_repository` (HTTPS), `source_commit` (empreinte Git), `report_digest`
(SHA-256 du rapport conservé par le qualificateur) et les contrôles
`bundle`, `compatibility`, `permissions`, `localization` et `lifecycle` dans `checks`.

```bash
python -m app.plugin.publication ./candidats ./catalogue-suivant \
  --catalogue-key catalogue.pem --qualification-key qualification-public.hex \
  --previous ./catalogue-courant --revoke "$revoked_digest"
```

Pour la première publication, omettre `--previous` et `--revoke`. Le moteur Rust
prépare le nouveau répertoire, vérifie les attestations et signe l’index. Il poursuit
la séquence et conserve les révocations. Le moteur valide les modèles JSON et
transmet les fiches décodées à `ServiceCreate`. La destination doit être libre. Le moteur publie
le répertoire par un renommage atomique, avec les archives et leurs attestations
indexées par empreinte. L'opérateur
publie `index.json`, `index.sig` et `archives/` après contrôle. Les contributions
exécutables sont réservées au circuit des éditeurs explicitement approuvés par
l'opérateur. L'isolation des éditeurs tiers et l'hébergement officiel sont suivis
dans le [plan des plugins](../../../project/plans/infrastructure-plugins-galaris.md).
