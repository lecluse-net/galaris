# Affichage initial de la Mémoire

## Demande du 26 décembre 2026

« Je trouve long l'affichage de /memory, tu peux optimiser ? »

## Mesure

L'onglet Liste de `/memory` s'ouvre sans recherche, à la date courante,
avec 50 lignes par page. La base PostgreSQL 17 jetable contient 12 000
souvenirs synthétiques, dont 160 datés de 2042, et 500 documents ajoutés
au compte de test. Avec les entrées initiales, la liste compte 12 342 résultats.

Le navigateur mesure le délai entre le clic sur Mémoire et la première
image où les 50 lignes sont présentes. Chaque ouverture doit déclencher
une seule requête `/api/memory/browse` avec le bon agent. Les mesures
utilisent Chromium, le serveur Rust en profil local et le frontend compilé.

## Modifications

- PostgreSQL vérifie les droits et les sources, filtre et trie les champs
  typés. Il construit les objets JSON complets pour la seule page demandée,
  dans le même instantané. Le total reste exact et les droits ne sont pas
  mis en cache.
- La liste réutilise ses formateurs de dates et de nombres. Elle charge le
  composant de miniature uniquement pour les documents, fichiers et pièces
  jointes. Le graphe et la fiche se chargent à l'ouverture.

« c'est quoi ce bouton de reprise ? » Le bouton standard **Réessayer**
apparaît si le navigateur échoue à charger la vue à la demande. Il relance
ce chargement en conservant la liste et ses filtres.

## Résultats

Les durées sont des médianes sur la même base, en alternant les versions.
Chaque série démarre avec un navigateur neuf et une connexion au compte de test.
Les rechargements mesurent le délai depuis la navigation directe vers
`/memory`. La largeur mobile simulée est de 390 pixels.

| Parcours | Essais par version | Avant | Après |
|---|---:|---:|---:|
| Premier clic depuis l'accueil | 11 | 1 164 ms | 609 ms |
| Retour depuis l'accueil | 21 | 632 ms | 217 ms |
| Rechargement sur ordinateur | 21 | 677 ms | 335 ms |
| Rechargement sur mobile | 15 | 643 ms | 324 ms |

La charge de la machine a varié pendant les tests. Dans les 11 paires
d'essais, le premier affichage a été plus rapide avec la nouvelle version.
Après le chargement de l'accueil, le volume médian de JavaScript
supplémentaire au premier clic passe de 150 à 69 ko.

Sur cette base, `EXPLAIN (ANALYZE, BUFFERS)` passe de 4 395 blocs
temporaires écrits à zéro. Le tri de la liste conserve les 50 premiers
résultats en mémoire. Les 26 comparaisons des réponses HTTP complètes
concordent, notamment pour les six tris dans les deux sens, les dates,
les mots-clés, les droits, les documents et les fins de pagination.

Les parcours navigateur couvrent les dates sur Chromium, Firefox et
WebKit aux largeurs de 390 et 1 440 pixels. Le test Chromium du graphe
de 3 000 nœuds et 6 000 liens reste sous la seconde à la première ouverture
et à la réouverture. Après une panne de téléchargement simulée, la fiche
et le graphe s'ouvrent au clavier sans seconde requête pour la liste.
