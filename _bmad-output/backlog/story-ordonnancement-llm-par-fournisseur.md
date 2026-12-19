---
type: story
title: "Appels LLM — extensions de l'admission par fournisseur"
status: draft
refined: false
documentation: true
---

# Appels LLM — extensions de l'admission par fournisseur

## Contrats à réutiliser

Le [guide administrateur](../../docs/fr/admin/provider-admission.md) décrit les limites
par fournisseur. Le [worker Rust](../../back/app/llm/worker/arbitration.rs) ordonne
les candidats locaux. La transaction PostgreSQL attribue la capacité et revalide
les droits et le budget. Les [tests d’arbitrage](../../back/app/llm/worker/tests/arbitration.rs)
couvrent la rotation des demandeurs et les changements de plafond.
Les [connexions ChatGPT personnelles](../../back/app/llm/provider_capacity.rs)
partagent une capacité commune.

Inventorier chaque demandeur de texte, d’image, d’embeddings, de transcription
et de synthèse vocale. Distinguer les appels physiques tracés des sessions
continues et les priorités locales des limites partagées.

## Extensions à concevoir ou qualifier

| Écart | Critère de réception |
|---|---|
| Provenance typée exhaustive | Prouver chaque demandeur en amont et inventorier les opérations réellement anonymes. |
| Priorités configurables par opération | Registre stable traduit, validation serveur, défauts et remise aux défauts ; ne pas transformer les anciens rangs candidats en configuration déjà disponible. |
| Couverture de tous les transports | Identifier les sessions audio et générations distantes non représentées comme appels physiques tracés ; ne pas les annoncer couvertes par la limite actuelle. |
| Plusieurs backends | Mesurer le respect du plafond partagé et l’équité entre demandeurs sur plusieurs serveurs concurrents, y compris après perte d’un worker. |
| Diagnostics d'attente | Mesures comparables attente/départ/première sortie, distinction file et appel physique, réconciliation après interruption sans génération automatique. |
| Qualification fournisseur et charge | Exercices Ollama et fournisseurs distants autorisés, appels mixtes, saturation et retour au repos ; comparer débit, latence, mémoire et échecs sous les mêmes conditions. |

## Garanties à préserver

L'admission ne donne aucun droit et ne contourne ni budget, ni annulation, ni refus de
contenu, ni politique de rejeu. Une attente vivante ne doit pas être déclarée bloquée
par le watchdog Work. Un transport actif n'est pas préempté par une priorité plus haute.
Une réponse perdue après effet reste à réconcilier. Une baisse de concurrence n'atteste
pas à elle seule un gain de débit ; une priorité candidate ne remplace pas le contrat livré.

Renforcer les suites existantes avec des événements et barrières déterministes pour les
courses admission/annulation, streams, reprises, changements de configuration et extinction.
Publier les mesures et limites de chaque extension avant d'en annoncer la disponibilité.
