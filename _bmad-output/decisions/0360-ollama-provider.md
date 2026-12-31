# 0360 — Adaptateur Ollama et façade LLM

Décision du 30 décembre 2026.

Pour rendre la façade LLM indépendante des détails d’Ollama, le serveur enregistre dans `back/modules.rs`
l’adaptateur `ManagedProvider` de `bridge.ollama`. Le contrat de `app.llm`
concerne les serveurs configurables qui exposent Chat et la gestion de modèles.
Il laisse chaque connexion conserver son adresse et sa clé facultative.

Le bridge construit le client Rig, traduit les paramètres Chat, décode le
catalogue et prépare les requêtes de téléchargement et de suppression.
Il conserve le préfixe du proxy et traite un suffixe `/v1` comme la version
de l’API compatible OpenAI. Les opérations natives utilisent la racine du serveur.

La façade conserve les autorisations, les identifiants, les règles de concurrence,
la tarification et la sélection du transport. Elle route toujours les décisions
spécialisées vers System One conformément à la décision 0335.
