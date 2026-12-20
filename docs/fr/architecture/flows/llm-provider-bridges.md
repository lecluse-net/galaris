<p align="right"><strong>Français</strong> · <a href="../../../en/architecture/flows/llm-provider-bridges.md">English</a></p>

# Bridges de fournisseurs IA

`app.llm` est le langage commun des ressources IA. Il expose des connexions détachées du modèle
ORM et des façades par service. Les produits externes vivent dans `bridge.*`.

```text
API / agents / messagerie / mémoire
                  │
                  ▼
             app.llm
  catalogue + contrats + registres
  protocoles OpenAI compatibles génériques
                  │
        résolution par catalog_code
                  ▼
 bridge.<provider>          bridge.models_dev
 endpoints, auth, payloads  métadonnées publiques
```

## Façades disponibles

| Contrat `app.llm` | Responsabilité du bridge |
|---|---|
| `ResourceDiscovery` | Lister modèles, voix ou autres ressources |
| `ModelManagement` | Installer ou supprimer un modèle géré |
| `ModelMetadata` | Enrichir les métadonnées propres au fournisseur |
| `EmbeddingProvider` | Adapter les vecteurs natifs avant validation commune ; conserver le protocole OpenAI par défaut |
| `TranscriptionProvider` | Adapter le STT batch |
| `RealtimeTranscriptionProvider` | Ouvrir une session STT PCM |
| `SpeechProvider` | Produire un MP3 ou un stream PCM |
| `ProviderAuthentication` | Réaliser une authentification externe |
| `ProviderChatTransport` | Adapter requête, réponse et SSE du chat |
| `OpenAIProtocolAdapter` | Normaliser l’URL du protocole commun |
| `RequestParameterPolicy` | Déclarer les paramètres et combinaisons acceptés par modèle et protocole |

Les implémentations reçoivent un `ProviderConnection` immuable. Elles ne reçoivent ni transaction
SQLx ni accès aux tables, sauf lorsqu’une intégration d’authentification possède explicitement la
persistance de ses jetons.

Le proxy applique la politique de paramètres après résolution du modèle et de l’effort,
avant l’envoi Chat ou Responses. Voir la [matrice auditée](../../dev/provider-parameters.md)
pour les règles de compatibilité et leur validation.

## Dimensions des images générées

Le profil choisit le modèle. Pour `image_generate`, les bridges auteurs proposent leurs règles
de dimensions à `app.image` via `SizeResolver` dans `back/app/image/dimensions.rs`.
Pour ajouter une famille, définissez la reconnaissance des noms et les tailles natives dans
le bridge de son auteur. Si cet auteur est nouveau, déclarez sa règle dans
`IMAGE_SIZE_RESOLVERS` de `back/modules.rs`. Le bridge de transport traduit les dimensions
en pixels ou en couple cadrage et résolution. La comparaison des noms conserve l’identifiant
exact transmis au fournisseur.

OpenRouter utilise les mêmes règles que les accès directs. Sans règle locale, il peut
consulter les formats du modèle sur la connexion configurée après l’admission de l’appel.
Il associe les paramètres annoncés par une même route. Le résultat indique toujours les
dimensions du fichier reçu. Voir la [décision 0071](../../../../_bmad-output/decisions/0071-image-generation-failures.md).

## Services spécialisés Hugging Face

Hugging Face conserve `/v1/models` pour le chat et la vision. Ses catalogues spécialisés
utilisent l'API Hub par travail et les fournisseurs d'inférence actifs : embeddings et
transcription via HF Inference ou DeepInfra, voix MP3 via DeepInfra, images via HF Inference.
Les modèles uniquement téléchargeables et les protocoles non implémentés restent exclus.
Le jeton HF existant sert aux appels routés ; aucun compte DeepInfra séparé n'est requis.
Les embeddings partagent la même validation et les mêmes identités d'index que les autres
fournisseurs, y compris via l'API de profils. Voir la [décision 0290](../../../../_bmad-output/decisions/0290-native-provider-embeddings.md).

## Ajouter un fournisseur

Pour le serveur installé, utilisez `back/bridge/`, `back/app/llm/`
et le registre `back/modules.rs`.

1. Créer `back/bridge/<code>/mod.rs`.
2. Déclarer le `ProviderProfile` immuable : identité, URL, acquisition de clé, capacités et champs
   de configuration non secrets.
3. Implémenter une ou plusieurs façades existantes dans le bridge.
4. Enregistrer le profil, les services et la politique de paramètres texte au chargement du package.
5. Ajouter `bridge.<code>` à `back/modules.rs`.
6. Si le fournisseur ajoute un type de connexion personnalisée dans l’interface, contribuer un
   fichier `front/bridge/<code>/llmProvider.ts`.
7. Tester le contrat du bridge et exécuter `make typecheck`, `make architecture-check` et les
   tests concernés.

Le protocole OpenAI-compatible générique ne doit pas être copié dans chaque bridge. Un bridge ne
remplace que les différences du produit : authentification, URL, headers, payloads, découverte ou
streaming.
