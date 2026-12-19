---
type: story
title: "Lecteurs et exports des références documentaires"
status: draft
refined: false
documentation: true
---

# Lecteurs et exports des références documentaires

Les modes Lien, Carte et Intégré, leurs commandes et leur persistance dans
Texte et Carte mentale relèvent du [contrat des références](../../docs/fr/dev/document-references.md).
Les extensions concernent les lecteurs spécialisés et leur fidélité à l’export.

## Étendre un format

1. Recenser les modes disponibles dans chaque hôte et les capacités réelles
   du lecteur. Pour un format de plugin ou un processus externe, proposer
   l’intégration seulement si le propriétaire fournit un lecteur embarquable
   compatible. Garder un lien utilisable après retrait du format.
2. Vérifier les droits de la cible à chaque lecture. Une miniature publiée
   de l’hôte ne doit pas révéler le contenu privé d’une ressource liée.
   Une référence à des Données ne donne aucun droit de lire le JSON.
3. Vérifier les commandes propres au lecteur, la navigation au clavier et
   le retour du focus dans l’éditeur. Après changement de document ou de
   compte, ignorer toute réponse de l’ancien contexte.

## Vérifier chaque export

Comparer l’impression, le PDF, le ZIP HTML et les miniatures produits par
[documentSnapshot](../../front/core/util/documentSnapshot.ts). Utiliser deux
occurrences d’une URI avec des modes, dimensions ou légendes différents.
Contrôler le contenu au-delà de la zone visible et le repli explicite en cas
de limite de capture, d’accès retiré ou de lecteur absent. Aucun export ne
doit rejouer un script ou charger un lecteur externe.

Pour une carte mentale, contrôler aussi le format natif et la conservation des
liens portables dans les [formats d’échange](story-cartes-mentales-documentaires.md).
Exercer un cycle A → B → A, deux occurrences sœurs, une ancienne révision et
un second lecteur après révocation. Pour un plugin, répéter après désinstallation
puis réinstallation, sans modifier la source ni les révisions existantes.
