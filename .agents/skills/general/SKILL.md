---
name: general
description: Retrouver et maintenir les consignes de Galaris, choisir les commandes Docker et Make, gérer les dépendances et les vérifications transversales.
---

# Travailler dans Galaris

Lire les rubriques concernées du [référentiel](references/directives.md).
Pour corriger une consigne, conserver sa référence, suivre les
[règles du registre](references/directives.md#utilisation) et aligner le guide concerné.

Pour une correction locale, partir du code et des tests concernés. Utiliser la cartographie
générée ou `docs/fr/dev/README.md` si le domaine ou ses consommateurs sont difficiles à situer.

`make tests` isole chaque exécution dans son propre projet
Compose. La pile de développement, elle, dérive ses noms de conteneurs de
`APP_NAME` et publie des ports. Pour une vérification dans le navigateur, identifier
l’instance qui sert le checkout à qualifier. Si une deuxième instance est nécessaire,
vérifier ses noms, ports et volumes avant son démarrage.

## Utiliser Docker et Make

Exécuter Rust, Python, uv, Node, npm et PostgreSQL dans leurs conteneurs.
Consulter `make help` pour l’application et `make help-dev` pour le développement.
Les commandes restent soumises à l’[accord préalable de l’utilisateur](references/directives.md#collaboration) dans le périmètre de R177.

| Commande | Usage |
|---|---|
| `APP_ENV=dev make start` | Démarrer la stack de développement |
| `make log SERVICE=back` / `make log SERVICE=frontend` | Diagnostiquer un service |
| `make tests` | Exécuter les tests backend avec une base éphémère |
| `make typecheck` | Vérifier les types Rust et Vue, les tests frontend et la parité i18n |
| `make architecture-check` | Vérifier frontières et documentation générée |
| `make project-context` | Régénérer la cartographie déterministe |
| `make sync-db` | En développement, faire converger schéma et datasets avec DbAdmin sans redémarrer |
| `make update` | Construire les sources du checkout courant, sur toute branche ou tag et quel que soit `APP_ENV` ; `RELEASE_DIR` sélectionne facultativement des images qualifiées. Attendre la convergence complète et la disponibilité. |

Les tests Rust utilisent une base isolée. Les contrôles de compatibilité utilisent des données synthétiques et, pour les mises à niveau, une version Rust précédente.

## Respecter le hot reload

Vue se recharge automatiquement en développement. Les modifications du serveur Rust
nécessitent une reconstruction avec `make update`.

## Gérer les dépendances

- Backend : déclarer dans `back/Cargo.toml`, puis utiliser `make upgrade-deps-back`.
- Frontend : déclarer dans `front/package.json`, puis utiliser `make upgrade-deps-front`.
- Conserver `back/Cargo.lock` et `front/package-lock.json` cohérents avec les manifestes.
- Ne pas installer une dépendance directement sur l’hôte.
- Après le remplacement ou le retrait d’une dépendance frontend, redémarrer le service de
  développement avec `APP_ENV=dev make restart-service SERVICE=frontend`, puis ouvrir un
  consommateur concerné sur cette instance et inspecter les erreurs réseau et Vite. Le hot
  reload peut conserver des dépendances supprimées dans son optimiseur ; un build ou un test
  démarré sur un serveur neuf ne vérifie pas la transition de l’instance déjà en cours.

## Gérer configuration et données

- Ajouter toute variable permanente à `.env.example` et à la structure de configuration concernée.
- Ne jamais exposer le contenu de `.env` ni un secret dans les logs, tests ou réponses.
- Utiliser DbAdmin Rust via `make sync-db` en développement.
- Sur un site actif, `make update` vérifie la compatibilité puis bascule en ligne ou refuse le changement.
  La synchronisation DbAdmin nécessite une installation déjà arrêtée.
- `make uninstall FORCE` supprime les volumes sans demander confirmation.

## Références selon le changement

- [Installation et mise à niveau](references/installation.md)
- [Persistance, caches et réveil des workers](references/backend.md)
- [Documents, Memory et Process](references/resources.md)
- [Formats éditoriaux et applications HTML](references/editorial.md)
- [Éditeurs de connexion](references/connections.md)
- [Boutons, modales et pagination](references/frontend.md)
- [Documentation produit et BMAD](references/documentation.md)

## Valider proportionnellement

Lorsqu'il faut choisir entre plusieurs travaux de fiabilité, chercher la garantie touchée
dans `_bmad-output/regressions.json`, puis lire l'audit et le test référencés. Comparer l'effet
sur l'utilisateur et la cause démontrée des incidents. Des symptômes similaires justifient
une recherche de cause commune ; proposer une correction transverse quand cette cause est
confirmée dans plusieurs parcours. Le registre recense des cas documentés et ne mesure
pas leur fréquence en production.

Pour arbitrer une variante, utiliser le plan ou l'audit en cours. Par exemple, si une
recherche doit gagner en précision tout en conservant son rappel, comparer les deux mesures
sur les mêmes questions et examiner les cas perdus. Si la comparaison est indécise, préciser
quelle observation supplémentaire pourrait faire changer la décision avant de relancer un essai.

Pour un changement qui traverse plusieurs domaines, partir du parcours décrit dans
`docs/fr/dev/functional-tests.md`. Retrouver avec `rg` la façade appelée, ses consommateurs
et les scénarios qui exercent la garantie. Lire leurs assertions avant de choisir les tests.
Un changement de partage documentaire, par exemple, peut demander de vérifier la prochaine
lecture par le bénéficiaire après révocation, même si le diff touche uniquement le partage.

Pour une régression de reprise ou de compatibilité, enrichir le scénario existant avec un
état initial synthétique reproductible, l'interruption ou la transition en cause et l'effet
durable attendu. Pour un travail relancé après un effet externe, vérifier à la fois le nombre
d'effets produits et le résultat finalement accessible à l'utilisateur.
