<p align="right"><strong>Français</strong> · <a href="../../en/dev/plugin-authoring.md">English</a></p>

# Construire un plugin Galaris

Choisir la façade du domaine qui possède l'opération. Pour un Service HTTP ou MCP
déjà pris en charge, l'archive contient une fiche et des liaisons de paramètres.
Pour un nouveau format de document, le plugin choisit le codec et apporte les rendus.
Galaris fournit les droits, les transactions, les révisions et les commandes
de bibliothèque. La [conception du chargeur](../../../_bmad-output/backlog/story-infrastructure-plugins-galaris.md)
décrit les autres familles et leur état de réalisation.

Le [contrat du bundle](plugin-bundles.md) définit ce que le chargeur accepte. L’[API Plugins](plugin-api.md)
documente l’aperçu, l’installation et l’activation des versions signées.

## Samples à reproduire

En `APP_ENV=dev`, **Administrer → Plugins** affiche les trois Samples du dépôt.
L'interrupteur **Activation** sur chaque carte commande la publication du format
ou de la fiche de Service. Son état est conservé dans l'instance.
Pour Dessin, créez un document **Dessin (Sample)** dans Documents. Pour REST et MCP,
créez un Service à partir de la fiche correspondante, qui préremplit l'URL de démonstration.
La Connexion REST utilise le jeton `sample-token`. La route REST `GET /status` et
la fonction MCP `sample_value` renvoient `sample-ok`.

Pour tester l'installation et le retrait avec le registre, utilisez les ZIP signés
ci-dessous. Une version gérée par le registre prend la priorité sur la fiche de
développement du même code, y compris après retrait.

| Sample | Sources | Exécution |
|---|---|---|
| **Sample REST** | `plugins/sample/rest/` | Bundle signé dans **Administrer → Plugins**. La Connexion fournit l'URL et le jeton, via le protocole intégré `rest.api`. |
| **Sample MCP** | `plugins/sample/mcp/` | Bundle signé dans **Administrer → Plugins**. La Connexion fournit l'URL du serveur MCP HTTP de qualification. |
| **Dessin (Sample)** | `plugins/sample/drawing/` | Contribution native de développement. Créer le format **Dessin (Sample)** dans Documents. |
| **Dessin (ZIP)** | `plugins/sample/drawing/` | Archive signée. Créer le format **Dessin (ZIP)** après activation. |
| **Sample Fournisseur IA** | `plugins/sample/provider/` | Archive signée. Configurer le profil OpenAI-compatible en dev avec `sample-token`. |
| **Sample Conversion** | `plugins/sample/preview/` | Archive signée. Après activation, demander un aperçu d'une pièce jointe UTF-8 `.sample-note`. |
| **Sample Données** | `plugins/sample/data/` | Modèle JSON signé. Télécharger le modèle sur la carte puis l'importer dans Documents. |
| **Sample Partage de fichiers** | `plugins/sample/file_share/` | Protocole et fiche de Service dans le même ZIP. En dev, activer, créer le Service depuis la fiche puis renseigner `sample-token` dans la Connexion. Tester la Connexion de l’agent et ouvrir `sample-storage://note.txt` dans le navigateur de fichiers. |

## Construire et signer

Le conditionneur autonome `plugins/sample/package.py` utilise Python et `cryptography`
dans l’environnement de signature de l’éditeur. Pour Dessin, compiler d’abord le module
Vue avec `node plugins/sample/drawing/build.mjs DOSSIER` dans le conteneur frontend de
développement puis signer le dossier produit. Les autres exemples se signent directement.

```bash
python -m plugins.sample.package init-key publisher.pem
python -m plugins.sample.package public-key publisher.pem
python -m plugins.sample.package build publisher.pem plugins/sample/rest sample-rest.zip
```

Conserver la clé privée chez l’éditeur. Configurer la clé publique sous le préfixe
`sample` dans `PLUGIN_TRUSTED_PUBLISHERS`. Consulter les [contrats de contribution](plugin-bundles.md)
pour les autorisations supplémentaires et les limites des formats.

## Exemples à adapter

### Distribuer un modèle de données

Placer ce `manifest.json` dans le dossier de préparation. Adapter la plage à la version de
Galaris que vous qualifiez. Le packager calcule `sha256` avant de signer le manifeste.

```json
{
  "format_version": 1,
  "code": "example.inventory",
  "version": "1.0.0",
  "label": {"fr": "Inventaire de démonstration", "en": "Demo inventory"},
  "description": {"fr": "Modèle JSON importable.", "en": "Importable JSON template."},
  "minimum_galaris_version": "0.3.2",
  "maximum_galaris_version_exclusive": "1.0.0",
  "contributions": [{
    "family": "data_template",
    "code": "example.inventory",
    "label": {"fr": "Inventaire", "en": "Inventory"},
    "contract_version": 1
  }]
}
```

