# 0071 — Dimensions natives best effort et échecs de génération d’image

Statut : accepté — 2026-09-05

## Décision

Cette décision remplace l’exigence de dimensions exactes de
[0070](0070-native-image-dimensions.md), en conservant la génération native sans transformation.
`width` et `height` sont des préférences strictement positives, sans plafond sur la demande.
La génération est toujours best effort : une approximation native n’est pas une erreur et
ne demande pas de confirmation. Une demande de 100000 × 100000 choisit le maximum adapté
du modèle ; elle ne tente jamais d’allouer une image de cette taille dans Galaris.

Le sélecteur conserve une taille exacte disponible. Sinon, il préfère une taille couvrant
les deux côtés et minimise le plus grand agrandissement relatif, puis le nombre de pixels.
Si aucune taille ne couvre la demande, il minimise le plus grand écart relatif absolu,
puis l’écart total ; une égalité favorise la plus grande surface. Le choix parcourt uniquement
les candidats autorisés, jamais un espace proportionnel aux dimensions demandées.
Les candidats restent bornés à 8192 pixels par côté et 33 554 432 pixels au total.

## Application au serveur Rust

Le profil détermine le modèle et la connexion. Le serveur compare les noms uniquement pour
connaître les formats disponibles. Il conserve l’identifiant du modèle approuvé, y compris
les suffixes de routage. Chaque bridge auteur fournit une fonction de sélection conforme à
`app.image.dimensions::SizeResolver`. La composition statique `IMAGE_SIZE_RESOLVERS` de
`back/modules.rs` les rend accessibles aux routeurs. Le calcul du meilleur format reste
commun dans `app.image`. Les tables de tailles et la reconnaissance des familles appartiennent
aux bridges auteurs. Le transport traduit la sélection en paramètres de son protocole.

OpenRouter demande la règle de l’auteur du modèle. En l’absence d’auteur, une seule règle doit
reconnaître l’alias. Le bridge Google distingue les versions de Gemini Image et de Nano Banana
y compris les variantes Lite. Le bridge OpenAI expose des tailles en pixels. Aucune règle
d’un auteur ne change la connexion, les droits ou le modèle choisi par l’utilisateur.

Si une préférence est fournie et qu’aucune règle locale ne détermine les dimensions,
le bridge OpenRouter peut lire les capacités du modèle sur la connexion approuvée. Il fait
une seule lecture après validation de la transaction d’admission, avant la génération.
Il choisit une résolution et un cadrage annoncés ensemble pour une même route compatible
avec les références. Le côté le plus long sert à comparer les paliers, sans prédire les
dimensions finales. Une réponse indisponible, incohérente ou sans capacités utilisables
laisse les valeurs par défaut. Aucun essai de génération ne sert à découvrir les tailles.
Un refus explicite de résolution au routage permet le seul repli existant, sans nouvelle
lecture du catalogue ni changement de modèle.

La façade conserve les octets originaux même si la taille reçue diffère de la sélection.
La trace indique la préférence, la sélection en pixels lorsqu’elle est connue et les
dimensions obtenues. Le résultat MCP
annonce les dimensions réelles, jamais celles demandées si elles n’ont pas été produites.

`image_generate` expose ses véritables échecs comme des erreurs MCP ; les ajustements de taille
n’en font pas partie. Les exceptions ne divulguent pas les réponses brutes du
fournisseur. Un échec ne produit ni URI de succès ni effet de ressource enregistré.

La description de l’outil, son erreur et le skill commun demandent d’expliquer la limitation
au lieu de livrer silencieusement un SVG, du code graphique, une capture ou une image transformée.
L’ajustement des dimensions natives est automatique. Un changement de type de livrable
requiert l’accord explicite de l’utilisateur.
Ces instructions gouvernent le comportement du modèle ; elles ne constituent pas une
interdiction générale de créer des SVG avec les outils de fichiers.

## Validation

- Succès de 640 × 480 et de 100000 × 100000 avec sélection native, sans transformation.
- Sélection directe et via OpenRouter ; exact, supérieur, inférieur, portrait et paysage.
- Transmission des résolutions natives 512/1K/2K/4K et des références via OpenRouter.
- `make tests-rust ARGS=native_image` couvre les noms et variantes, les modèles limités,
  les paramètres par route et le refus explicite de résolution.
- `make tests-rust ARGS=postgres_mcp_authorized_reads_use_live_agent_service_and_token_scope`
  vérifie la requête autorisée, la taille du fichier publié et son rejeu sans nouvelle génération.
- Erreur MCP observable par un client, sans écriture ni projection d’artefact, pour les
  contextes interne et Hermès ; conservation du diagnostic utile et masquage des secrets.

## Références

- [OpenRouter : dimensions normalisées](https://openrouter.ai/docs/guides/overview/multimodal/image-generation)
- [Gemini : résolutions natives](https://ai.google.dev/gemini-api/docs/generate-content/image-generation)
