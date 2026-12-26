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

## Suivi du 26 décembre — premier cran depuis la vue d’ensemble

« pour les graphes mémoire, faut-il recalculer toutes les positions ? suite à la modif commitée il y a 15 minutes environ ? »

« alors la modif ne fonctionne pas! on devrait voir toujours plus détails, or au plus loin, on voit des liens qui disparaissent lorsqu'on commence à zoomer, ce qui n'a pas de sens »

Le parcours précédent commençait avec une caméra restaurée et relevait le nombre
de liens après le premier clic. Depuis la vue d’ensemble, deux nœuds à des
profondeurs différentes peuvent se rapprocher à l’écran quand la caméra avance.
Le filtre de chevauchement pouvait alors masquer l’un des deux et son lien.
À l’ouverture d’un groupe, la priorité accordée à son ancien symbole ne
bénéficiait à aucun des membres qui portaient les relations visibles.

Pendant le zoom avant, les symboles encore dans le cadre gardent leur place
dans la sélection avant l’ajout de nouveaux détails. Pour chaque trait entre
groupes qui se séparent, le rendu suit une relation réelle en privilégiant
deux extrémités dans le cadre. L’espacement s’applique aux projections écran.
Les positions enregistrées restent valables.

Dans Chromium à 1 440 px, deux nœuds reliés traversent le même secteur de
l’écran entre deux rangées de nœuds sans relation. De la vue ajustée aux trois
premiers clics, le lien passait de 1 à 0, 0 puis 1. Il reste visible aux quatre
étapes, y compris si l’une de ses extrémités se détache d’un groupe au premier
clic. Ces deux cas sont couverts dans `front/browser-tests/memory-3d.spec.mjs`.

L’ouverture d’une branche redécoupe aussi les groupes de sa couche. Dans un
premier cas, huit nouveaux souvenirs portaient le total de 16 à 24. Le rendu
les regroupait alors en un seul symbole et les trois liens d’un triangle
disparaissaient. Au troisième clic, les trois liens restent et les huit
nouveaux apparaissent. Dans un second cas, les huit arrivants déplaçaient
la limite entre deux groupes. Leur lien était remplacé par le lien de la
nouvelle branche. Le zoom conserve désormais les deux groupes distincts et
les deux traits coexistent. Les deux parcours ont un test de régression.

Sur un autre graphe synthétique de 400 souvenirs et 800 relations, le premier
cran de molette retirait 11 traits et en ajoutait 3 sans aucune sortie du cadre.
Les quatre premiers relevés passent de 107 → 99 → 96 → 102 à
107 → 107 → 115 → 122. Le total seul ne permet pas de détecter les remplacements.

Sur six graphes synthétiques de 240 à 10 000 nœuds, le diagnostic a comparé
les relations de chaque trait avant et après chacun des douze crans de
molette. Aucun trait n’a disparu tant qu’au moins une de ses relations avait
encore ses deux extrémités dans le cadre. Le nombre de traits peut baisser
quand des nœuds quittent le champ, notamment sur les grandes branches dont
seuls certains voisins hors champ sont signalés en bordure.
