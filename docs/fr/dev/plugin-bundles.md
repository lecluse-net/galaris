<p align="right"><strong>Français</strong> · <a href="../../en/dev/plugin-bundles.md">English</a></p>

# Bundles de plugins

Une archive signée peut combiner les six familles décrites dans le
contrat des contributions ci-dessous. Pour les fiches de
[Service](service-catalog.md), l’activation publie les fiches dans le catalogue
local en une transaction. Enregistrer une fiche crée une copie indépendante.
Le [guide auteur](plugin-authoring.md) fournit les sources des Samples et la commande
de signature.
L’[API Plugins](plugin-api.md) détaille les routes d’aperçu, d’installation et d’activation.

## Préparer une archive

Le ZIP contient un `manifest.json` UTF-8, sa signature Ed25519 binaire `manifest.sig`
et les fichiers déclarés. Signer les octets exacts du manifeste après calcul des
empreintes SHA-256 de chaque fichier. Le serveur lit l’archive sans l’extraire.
Il vérifie les tailles indiquées par le ZIP et chaque empreinte du manifeste.

Le manifeste contient les champs suivants.

| Champ | Valeur |
|---|---|
| `format_version` | `1`. Les anciennes archives `2` restent lisibles pour les fiches YAML et les modèles JSON sans dépendance d’exécution. |
| `code` | Code durable qualifié par l'éditeur, par exemple `example.studio` |
| `version` | Version stable `MAJEUR.MINEUR.CORRECTIF` |
| `label`, `description` | Objets avec les textes `en` et `fr` |
| `minimum_galaris_version`, `maximum_galaris_version_exclusive` | Bornes (incluse puis exclue) |
| `contributions` | Une ou plusieurs entrées de codes distincts avec `family`, `code`, `label` FR/EN, `contract_version: 1`, `sha256` hexadécimal et les champs propres à la famille |

Une fiche de Service YAML suit le contrat du catalogue, avec ses métadonnées
`catalog` et au moins un protocole disponible. Son code correspond à celui de
la contribution. Galaris ajoute les informations d’origine à la fiche publiée.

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

## Contrat des contributions

Une archive utilise `format_version: 1` et peut combiner les six familles. Chaque contribution
déclare son code, son libellé bilingue, `contract_version: 1` et le SHA-256 du fichier principal.
Hors fiches de Service, le code reprend celui du plugin ou ajoute un suffixe séparé par un point.

| Famille | Fichier et comportement |
|---|---|
| `service_preset` | `services/<code>.yaml` distribue une fiche de Service. |
| `data_template` | `data/<code>.json` contient les données à importer. |
| `document_format` | `backend/<code>.json` contient `{"codec":"png"}`. Déclarer la version du format et `frontend_sha256` pour `frontend/<code>.mjs`. |
| `llm_provider` | `backend/<code>.json` déclare `base_url`, `auth_type` (`api_key` ou `optional_api_key`), `protocol: "chat_completions"` et éventuellement `aliases`. |
| `preview_converter` | `backend/<code>.json` déclare par exemple `{"converter":"utf8","extension":".sample-note"}`. Les notes UTF-8 sont vérifiées jusqu’au dernier octet et servies en texte brut. |
| `file_share_protocol` | `backend/<code>.json` déclare par exemple `{"transport":"http_bearer","names":["note.txt"]}`. Le protocole lit les fichiers déclarés à la racine par HEAD et GET sans redirection. |

Pour les quatre dernières familles, autoriser aussi l’éditeur dans la liste JSON
`PLUGIN_EXECUTABLE_PUBLISHERS`. Le serveur Rust valide les déclarations. Le navigateur
importe le module public actif qui exporte `createFormat(host)` et s’exécute dans l’origine
de Galaris. Réserver cette autorisation aux éditeurs de confiance. La signature garantit
l’origine du module, sans vérifier son fonctionnement dans le navigateur.

Documents conserve les PNG et les révisions après retrait. Le codec vérifie les trames
ligne par ligne. Le quota de stockage de l’instance s’applique au fichier original.
Le partage de fichiers utilise l’adresse HTTPS du Service et un paramètre secret
`token` de la Connexion. En développement, le serveur synthétique écoute aussi en HTTP sur 127.0.0.1.

## Alimenter le catalogue

Déposer les ZIP signés approuvés dans `PLUGIN_CATALOG_DIRECTORY`, par défaut
`/data/plugins/catalog`. **Administrer → Plugins → Catalogue** affiche ces versions
et réutilise l'aperçu signé de l'import manuel avant l'installation inactive. Ce miroir
est géré par l'opérateur.

### Catalogue distant administré

`PLUGIN_CATALOG_REMOTE_URL` pointe vers un répertoire HTTPS administré. Configurez sa
clé publique Ed25519 avec `PLUGIN_CATALOG_REMOTE_PUBLIC_KEY` en hexadécimal. Le catalogue
sert `index.json`, `index.sig` et `archives/<sha256>.zip`. L'index a `format_version: 1`,
un `sequence` entier croissant, `issued_at` et `expires_at` en UTC,
`releases` avec `manifest`, `digest` et `signer` obtenus lors de l'inspection
des ZIP approuvés, et `revoked`, la liste cumulative des digests retirés. Signez les octets
de l'index avec une clé distincte des clés éditeur.

```bash
python -m plugins.sample.package sign-index catalogue.pem index.json index.sig
```

Publiez d'abord les archives par empreinte, puis le nouvel index et sa signature. Galaris
garde le dernier index accepté dans le volume du catalogue. Un ancien numéro d'index ou
une révocation retirée ne peut le remplacer. L'index en cache reste utilisable jusqu'à
expiration. Le téléchargement vérifie à nouveau l'index, l'empreinte et la signature
de l'éditeur. L'API relève les révocations du catalogue chaque minute et désactive
les versions concernées. Le registre conserve le blocage par empreinte même après
l'expiration de l'index, une panne du catalogue ou la désinstallation. Une empreinte
révoquée ne peut plus être importée manuellement ni réactivée. Les documents, révisions,
Services locaux et Connexions conservent leurs données.
