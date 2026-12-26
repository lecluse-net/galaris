# Visibilité du graphe mémoire pendant le zoom

## Demande du 26 décembre 2026

« Pour les graphes mémoire, comment sont décidés ce qui est visible ou pas ? lorsque je zoome, ce ne sont jamais les mêmes éléments qui sont affichés, c'est très étrange, et j'ai un niveau de zoom intermédiaire où je ne vois plus aucun lien, puis ça revient en zoomant plus, etc. Tu peux regarder pourquoi ça fait ça sur les graphes mémoire ? »

## Explication

Les compteurs incluent les éléments chargés qui passent les filtres. Certaines
branches aux relations communes sont repliées. Dans les zones denses, le rendu
regroupe aussi les nœuds proches de même nature. Les relations à l’intérieur
d’un symbole restent chargées. Le graphe les dessine quand leurs extrémités se
séparent. Les très grandes branches montrent un échantillon stable, ajusté à la
place disponible. Les titres ont leurs propres règles de lisibilité.

Le niveau de détail dépendait du point le plus proche dans le champ. Lorsqu’il
sortait du cadre, la caméra pouvait continuer d’avancer tandis que le niveau de
détail baissait pour tout le graphe. Un groupe ouvert se refermait. Toutes ses
relations devenaient alors internes. Deux effets aggravaient les changements
brusques dans les vues denses. L’arrivée du 101ᵉ symbole individuel déclenchait
le masquage des chevauchements sur tout l’écran. Un parent dont le symbole
grossissait pouvait aussi exclure tous ses enfants visibles.

Sur un écran de 390 px en mode Épurée, le centre des quatre groupes pouvait
sortir par le haut et le bas alors que deux rangées de mémoires restaient
dans le champ. Le rendu éliminait chaque groupe à partir de son seul centre.

## Correction et reproduction

Chaque zone et chaque branche réagissent à leur propre profondeur. Une petite
marge évite un repli immédiat en cas de léger recul. Le masquage devient
progressif, favorise les symboles déjà visibles et préserve un enfant réel
lorsque le symbole d’un parent visible masquerait toute sa grande branche.
Si le centre d’un groupe sort du cadre, le graphe place le symbole au centre
de ses membres encore dans le champ. Il conserve les positions enregistrées
et privilégie au clavier les nœuds dont le centre reste dans le cadre.
Les liens conservent leur sens, leur type et leur statut de suggestion.

Reproduction sous Chromium avec des données synthétiques, à caméra et filtres
identiques avant et après. Les nombres sont ceux des liens dessinés.

| Parcours | Avant | Après |
| --- | --- | --- |
| 36 mémoires reliées en cycle, six clics successifs sur le bouton de zoom | 6 → 6 → 0 → 6 → 6 → 6 | 6 → 6 → 6 → 6 → 6 → 36 |
| Même cycle à 390 px en mode Épurée, depuis une position rapprochée puis deux clics | 6 → 0 → 0 | 6 → 6 → 6 |
| 1 600 sous-répertoires, position initiale puis six clics à 1 440 px | 3 → 4 → 3 → 0 → 0 → 0 → 4 | 3 → 4 → 4 → 4 → 4 → 4 → 4 |

Le premier cas utilise une grille de 6 × 6, un pas de 22 et une profondeur de
850. Un sujet indépendant au premier plan quitte le champ. Les 36 relations
restent chargées pendant tout le trajet. Le parcours des répertoires conserve
aussi des liens sur un écran de 390 px. Les tests couvrent la sortie d’un sujet
devant une branche de 36 feuilles et la séparation de deux parents regroupés.
Le nombre total de liens dessinés peut encore baisser quand la caméra dépasse
des nœuds, que les deux extrémités sortent du cadre ou que les filtres changent.

## Stabilité et coût du rendu

Sur un graphe synthétique de 10 000 nœuds et 20 000 relations, le même parcours
de 48 mouvements de molette vers l’avant puis 48 vers l’arrière a été répété
trois fois par version dans Chromium. Les identifiants comparés entre deux
images incluent les symboles de groupe. Avant la correction, quatre transitions
remplaçaient tous les symboles à l’écran. Après correction, chaque transition
conserve une partie des symboles précédents. Le pic d’apparitions simultanées
passe de 358 à 112, hors première image.

Les groupes évoluent par changements plus petits et plus fréquents. Sur ces
trois essais, la médiane des temps moyens dans la fonction de rendu passe de
4,9 à 6,5 ms par image. La médiane des intervalles moyens entre images passe
de 33 à 37 ms. Ces mesures dépendent de la charge de la machine et ne prédisent
pas les performances sur d’autres graphes.
