---
type: story
title: "Événements et Dream après le pilote"
status: dropped
refined: false
documentation: true
---

# Événements et Dream après le pilote

> Remplacé par la [décision 0364](../decisions/0364-local-signals.md).

La [décision 0341](../decisions/0341-dream-event-delivery.md) décrit le pilote abandonné.
Le catalogue de règles, les files de livraison et les outils d’administration du pilote ont été retirés.

## Capacité et reprise

Les [signaux locaux](../../docs/fr/architecture/flows/dream.md#signaux-locaux) disparaissent au redémarrage.
Dream conserve la reprise de ses propres travaux.

## Qualification progressive

Chaque module choisit les traitements compatibles et possède leur configuration.
Les [tests fonctionnels](../../docs/fr/dev/functional-tests.md) couvrent le mécanisme de signaux
et les parcours métier qui subsistent après le retrait du pilote.
