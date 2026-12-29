# 0354 — Référentiels partagés par instance

Décision du 30 décembre 2026. Précise la [décision 0349](0349-domain-entity-stores.md).

Une lecture par identifiant ne doit pas multiplier les requêtes par utilisateur.
Chaque module fournit un service par notion peu volumineuse. La première demande
charge la liste complète des champs nécessaires et construit son index en mémoire.
Les appels concurrents partagent le chargement, puis chaque appel consulte le même
index pour toute l’instance serveur. Un identifiant absent dans une liste déjà
chargée ne déclenche aucune requête supplémentaire.

Cela concerne les agents, les utilisateurs, les profils, les modèles, les services
et les paramètres de référence. Les listes d’outils et de skills configurées se
partagent par agent et destination. Le partage VNC complète ensuite le Chat concerné.
Les droits restent propres à chaque appelant. Secrets, fichiers, rounds et contenus
volumineux restent hors de ces index.

Les écritures, suppressions et historiques restent en base. Après validation,
la notification invalide la génération concernée dans chaque processus serveur.
Le prochain lecteur recharge la liste. Une lecture commencée avant invalidation
ne peut publier son résultat dans la nouvelle génération. En cas de perte du
canal de notification, la lecture directe reste disponible.
