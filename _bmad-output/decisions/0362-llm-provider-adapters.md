# 0362 — Adaptateurs de fournisseurs LLM

Décision du 30 décembre 2026.

La règle de la [décision 0360](0360-ollama-provider.md) s’applique à tous les
fournisseurs. Le module appelant passe par `app.llm`. Le serveur assemble les
profils et leurs adaptateurs dans `back/modules.rs`.

Chaque bridge décrit ses protocoles, ses capacités et ses particularités de
requête. Il traduit les catalogues, les quotas, les paramètres de génération,
les formats audio et les embeddings propres au fournisseur. Les connexions
compatibles sans profil conservent les conventions du protocole commun.

La façade conserve les contrats publics, la sélection de la connexion,
les autorisations, les budgets, la concurrence et le suivi des appels.
Les données initiales du fournisseur sont déclarées avec son bridge.
L’action DbAdmin reste dans le domaine qui possède les tables et les profils.

Pour ajouter un fournisseur compatible, déclarer son profil et son adaptateur
dans le bridge, puis enregistrer le profil à la composition. Les tests de la
façade vérifient le routage et les échanges avec des serveurs simulés.
