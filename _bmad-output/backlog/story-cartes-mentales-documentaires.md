---
type: story
title: "Cartes mentales documentaires"
status: draft
refined: false
documentation: true
---

# Cartes mentales documentaires

La [décision 0301](../decisions/0301-native-mind-map-documents.md) décrit le format,
l’éditeur riche, les quatre thèmes, les opérations MCP et les échanges Freeplane,
FreeMind, OPML et XMind. Le [contrat des références](../../docs/fr/dev/document-references.md)
couvre l’intégration dans Texte, les interactions et le repli en cas de cycle.

## Extensions à préciser

- **Thèmes.** Déterminer comment créer et versionner un thème au-delà du catalogue
  livré. Une ancienne révision doit rester lisible si le thème disparaît.
  Le changement de thème ne modifie ni contenu HTML, ni liens, ni pièces jointes.
- **Intégration dans Texte.** Étudier la sélection explicite d’une révision figée
  en complément de la dernière révision autorisée. Distinguer révision de la carte,
  révision de l’hôte et droits courants sur les références. En revenant d’une
  modification, retrouver le brouillon et le cadrage du document hôte.
- **Contenus complexes.** Vérifier les copies et remappages d’images, les liens
  et les médias dans les branches après restauration. Les blocs applicatifs
  restent inertes. Toute interaction avec des Données dépend du
  [parcours de consentement](story-programmes-documentaires-json.md).
- **Échanges et impression.** Ouvrir les exports dans les logiciels destinataires
  et réimporter des cartes synthétiques, dont un classeur à plusieurs feuilles.
  Comparer la structure, les titres et les liens. Distinguer les pertes du format
  d’échange de la fidélité du format natif. Vérifier le découpage PDF des grandes
  cartes et les [captures par format](story-affichage-des-references-documentaires.md).

## Réception

Dans les deux langues, intégrer une carte dans un document Texte, modifier
une branche, revenir au document puis rouvrir une ancienne révision. Répéter
au clavier et sur petit écran. Avec un second lecteur, retirer successivement
le droit sur une référence et sur la carte. Vérifier l’aperçu, l’impression et
l’absence de fuite dans les miniatures partagées.

Mesurer ouverture, ajout d'une branche, recalcul après image/aperçu, mémoire et nombre
de requêtes sur un corpus synthétique commun de 100, 500 et 1 000 nœuds, dont une carte
profonde et une carte riche. Ces tailles sont des paliers de qualification, pas des
capacités déjà garanties. Fixer les budgets avant comparaison et comparer les candidats dans les
mêmes conditions ; ne pas annoncer de gain sans mesure. Vérifier files et mémoire bornées,
annulation à la fermeture et absence de chargement systématique de toutes les ressources.