Dans le même dossier, créer `data/example.inventory.json`.

```json
[
  {"sku": "DEMO-001", "quantity": 3, "available": true},
  {"sku": "DEMO-002", "quantity": 0, "available": false}
]
```

Construire le ZIP avec la clé de l’éditeur `example` en réutilisant la commande de signature
du guide. Après activation, télécharger le modèle sur sa carte ou via l’API. Dans
**Documents → Nouveau document depuis…**, importer le JSON. Modifier la quantité dans la copie
et vérifier que le modèle téléchargé garde ses valeurs.

### Connecter un Service REST ou MCP

Pour REST, créer un dossier avec ce `manifest.json`. La contribution `service_preset`
porte le code de la fiche YAML.

```json
{
  "format_version": 1,
  "code": "example.stock",
  "version": "1.0.0",
  "label": {"fr": "Stock", "en": "Stock"},
  "description": {"fr": "Connecteur REST.", "en": "REST connector."},
  "minimum_galaris_version": "0.3.2",
  "maximum_galaris_version_exclusive": "1.0.0",
  "contributions": [{
    "family": "service_preset",
    "code": "example-stock",
    "label": {"fr": "Service Stock", "en": "Stock service"},
    "contract_version": 1
  }]
}
```

Créer `services/example-stock.yaml` avec le même code de contribution.

```yaml
code: example-stock
label: Example Stock
catalog:
  format_version: 1
  version: 1.0.0
  summary:
    en: Read stock from a configured connection.
    fr: Lire le stock via une connexion configurée.
capabilities:
  - rest.api
rest_config:
  base_url: ${connection:url}
  auth:
    type: bearer
    param: token
connection_schema:
  params:
    url: {type: string, label: URL, required: true}
    token: {type: password, label: Token, required: true}
```

Configurer une copie du Service après activation. Dans sa Connexion, renseigner l’URL et le
jeton d’un serveur synthétique. Utiliser une route de lecture connue, par exemple `GET /status`.
Pour MCP, garder la même structure de manifeste avec une nouvelle identité, par exemple
`example.inventory-tools`, et le code de contribution `example-inventory-tools`. Placer cette
fiche dans `services/example-inventory-tools.yaml`.

```yaml
code: example-inventory-tools
label: Example Inventory Tools
catalog:
  format_version: 1
  version: 1.0.0
  summary:
    en: Connect to an inventory MCP server.
    fr: Connecter un serveur MCP d’inventaire.
capabilities:
  - http.mcp
mcp_config:
  type: http
  auth:
    type: none
    url_param: url
connection_schema:
  params:
    url: {type: string, label: URL, required: true}
```

Renseigner dans la Connexion l’adresse MCP Streamable HTTP du serveur synthétique. Vérifier
la découverte des fonctions et appeler une fonction de lecture de la fixture. Si la cible
exige une authentification, choisir le mode documenté par le [catalogue de Services](service-catalog.md).

En `APP_ENV=dev`, utiliser `http://127.0.0.1:8000/api/plugin-samples/mcp/` depuis
le backend. Affecter à l’agent une Connexion active. Vérifier que `tools/list`
annonce `sample_value` avec `readOnlyHint: true`, puis appeler cette fonction
sans argument via `tools/call`. Le premier élément de `content` doit contenir
le texte `sample-ok`.

## Recette pour un agent auteur

1. Choisir la ligne de la matrice et lire son contrat, son Sample et son test.
2. Identifier les codes, versions, droits, données et points d'entrée livrés.
3. Tester avec des ressources synthétiques. En cas d'erreur d'écriture ou
   d'interruption, vérifier l'état qui reste visible et ce qui peut être rejoué.
4. Vérifier les limites de la façade et documenter le comportement après retrait.
5. Donner les commandes reproductibles, les résultats API et navigateur, et les
   capacités restant à qualifier. Associer les preuves à l'empreinte du bundle.

Les skills `galaris-plugin-author` et `galaris-plugin-qualification` sont dans
`.agents/skills`. Ils guident respectivement la construction et la vérification
sous le contrôle de l'opérateur.

L’agent Galaris fourni avec l’application reçoit le skill système
`galaris-plugin-development` par défaut. Il le charge à la demande. Pour un autre agent,
l’affecter dans **Configurer → Compétences → Autorisations**. Le skill peut lire ces
guides via les fonctions de documentation autorisées. La construction et la qualification
d’un ZIP demandent aussi un espace de travail, les outils adéquats et un accès aux sources
ou aux exemples. La clé privée reste dans l’environnement de signature de l’éditeur.
Voir le [guide des compétences](../user/skills.md) pour les droits.

```bash
make tests ARGS=plugin
make tests-front-components ARGS='document-formats.spec.mjs plugins.spec.mjs --project chromium'
make tests-e2e ARGS='plugin-release-lifecycle.spec.mjs --project chromium'
make typecheck
make docs-prepare
```
