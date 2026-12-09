---
title: 'Servir tout le module Onboarding avec Rust en coexistence'
type: feature
ticket: ''
created: '2026-12-09'
status: built
baseline_revision: 'f6dc3bda27754ff5bbcba89309817350cc08ee49'
route: oneshot
route_source: auto
risk: low
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem.** Le serveur de coexistence ne monte que le Dashboard, alors que le module backend Onboarding est déjà porté vers Rust. Il n'a qu'une route et aucun worker ni écriture métier.

**Approach.** Brancher le routeur Onboarding existant dans `serve-pilot` et ajouter son filtre Nginx distinct. Activer le filtre dans le pilote isolé, sans modifier le mode standard ni l'état désactivé du filtre Dashboard. L'authentification, les préférences et la confirmation de Welcome restent dans leurs modules propriétaires.

**Success.** Pour `GET /api/onboarding/overview` via Nginx sur une base pilotée par DbAdmin Rust, l'administrateur et le lecteur obtiennent de Rust le même résultat et les mêmes droits que Python, y compris le refus anonyme. Avec Rust indisponible, le `GET` ne bascule pas automatiquement et la même session retrouve le résultat après retrait explicite de la règle. Les autres routes et méthodes restent sur Python.

</frozen-after-approval>

## Implementation Notes

Oneshot. Le routeur est déjà utilisé par le serveur complet. Le changement de production porte sur la composition du pilote et une règle étroite, sans nouveau schéma, worker, handler ou embranchement frontend. Les preuves viseront les deux bases de recette existantes, sans nouvelle migration ni utilisation de la base de développement.

La lecture du contrat Python a révélé un écart de périmètre sur les agents archivés. Une transaction annulée sur `fresh` a reproduit la différence des deux prédicats SQL (`true` sans filtre et `false` avec filtre) pour une connexion et un processus synthétiques. Les deux projections utilisées uniquement par Onboarding excluent désormais les agents archivés en périmètre restreint. Le scénario HTTP Rust existant est étendu pour préserver aussi le comportement global.

Le build pilote hors ligne réussit en 1 min 19 s après suppression des symboles de débogage de la crate finale. L’image locale `sha256:c7856469252ac487b49a838e53f4dc0a0df68ca2188e79361ff2fbea525e882a` passe sur `fresh` et `upgrade`. Les deux recettes comparent le JSON et les droits des deux comptes, le `401` anonyme, le `504` sans rejeu et les bascules avec la même session. Le build séparé du binaire `cargo` de tests a reçu `SIGKILL` et n’a exécuté aucun test. La régression est rejouée directement via HTTP sur le binaire du pilote, avec la même connexion et le même processus avant et après archivage.

## Plan Change Log

## Review Triage Log

- 0 high, 3 medium deferred, 1 patched. Revue indépendante par `onboarding_review`.
- Langue du `401` anonyme (medium, différé). Python utilise la langue de l’instance, Rust `Accept-Language` ou l’anglais. La parité prouvée ne couvre pas les instances localisées. À traiter sur le contrat d’authentification partagé avant une activation réelle.
- Limite HTTP (medium, différé). Le pilote Rust ne branche pas la limite Python par IP. C’est une politique transversale à qualifier avant d’ouvrir ce pilote au-delà de la recette isolée.
- Fournisseurs signés retirés (medium, différé). Le statut Python peut compter un modèle que Rust écarte faute de déclaration effective. La voie Rust conserve la politique de confiance. La qualification des configurations de catalogue signées reste ouverte.
- Preuve HTTP d’archivage (patch). Le scénario dédié passe sur `fresh`. Avant l’archivage, les deux profils voient les trois statuts configurés. Après, les deux serveurs les masquent pour le lecteur sans supprimer la connexion ni le processus. Leur réponse globale reste identique. Le scénario quitte normalement et nettoie sa fixture.

## Verification

- Compiler en conteneur le binaire du pilote, exécuter les tests Onboarding ciblés si le cache le permet, et contrôler le diff avec `git diff --check`.
- Sur `fresh` et `upgrade`, comparer les JSON avec les mêmes identités, vérifier le refus anonyme, le routage, la panne et le repli explicite. Laisser Onboarding sur Rust seulement après réussite de la recette. Conserver le Dashboard sur Python.
