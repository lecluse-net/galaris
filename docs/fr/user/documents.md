<p align="right"><strong>Français</strong> · <a href="../../en/user/documents.md">English</a></p>

# Organiser la bibliothèque documentaire

Ouvrez **Connaissances → Documents** (`/documents`) pour créer et classer les documents
**Texte** (HTML enrichi) et **Données** ([JSON](datasets.md)). Les [processus](internal-processes.md)
conservent leur bibliothèque métier. Le classement est personnel et ne change pas
l'organisation des autres lecteurs. Un répertoire peut accorder automatiquement des droits
supplémentaires sur vos documents et exposer sa collection aux destinataires autorisés.

<a id="find-deliverable"></a>
## Retrouver un document produit par un agent

Vous cherchez le document annoncé dans une discussion ou dans le bilan d’un travail ?

1. Ouvrez d’abord son lien dans la réponse de l’agent ou dans le résultat du travail. Le document s’ouvre avec les droits de votre compte.
2. Si vous n’avez que son titre, ouvrez **Connaissances → Documents**. Recherchez-le dans la liste. Vérifiez le filtre **Propriétaire** : un document créé par l’agent peut lui appartenir. Un document sans classement apparaît dans la liste des non classés.
3. Si l’agent a créé un document privé, demandez-lui de vous le partager en lecture, ou en modification pour le corriger ensemble. Une fois le partage confirmé, reprenez le même lien. [Choisir les droits de partage](rich-content.md#share-document)

Pour contrôler une modification ultérieure, ouvrez l’historique du document. Restaurer une ancienne version crée une nouvelle révision. [Enregistrement et historique](rich-content.md#document-history)

## Créer et retrouver

Dans la bibliothèque **Documents**, chaque dossier propose une icône **Nouveau document**
parmi ses actions. Renseignez le titre et le propriétaire : le document est automatiquement
classé dans ce dossier, qui se déplie, puis s’ouvre dans l’éditeur. Le bouton de création
général conserve les nouveaux documents parmi les non classés, hors de l'arborescence.
La racine contient uniquement les documents que vous y placez explicitement. Utilisez
**Créer un document à la racine** au pied de l'arborescence ou déposez-y un document depuis
la liste ou un dossier. Pour retirer ce classement, déposez le document dans la zone de
la liste des non classés. Le choix est personnel, conservé après rechargement et indépendant
des filtres de la liste ; les autres documents sans dossier restent non classés.

Dans les filtres de la bibliothèque, le champ unique **Propriétaire** remplace le choix
séparé du type et du nom. Il affiche **Moi**, les utilisateurs, puis les agents ; la recherche
et la pagination par type permettent d’atteindre les grandes listes. Effacer ce champ
rétablit tous les propriétaires ; les autres filtres restent applicables.

Pour changer le titre avec un agent, demandez-lui de renommer le document. Il utilise
`file_info`, puis `file_rename` avec la version des métadonnées. Le titre de bibliothèque
change sans modifier l'URI `document://`, le corps, son historique, les pièces jointes
ni le partage. Modifier un titre dans le texte ou le libellé d'un lien est une autre action.
La description d'un objectif est un champ HTML du Goal. Son suivi reste un document, créé
non classé : il figure dans la liste et pas dans l'arborescence, même à la racine.
Chaque utilisateur peut ensuite le classer librement. Aucun dossier Objectifs n'est imposé.
Avec le droit de modification, vous pouvez aussi joindre les justificatifs à ce suivi,
ou demander à l'agent de les y archiver. Le titre, le propriétaire et le rattachement à
l'objectif restent pilotés par celui-ci ; ajouter une pièce ne modifie pas le corps du suivi.

### Contenu et droits du document

Les documents et leurs résumés partagés sont indépendants des souvenirs personnels
des agents. Partager un document ne partage aucun souvenir ; supprimer une référence
dans le graphe mémoire ne supprime pas le document. Les souvenirs concernant un
document restent privés à l'agent qui les a acquis.
L'analyse d'une pièce jointe conserve les droits de son document source, même si
la référence de ce document est absente du graphe mémoire. Sa lecture ne permet
pas de modifier le document et cesse lorsque l'accès à la source est révoqué.

Le contenu d'un document utilise le même éditeur complet dans la bibliothèque,
Discussion, les fenêtres d'aperçu et le suivi des objectifs, avec son adaptation mobile.
Les champs de texte riche — souvenirs, profils d'agents, description d'objectif et résumé —
utilisent une barre simple : mise en forme courante, titres, listes, alignements, code en ligne
et en bloc, cases à cocher, tableaux, séparateurs et liens Galaris.

Ses groupes tiennent sur une rangée chacun et passent à la ligne selon la place disponible,
sans défilement horizontal. Le plein écran, les pièces jointes et l'insertion d'équations
restent réservés au mode complet ;
les contenus déjà enregistrés restent conservés.

Les documents Texte et les nœuds enrichis des cartes mentales affichent les graphiques
dans le contenu. Vous ou un agent pouvez les créer et reprendre leurs données dans l’éditeur.

## Importer un fichier

Glissez un ou plusieurs fichiers depuis votre ordinateur sur un dossier de l’arborescence,
sur un document pour créer des sous-documents, ou sur la zone de création à la racine.
Le dépôt ouvre la modale **Importer des documents**. Sa zone de téléversement permet
d’ajouter d’autres fichiers. Le tableau indique le format, s’il est importable et son état.
**Importer** traite les fichiers l’un après l’autre et nomme celui en cours.
Chaque fichier devient un document personnel, nommé d’après le fichier et classé à
l’endroit du dépôt. La fenêtre peut être fermée puis rouverte pendant le traitement ;
chaque fichier importé avec succès disparaît de la liste, tandis que les fichiers en attente,
incompatibles ou en erreur restent visibles. Ajouter plusieurs fois le même fichier n’ajoute
qu’une ligne à la liste. Après les imports, fermer la fenêtre ouvre
le dernier document créé. Un échec de classement est signalé ; le document créé reste
accessible et peut être déplacé ensuite.

Dans le menu **Nouveau document**, choisissez **Nouveau document depuis…**, puis
ajoutez les fichiers à la modale puis cliquez sur **Importer**. **Fichiers Galaris**
permet aussi d’ajouter des sources depuis les espaces de fichiers accessibles aux agents.
**Fichiers locaux de l’ordinateur client** ouvre la sélection de fichiers de votre ordinateur.
**Vider la liste** retire tous les fichiers encore présents avant un nouvel import.
L’action **Nouveau document depuis…** est également disponible dans les menus **…**
et au clic droit de chaque dossier et document de l’arborescence. Le document importé
est créé dans le dossier choisi ou comme sous-document du document choisi.
Les fichiers JSON deviennent des documents **Données** ; les pages HTML (`.html`,
`.htm`), fichiers Markdown (`.md`, `.markdown`) et textes bruts (`.txt`) deviennent
des documents **Texte**. Ces formats textuels doivent être en UTF-8. Les fichiers HTML
sont nettoyés avant validation : scripts, gestionnaires d’événements et intégrations actives
sont retirés, en conservant le texte, la structure et les styles compatibles.
Les PDF, fichiers
Word, Excel, PowerPoint, OpenDocument, RTF, EPUB et images prises en charge deviennent
aussi des documents **Texte**. Word/OpenDocument et les formats compatibles sont convertis
en HTML nettoyé avec leurs images et tableaux. Pour les PDF et les autres conversions,
le document contient le texte modifiable et les illustrations découpées, sans ajouter une
image de chaque page reprenant le même texte. Les scans utilisent l’OCR disponible pour
séparer le texte et les illustrations détectées. Ce découpage peut être incomplet sur des
mises en page complexes ; le fichier original joint reste la référence. Aucun lien vers le fichier original,
titre de page ou texte d’accompagnement n’est ajouté au contenu. Les données techniques
de l’extraction des tableurs ne sont pas insérées dans le corps. L’import n’a pas de
plafond spécifique de 2 Mo ; le quota de ressources configuré pour l’application
s’applique comme pour les autres fichiers.

Vous pouvez aussi sélectionner un document **Texte** ou **Données** existant dans
ce même sélecteur, y compris un document personnel. Le nouveau document conserve
son type et une copie de son contenu. Les images et pièces jointes des documents
Texte sont copiées avec de nouvelles identités ; les droits et l’historique de
l’original ne sont pas repris.

L’import crée une copie indépendante. Les fichiers convertis conservent aussi une copie
du fichier original en pièce jointe et des images propres au nouveau document. Les images
affichées dans le corps restent conservées pour ce rendu, sans apparaître en double dans
la liste des pièces jointes. Les
modifications ou la suppression du fichier source n’affectent pas le document importé.
Un format non convertible est indiqué « Pièce jointe uniquement » dans le tableau.
**Importer** crée alors un document **Texte** vide avec le fichier original en pièce jointe.
Un contenu invalide dans un format pris en charge ou un refus d’accès empêche la création
du document et reste signalé comme un échec.

Pour un ZIP, la liste **Mode d’import du ZIP** propose **Importer comme fichier**,
**Dans le répertoire courant** ou **Dans un sous-répertoire dédié**. Le sous-répertoire
nommé d’après l’archive est sélectionné par défaut. Les deux modes d’extraction recréent
les sous-dossiers, y compris les dossiers vides, et importent chaque fichier avec son contenu
ou sa pièce jointe selon son format. Depuis un document, le répertoire courant correspond
à son répertoire connu, sinon à la racine. **Importer comme fichier** conserve le ZIP
en pièce jointe d’un document vide.
Le suivi indique le chemin du fichier en cours. Après une erreur, les fichiers réussis ne
sont pas réimportés et les dossiers déjà créés sont réutilisés. Les ZIP contenus dans un ZIP
ne sont pas décompressés automatiquement. Le quota de ressources s’applique aussi au volume
décompressé ; une archive accepte au maximum 2 000 entrées et 32 niveaux de répertoires.

## Choisir le format de document

Les noms affichés sont **Format Texte**, **Format Data** et **Carte mentale**.

Chaque icône **Nouveau document** ouvre le menu des formats sous l’icône cliquée, avant toute création. Choisissez **Format Texte**,
**Format Data** ou **Carte mentale**, puis le titre et le propriétaire. Les menus contextuels des documents et
des dossiers proposent aussi ces créations, dans le classement courant. Fermer le
menu ou la fenêtre de création ne crée aucun document.

Le filtre **Format de document** permet de sélectionner un format
et se combine avec la recherche et les autres filtres avant
pagination. Les formats ont des icônes distinctes, un éditeur et un aperçu adaptés.
Titre, propriétaire, partage, sujet, mots-clés, résumé et historique suivent les mêmes règles.
L'éditeur du Format Data conserve un brouillon JSON invalide sans l'enregistrer ni quitter le document.

Le bouton **Télécharger la source** récupère la version enregistrée, y compris lorsque
le lecteur d'un format est indisponible. Les documents existants et leurs droits sont
conservés. Les formats autres que Texte disposent aussi d'une commande d'export PDF dans
l'enveloppe commune ; un rendu de repli ne promet pas la mise en page d'un lecteur spécialisé.
Si vous utilisez le retour du navigateur pour fermer sa fenêtre, une confirmation permet
de conserver le brouillon ou de l'abandonner. L'abandon restaure le dernier contenu enregistré.


## Cartes mentales

Dans **Nouveau document**, choisissez **Carte mentale**. Sélectionnez un nœud, puis
appuyez sur **Entrée** ou cliquez de nouveau sur son titre pour le modifier sur place.
À l’ouverture de l’édition, le curseur se place à la fin du texte. La barre d’outils
donne accès à la note, au lien, au changement de parent et à l’ordre des nœuds.
Sur ordinateur, faites glisser un nœud ou une sélection. Visez le haut ou le bas du nœud
cible pour placer les nœuds avant ou après lui, ou son centre pour les placer parmi ses enfants.
Les nœuds gardent leur ordre et leurs descendants. Un déplacement se défait en une seule fois.
Les boutons **+** et **−** des nœuds déplient et replient leurs descendants. Le repli
agit sur l’affichage. La disposition et l’enregistrement suivent les modifications de contenu.

Quand un nœud a le focus, utilisez les flèches pour naviguer, **Tab** ou **Inser**
pour ajouter un enfant et **Maj+Entrée** pour ajouter un nœud frère. **Espace**
replie ou déplie un nœud sans case à cocher. Depuis le titre, **Alt+flèches** sélectionne un autre nœud.
**Ctrl/Cmd+↑/↓** déplace les nœuds parmi ceux qui ont le même parent. Dans la disposition
de la carte, **Ctrl/Cmd+←** remonte d’un niveau juste après le parent et **Ctrl/Cmd+→**
place la sélection sous le nœud frère précédent. Ces raccourcis fonctionnent aussi dans le champ de valeur.
**F2** ouvre le sélecteur d’icône, **F3** ajoute ou retire la case à cocher, **F4** ajoute ou
retire le champ de valeur et **F6** édite la note. Hors édition, **Ctrl+K** ou le bouton **Lien**
ajoute un lien dans un nouvel enfant après validation.
**Suppr** ouvre la confirmation de suppression du nœud. Depuis un champ de valeur ou un titre
en cours de saisie, utilisez **Alt+Suppr**. Dans la confirmation, **Entrée** valide l’action
et **Échap** ferme la modale.
Pendant l’édition du titre, de la note ou du lien, **Entrée** valide et **Échap** annule. **Maj+Entrée** insère un
saut de ligne dans une note. Depuis un nœud, **Échap**, puis **Tab**, quitte la carte.
Le bouton **Aide clavier** dans **Affichage** et **Alt+0** ouvrent la liste des raccourcis de la carte.

Pour relier deux nœuds de la carte, sélectionnez-les tous les deux avec **Ctrl/Cmd+clic** ou
avec les raccourcis de sélection, puis ouvrez **Liens entre nœuds** et saisissez un libellé,
par exemple « dépend de ». La flèche pointe vers le dernier nœud sélectionné. Le lien apparaît
en pointillés lorsque les deux nœuds sont visibles. Cliquez sur le trait ou son libellé
pour renommer ou supprimer le lien. Hors saisie, **→** suit le lien dans les deux sens et
**Alt+→** va au premier enfant. **Alt+J** permet aussi de naviguer vers l’autre extrémité,
même pendant la saisie. Ces raccourcis déplient les parents du nœud au besoin. Avec un
seul lien, le saut est immédiat. Avec plusieurs liens, le premier est mis en surbrillance.
Utilisez **↑/↓** pour en choisir un autre, **→** pour le suivre ou **Échap** pour revenir au nœud.
Le format Galaris conserve les liens. Les exports statiques les indiquent en texte.

Dans **Nœud**, choisissez **Ajouter une case à cocher**. Cliquez sur la case ou appuyez
sur **Espace** sur le nœud hors édition pour la cocher ou la décocher. En édition,
**Espace** insère un espace. Le document enregistre l’état de la case. Un nouveau nœud frère
créé juste après un nœud avec une case reçoit une case vide, même si la première est cochée.
Les nouveaux enfants et les nœuds frères d’un nœud sans case commencent sans case.

Utilisez **Maj+flèches** ou **Maj+clic** pour sélectionner une plage de nœuds visibles.
**Ctrl+clic** (**Cmd+clic** sur Mac) sur le nœud l’ajoute à la sélection ou l’en retire.
Sur un lien, **Ctrl/Cmd+clic** ouvre la référence. La sélection de texte est réservée aux champs en cours d’édition.
La barre d’outils permet de déplacer, couper, copier ou supprimer les nœuds sélectionnés,
ou d’ajouter et de retirer leurs cases à cocher. Dans la même carte, sélectionnez le nœud
de destination puis collez pour ajouter les nœuds sous ce nœud. Les nœuds coupés et leurs
enfants apparaissent en transparence jusqu’au collage. **Échap**, **Annuler la coupe** ou
**Ctrl/Cmd+Z** annule la coupe en attente et laisse les nœuds en place. Une copie crée des
nœuds distincts. Le déplacement, la copie et la suppression
s’appliquent aussi à tous les descendants des nœuds sélectionnés.
Dans **Édition**, **Copier les valeurs sélectionnées** copie les valeurs renseignées, une par ligne.
**Copier les titres et les valeurs en deux colonnes** les prépare pour un collage dans un tableur.

Hors édition, coller du texte crée un enfant par ligne sous le nœud actif, y compris pour
les lignes vides. Une ligne qui contient une URL seule devient un enfant avec un lien cliquable.
En cours d’édition, le collage reste dans le champ ou le contenu riche en cours.

Glissez des documents depuis l’arborescence ou une liste de la bibliothèque pour les référencer
sous un nœud. Sur ordinateur, la liste détaillée reste à côté de la carte ouverte en édition.
Déposez un fichier local ou une image web compatible pour l’ajouter aux pièces jointes de la carte,
puis l’insérer sous le nœud cible. Déposer un lien web ajoute une référence cliquable.

Le groupe **Édition** réunit aussi **Couper**, **Copier** et **Coller**. Les groupes
de la barre d’outils sont centrés sur chaque ligne et passent à la suivante quand la place manque.
Dans **Édition**, **Tout sélectionner** (**Ctrl/Cmd+A**) inclut les nœuds repliés.
**Annuler la modification** (**Ctrl/Cmd+Z**) et **Rétablir** (**Ctrl/Cmd+Maj+Z**) couvrent
les opérations sur la carte pendant l’ouverture du document, y compris les déplacements,
les suppressions et les changements de cases. Pendant la saisie dans un nœud riche,
les raccourcis agissent sur le texte du nœud.

**Rechercher** (**Ctrl/Cmd+F**) parcourt les titres, les valeurs, les notes et le texte riche, y
compris dans les nœuds repliés. **Suivant** révèle le nœud trouvé et sélectionne le texte
correspondant dans le champ si le résultat est une valeur. **Remplacer**
modifie une occurrence et **Tout remplacer** forme une modification annulable.
La mise en forme et les adresses des liens sont conservées.

Pour parcourir la carte, glissez le fond avec la souris ou un doigt, utilisez les
barres de défilement ou faites défiler avec la molette. Le défilement vertical entraîne
l’en-tête et les pièces jointes comme dans un document Texte. La barre de défilement
horizontale reste visible en bas de la carte. Zoomez avec **Ctrl + molette**,
un pincement ou les boutons de zoom. **Toute la carte**
ajuste la vue, et le bouton du pourcentage revient à 100 %. Ces gestes ne créent
pas de révision.
Dans **Affichage**, **Passer en plein écran** agrandit la carte et conserve ses outils
et les boutons de navigation documentaire. Les autres formats de document suivent le
même principe. **Quitter le plein écran** ou **Échap** revient à l’affichage normal.

Dans **Apparence**, **Thèmes de la carte** ouvre quatre palettes de nœuds. **Solaire**, **Océan**,
**Forêt** et **Monochrome** suivent le mode clair ou sombre de Galaris. Choisissez
une palette pour l’essayer. **Couleur de fond** ouvre le sélecteur Quasar. Choisissez
directement une couleur dans le spectre ou saisissez son code hexadécimal. Le choix
est indépendant du thème des nœuds et garde la même teinte en clair et en sombre.
**Fond par défaut** rétablit le fond de l’application. **Appliquer** enregistre le
réglage avec la carte et **Annuler** rétablit la dernière valeur enregistrée.

Dans **Export**, **Exporter en image PNG** télécharge le diagramme entier avec son
thème et son fond. **Imprimer** ouvre la boîte de dialogue du navigateur avec le
diagramme ajusté sur une page A4 en paysage. Les deux commandes incluent les nœuds
repliés, leurs notes, leurs cases et les images accessibles. Les références à des
objets interactifs reprennent le titre et le texte de la référence. Les commandes
préservent la sélection, le zoom et le repli dans l’éditeur.
**Exporter le document et ses pièces jointes (ZIP)** inclut le diagramme HTML autonome
et les fichiers du document. Sur mobile, **Partager** prépare le PDF et propose le
menu du système, ou l’enregistrement du fichier si le partage de PDF est indisponible.

Choisissez **Ajouter du contenu riche** ou pressez **Alt+Entrée** pour éditer un
paragraphe directement dans le nœud. Le titre existant devient le premier paragraphe.
Le nœud affiche son contenu directement et **Entrée** y ouvre l’éditeur.
Dans le contenu riche du nœud, **Insertion → Insérer un graphique** ouvre le choix
du type de graphique et la saisie des valeurs. Sur mobile, ouvrez **Autres outils**.
Pour mettre à jour les valeurs, ouvrez l’éditeur du nœud, sélectionnez le graphique
puis choisissez **Modifier le graphique**. Le graphique reste visible à la réouverture,
à l’impression et dans le PDF partagé.
La barre d’outils s’adapte à la sélection et
propose alors la mise en forme, les listes et les tableaux. **Insérer un fichier**
et **Galaris** créent un enfant par ressource sous le nœud sélectionné.
Pendant l’édition du contenu riche, ces commandes insèrent la ressource à la sélection du texte.
Un clic sur une image, un lien ou une carte affiche ses actions à la suite des groupes de la barre d’outils.
Les commandes d’insertion d’un paragraphe avant ou après un bloc sont disponibles pendant l’édition d’un nœud enrichi.
Choisissez **Ouvrir** pour accéder à la ressource. **Insérer ou modifier un lien** ajoute une URL au nœud. Dans son contenu
riche, collez une URL, puis sélectionnez-la et choisissez **Afficher une carte**.
Un nœud qui contient uniquement un lien utilise le cadre et l’espacement d’un nœud texte, y compris pendant la saisie.
**Galaris** insère aussi une pièce jointe d’un autre document ou un autre objet Galaris.
Les images sont affichées depuis leur source selon les droits du lecteur.
Les actions **Afficher une carte** et **Afficher l’URL** permettent de changer
la présentation des objets compatibles. **Icône du nœud** ouvre le
même sélecteur d’icônes et d’émojis que les dossiers.

**Nouveau document depuis…** accepte Freeplane et FreeMind (`.mm`), OPML (`.opml`),
XMind récent (`.xmind` avec `content.json`) et le format Galaris (`.mindmap`).
Le menu **Télécharger la source** propose les mêmes formats. Les échanges conservent
l’arborescence, les titres, les notes en texte et les liens portables. Les styles,
images, pièces jointes et fonctionnalités propres aux applications sources restent
dans le fichier d’origine. Le PDF partagé présente le texte, la hiérarchie et les
graphiques des nœuds.

### Travailler sur une carte avec un agent

Dans le Chat, demandez à l’agent de créer une carte, de lire ses nœuds ou de les
modifier. Il peut aussi choisir ce format pour un résultat qui se prête à une
arborescence, comme un plan par chantier. Les fonctions et les droits de l’agent
déterminent les actions possibles. Les outils de carte sont dans **Partage de fichiers**.
Une approbation peut être nécessaire pour écrire.
Vous pouvez lui demander d’insérer un graphique modifiable dans un nœud en lui donnant
les valeurs ou leur source.

Si vous écrivez avec la carte ouverte à côté du Chat, le contexte peut indiquer à
l’agent quel document vous consultez. La sélection de nœuds reste dans l’interface.
Pour désigner un nœud, donnez son titre et, si nécessaire, le nom de son parent,
par exemple « Sous Architecture → Stockage, ajoute un nœud Sauvegardes ».
Vous pouvez demander plusieurs branches à la fois en indiquant leur parent. L’agent
peut les ajouter dans une seule révision.

## Résumé courant et mots-clés

La petite icône **Voir le résumé**, près du titre et du sujet dans l'éditeur, affiche le résumé
courant à la place de la zone d'édition, comme l'historique. Cette vue ne montre pas les mots-clés.
Le contenu est rechargé à chaque ouverture ; une erreur de chargement permet de réessayer.
Avec les droits d'édition, modifiez le résumé puis cliquez sur **Enregistrer le résumé**.
**Revenir au document** enregistre aussi les modifications avant de retrouver le contenu.
En cas d'erreur ou de conflit, le brouillon reste affiché pour éviter de perdre la saisie.
**Régénérer le résumé** demande confirmation puis remplace le résumé, y compris les modifications manuelles,
à partir du document enregistré et du modèle Dream configuré, même pour un document court.
Cette action conserve le contenu, ses versions et les mots-clés. Sans droits d'édition, le résumé
reste en lecture seule.

Chaque document possède un résumé partagé et des mots-clés courants, sans historique propre.
Seul le contenu du document conserve ses versions ; restaurer un ancien contenu ne remplace
ni le résumé ni les mots-clés actuels. La fiche documentaire dans Mémoire montre toujours
le résumé courant et ne propose plus son ancien historique.

La sauvegarde du travail reste immédiate. Pour les contenus stockés en texte, une nouvelle
version entre dans l'historique après **cinq minutes sans autre modification du contenu**.
Les sauvegardes rapprochées sont regroupées et le délai survit aux redémarrages. L'état initial
reste conservé ; revenir à la dernière version conservée ne crée pas de doublon. Le numéro
technique de version continue de protéger chaque sauvegarde concurrente : les numéros des
versions présentes dans l'historique peuvent donc avoir des intervalles. Les formats stockés
en fichier, comme le sample Dessin, inscrivent chaque sauvegarde modifiée dans l'historique.

Au repos, Dream peut générer une courte description de la nature et de l'utilité du document,
avec des termes de recherche. Par défaut, il intervient au-delà de **1 000 caractères de texte
utile**. Une entrée Dream pour actualiser un résumé automatique n'est créée qu'après
**cinq minutes sans modification du contenu** et **au moins 100 caractères modifiés**
depuis sa dernière génération : les petites modifications se cumulent. La mise en forme HTML
seule ne compte pas. Un résumé saisi manuellement est préservé. Les deux seuils sont réglables
dans les paramètres Dream et s'appliquent aussi aux jeux de données.

## Choisir l’affichage d’une référence

Dans un document Texte ou le contenu d’un nœud de carte mentale, sélectionnez la référence pour afficher sa barre contextuelle. Choisissez **Lien** pour le titre cliquable, **Carte** pour l’aperçu ou **Intégré** pour le contenu complet. Les boutons disponibles dépendent de l’objet. Un agent propose Lien et Carte. Un processus natif propose aussi Intégré pour parcourir son diagramme. Les images s’insèrent en Intégré et une adresse Web collée dans le texte reste un lien.

Dans une carte mentale, le clic conserve l’aperçu à l’écran. Un document ou un processus intégré seul prend la bordure du nœud. À la sélection, la bordure change de couleur et double d’épaisseur. Les images restent sans bordure. Pour redimensionner une image, cliquez dessus puis faites glisser la poignée.

Dans **Intégré → Apparence**, vous pouvez activer une bordure, choisir sa couleur et activer l’ombre séparément. Le réglage s’enregistre avec la référence sélectionnée. Un document Texte peut intégrer une carte mentale et une carte mentale peut intégrer un document Texte. Chaque lecteur consulte les ressources auxquelles il a accès.

Un document Texte intégré s’affiche dans un cadre arrondi avec défilement interne. Pour un document ou un processus intégré, tirez la poignée en bas à droite pour ajuster la largeur et la hauteur. Au clavier, donnez le focus à la poignée et utilisez les flèches. La taille est enregistrée pour cette occurrence dans le document hôte et retrouvée à la réouverture. Un processus intégré conserve le zoom et le défilement de son diagramme.

## Éditer le texte riche d’un nœud

Sélectionnez un nœud de carte mentale et choisissez **Ajouter du contenu riche** ou
**Éditer le contenu du nœud**. Le raccourci **Alt+Entrée** ouvre aussi l’éditeur.
La barre devient celle de l’édition du contenu. Elle
propose les styles, les listes, les tableaux, les équations et les insertions dans
le nœud. Sur mobile, ouvrez **Autres outils** pour les commandes supplémentaires.
Utilisez **Échap** ou **Retour à la carte** pour retrouver les outils de branches et de zoom.

Avec un nœud sélectionné, tapez une lettre, un chiffre ou un signe pour ouvrir
l’éditeur et l’ajouter à la fin du titre ou du contenu riche.

## Insérer une carte Contact

Pour insérer une fiche Contact dans le contenu, utilisez **Lien Galaris**, puis
**Ressources Galaris → Contacts** dans l’explorateur. Sélectionnez le contact et validez.
La carte affiche ses coordonnées selon les droits de chaque lecteur et ouvre sa modale
au clic. Un lien Contact existant peut devenir une carte via **Afficher la carte** dans
sa barre contextuelle ; **Afficher l’URL** rétablit le lien. Le partage du document ne donne
aucun accès supplémentaire au carnet de l’agent. Voir aussi [Fichiers](files.md).

## Rédiger avec un agent

L'icône **Conversation**, dans l'en-tête de la bibliothèque à côté du bouton d'affichage de celle-ci,
affiche un panneau à droite du document sur ordinateur. Faites glisser la poignée entre
le document et le chat pour ajuster leurs largeurs, comme entre la bibliothèque et le
document. Au clavier, placez le focus sur la poignée. Utilisez les flèches dans l’axe du
redimensionnement. Les touches **Début** et **Fin** atteignent les deux limites.
Recherchez une conversation existante ou utilisez **Nouvelle conversation avec un agent**.
Les deux sélecteurs ne proposent que les agents ayant accès au document, en lecture ou en
modification, selon leurs droits personnels, d'équipe ou globaux. La création conserve aussi
les droits de dialogue habituels. Ce choix ne partage pas le document avec un nouvel agent.
Le sélecteur affiche l'avatar de chaque agent et propose une pagination pour les longues
listes : 50 conversations par défaut, avec un choix de 10, 20, 50, 100 ou 500 par page.
Changer de page ou rechercher une conversation conserve l'échange ouvert et son brouillon.
La dernière conversation choisie ou créée est mémorisée pour chaque document et chaque
utilisateur. Le panneau reste toujours fermé au chargement et lors d'un changement de
document : aucune conversation n'est chargée avant un clic sur l'icône **Conversation**.
Ce clic retrouve la dernière conversation mémorisée pour ce document si vous y avez
toujours accès et si son agent peut encore lire le document ; sinon, le panneau s'ouvre vide.
Vous pouvez le masquer avec son bouton
de fermeture. Cette préférence ne modifie ni le
contenu du document ni ses droits.
Les échanges restent des conversations accessibles dans **Discussion**. Documents
privilégie la rédaction autour du contenu ouvert ; Discussion privilégie les échanges
et le suivi des activités.

Avant un envoi, les modifications du document sont sauvegardées. Le document ouvert est
indiqué à l'agent sans modifier ses droits d'accès. Si la sauvegarde échoue, le message
reste dans le champ de saisie. Masquer le panneau sur ordinateur conserve la conversation
et le message en cours. Sur mobile, l'icône ouvre une fenêtre de conversation.
L'accès, la création et l'envoi respectent les mêmes privilèges que Discussion.
Si vous avez le privilège d’édition des documents, vous pouvez demander à l’agent de
modifier le document ouvert ou d’écrire dans des fichiers directement depuis ce bandeau.
Les droits du document, ceux du fournisseur de fichiers et les approbations de l’agent
s’appliquent à chaque opération.
Une conversation affichée ne produit ni notification sonore, ni toast, ni notification
système pour ses nouveaux messages. Les messages effectivement visibles sont marqués lus.
Masquer le panneau ou l'onglet rétablit les notifications des nouveaux messages non consultés.

Sélectionnez un passage à la souris ou au clavier, puis écrivez votre demande dans le chat.
La sélection est mémorisée avant la perte de focus, même si son surlignage disparaît.
Chaque envoi transmet le texte sélectionné, ses positions de début et de fin et le dernier
curseur, avec l'UUID et la révision sauvegardée du document. Ce fonctionnement est commun
à Documents et au document ouvert dans Discussion. Les positions se rapportent au texte
affiché, pas au HTML. Les extraits longs sont tronqués ; changer de document ou remplacer
son contenu invalide les anciennes positions. Ce contexte reste dans les métadonnées du
message : il ne crée pas de révision documentaire et ne modifie aucun droit d'accès.

Quand vous envoyez un message avec une version chargée dans l'historique, l'agent reçoit le
numéro de cette version. Dans Dessin, le dernier point utilisé au clavier ou au pointeur
est exprimé dans les pixels du dessin sauvegardé. Avec le droit de lecture, l'agent peut
lister les révisions, lire une version précise et comparer deux dessins dans une zone.

Dans l'éditeur, **Plan du document** ouvre à gauche une liste des titres, avec un retrait
selon leur niveau. Tous les titres restent visibles. Le panneau reprend le fond et la
bordure du document. Cliquer sur
un titre rejoint sa section ; le plan suit les modifications des titres et peut être masqué.
L'icône de bibliothèque permet aussi de masquer les dossiers sur ordinateur.

Dans la barre d’outils, **Texte** regroupe les **Caractères spéciaux** et l’équation en ligne.
**Citation** termine la première ligne de **Paragraphe** ; sa seconde ligne regroupe
**Bloc de code** et l’équation en bloc.
**Insérer un tableau** se trouve sur la seconde ligne d’**Insertion**.

Pour ajouter un graphique à un document Texte, choisissez **Insertion → Insérer un graphique**.
Sur mobile, cette commande se trouve dans **Autres outils**. Choisissez des barres, une courbe
ou des secteurs, puis saisissez les libellés et les valeurs. Vous pouvez ajouter un titre
et vérifier le résultat dans l’aperçu avant de valider. Pour reprendre les données,
sélectionnez le graphique puis choisissez **Modifier le graphique**. Le graphique reste visible
à la réouverture, dans les versions du document, à l’impression et dans les exports.

**Équation en ligne** insère une formule au milieu du texte ; **Équation en bloc**
l’affiche sur une ligne séparée. Les deux boutons ouvrent l’éditeur visuel MathLive,
avec son clavier de symboles et un champ **Source LaTeX** synchronisé. Un clic sélectionne
la formule ; un double-clic ou **Entrée** sur la sélection ouvre son éditeur.
Sa barre contextuelle propose couper, copier, supprimer et écrire
avant ou après. Ces deux dernières actions placent le curseur à côté d’une formule en ligne
ou créent un paragraphe à côté d’un bloc. Sur mobile, les actions apparaissent dans la barre
contextuelle après sélection de la formule. **Ctrl/Cmd+Z** permet d’annuler une suppression.
**Valider** applique la formule ; **Annuler**, **Échap** ou un clic sur l’arrière-plan
conservent le contenu précédent. Les équations restent modifiables après réouverture
et sont rendues dans les vues en lecture seule, l’impression et les exports PDF/HTML.
L’éditeur et ses polices sont hébergés localement.

**Liste à cocher** transforme le paragraphe ou la liste sélectionnés en checklist. Cocher
une ligne enregistre son état dans le document, avec sa sauvegarde et ses révisions.
**Entrée** ajoute une ligne ; **Tab** et **Maj+Tab** imbriquent ou désimbriquent les lignes.
Les états restent visibles après réouverture, en lecture seule et dans les exports.
Ces listes ne nécessitent aucun jeu de données.

Sur ordinateur comme sur mobile, le groupe **Actions contextuelles** apparaît à la suite
des autres groupes dans les documents modifiables. Ses commandes suivent la sélection :
tableau et cellule, image, lien ou bloc de code. Les menus d'icônes donnent accès aux
propriétés de l'objet sélectionné. Les commandes de texte, de paragraphe et d'insertion
restent dans la barre principale, avec **Plus d'outils** pour ses commandes supplémentaires.
Les commandes contextuelles passent à la ligne quand la place manque et restent avec
la barre d’outils pendant le défilement. Elles apparaissent quand la sélection propose
des actions. Le clic droit, **Maj+F10** et l'appui long restent ceux du
navigateur : correction orthographique, dictionnaire et presse-papiers selon ses capacités.
Un clic simple sélectionne une référence à un document, y compris en lecture seule.
Utilisez **Ctrl+clic** (**Cmd+clic** sur Mac) pour ouvrir le document, ou **Ouvrir**
dans la barre contextuelle quand elle est disponible. En plein écran, la destination
et les documents parcourus avec **Document précédent** ou **Document suivant** restent
en plein écran. Pour les autres liens et cartes, le clic sélectionne en édition
et ouvre la cible en lecture seule.
Les commandes communes ne sont pas répétées. Pour modifier un lien ou une équation,
sélectionnez-le puis utilisez le bouton correspondant dans la barre d'outils.

<a id="mcp-tables"></a>
## Insérer un tableau depuis un service MCP

Dans **Discussion**, demandez à l’agent d’interroger un service MCP compatible.
Le tableau s’affiche sous sa réponse. Si le service fournit un formulaire de lecture
et que la Connexion l’autorise, ouvrez **Filtrer**, choisissez vos critères et validez.

Sur ordinateur, ouvrez un Document Texte modifiable dans le panneau de **Discussion**.
Cliquez sur **Insérer dans le document** sous le tableau. Les lignes affichées et le nom
du service sont ajoutés à la fin du document. Le tableau est éditable, suit les révisions
habituelles du document et apparaît dans son export PDF.

La conversation conserve le résultat initial. La réouverture de l’historique le relit
sans interroger le service. Les filtres s’appliquent pendant la consultation en cours.
Le document conserve les lignes que vous avez insérées.

## Classer par dossiers, sujets ou agents

Les onglets **Dossiers**, **Sujets** et **Agents** changent immédiatement la vue de la
bibliothèque. Le dernier onglet choisi est enregistré dans votre compte et retrouvé à
la prochaine ouverture, y compris sur un autre navigateur. Sans préférence enregistrée,
**Dossiers** conserve la vue par défaut et votre classement manuel.

**Sujets** regroupe les documents accessibles par sujet, puis par étiquette (mot-clé du
document). **Agents** les regroupe par agent propriétaire, puis par étiquette. Une
étiquette n’apparaît qu’une fois dans chaque groupe et peut être présente dans plusieurs
groupes. **Tous les documents** ouvre le groupe complet ; **Sans étiquette** regroupe ses
documents sans mot-clé. Ces deux entrées ont des repères colorés distincts des étiquettes.

En bas, les non attribués restent disponibles : sans placement manuel en mode Dossiers,
sans sujet en mode Sujets, ou sans agent propriétaire en mode Agents. Les documents
appartenant à une personne restent donc accessibles dans cette dernière liste. Les
filtres et la recherche y restent utilisables.

Dans **Sujets**, glissez un document d’une branche étiquette vers une autre pour changer
son sujet et remplacer l’étiquette de départ par celle d’arrivée. Les autres étiquettes,
le contenu, les droits et les dossiers manuels sont conservés. Un dépôt sur le sujet
lui-même change uniquement le sujet ; un dépôt dans la liste du bas retire le sujet en
conservant les étiquettes. Ces modifications demandent le droit de modifier les sujets
et le document concerné. Si le document a changé entre-temps, le déplacement est refusé
et seul son classement est relu. Déposer sur **Sans étiquette** retire toutes ses étiquettes.

Dans **Agents**, le même déplacement transfère la propriété à l’agent de destination et
remplace l’étiquette de départ par celle d’arrivée. Les autres étiquettes sont conservées ;
le dépôt sur un agent conserve toutes les étiquettes. Un dépôt dans la liste du bas place
les documents sous votre propriété personnelle. Vos droits d’édition sont conservés.

Utilisez Ctrl/Cmd ou Maj pour sélectionner plusieurs documents, sujets ou
étiquettes. Le glisser-déposer porte sur toute la sélection ; survoler un onglet pendant
le déplacement permet de changer d’arbre. Les menus contextuels (clic droit, bouton **…**
ou Maj+F10) permettent de déplacer la sélection et d’ouvrir les opérations groupées
sur les documents. Les sujets peuvent être créés, modifiés, supprimés ou fusionnés ;
les étiquettes peuvent être renommées, supprimées ou fusionnées. Déposer un sujet ou une
étiquette sur une autre entrée compatible prépare une fusion à confirmer.
La suppression d’un sujet ou d’une étiquette conserve les documents. Les actions sur
les sujets s’appliquent dans toute l’application ; renommer, supprimer ou fusionner une
étiquette concerne tous les documents accessibles qui la portent. Les confirmations
précisent cette portée. Une opération refusée conserve les éléments et permet de réessayer.

Au-delà de 100 entrées, une branche se découpe en répertoires virtuels dont le libellé
indique les noms du premier et du dernier document, avec une icône de dossier compressé cyan.
Les noms se suivent si la place suffit ; sinon, chacun est tronqué de façon équilibrée.
Le survol affiche les deux noms complets. Ouvrir une
tranche charge uniquement ses 100 documents au maximum. Les très grandes collections
ajoutent des niveaux de tranches, avec au plus 100 répertoires par niveau. Ce regroupement
ne déplace aucun document et ne modifie pas son classement.

Pour fusionner des étiquettes, choisissez la destination parmi les étiquettes sélectionnées ;
la première est proposée par défaut.

Le déplacement d’une sélection et le changement de propriétaire groupé sont envoyés au
serveur en une seule opération, jusqu’à 5 000 documents. Vous pouvez ensuite changer de
page dans l’application : le traitement continue. Les déplacements affichent leur résultat
dans une notification. Un refus d’accès ou un conflit annule tout le lot ; si le résultat
n’a pas pu être confirmé, actualisez la bibliothèque avant de réessayer.

Une modification met à jour uniquement les entrées concernées : les autres lignes,
branches ouvertes et documents chargés restent en place. Changer d’onglet conserve chaque
arbre. Une reconnexion ou un changement de droits réconcilie les données sans vider l’arbre ;
un changement de compte retire les données du compte précédent.

## Classer dans les dossiers et sous-documents

Le clic droit sur chaque dossier ouvre un menu avec les icônes et les libellés de toutes ses
actions : afficher en liste, créer un document ou un dossier, modifier, trier, déplier,
replier et supprimer. Les raccourcis **Nouveau document**, **Nouveau sous-dossier**, **Modifier**
et **Supprimer** restent visibles sur la ligne, y compris sur mobile.
Le bouton **…** des dossiers et documents ouvre le même menu sans clic droit, y compris
sur mobile. **Copier l’URL du dossier** et **Copier l’URL du document** placent respectivement
`document://folders/<uuid>/` et `document://<uuid>` dans le presse-papiers, sans modifier
le classement ou la sélection. La copie reste disponible pour un document en lecture seule.
Tant que le menu contextuel est ouvert, le dossier ou document concerné reste surligné,
même lorsque le pointeur quitte sa ligne.
Au clavier, utilisez **Maj + F10** sur le dossier ; **Échap** ferme le menu.

Un document peut aussi contenir des **sous-documents**. Utilisez son icône
**Nouveau sous-document**, ou glissez un document existant au centre de sa ligne.
La création de sous-documents est réservée aux documents de l’arborescence : elle n’est
proposée ni dans la liste située dessous, ni dans la liste avec cases à cocher.
La flèche permet de déplier ses enfants, sur plusieurs niveaux ; cliquer sur le titre
continue d'ouvrir le document. Pour sortir un enfant de son parent, glissez-le dans la zone
des documents non classés ou dans un dossier.
Cette hiérarchie est personnelle, comme les dossiers : chaque document conserve ses
propres droits de partage, auxquels s'ajoutent ceux de ses répertoires et documents parents.
Supprimer le parent conserve les enfants ; ceux qui restent
lisibles réapparaissent parmi les non-classés, également si l'accès au parent est retiré.

Après confirmation du serveur, un document déplacé prend sa nouvelle place et un document
supprimé disparaît aussitôt. Le rafraîchissement des listes continue en arrière-plan sans
bloquer le déplacement suivant. Si le serveur refuse un déplacement, le classement reste
inchangé et vous pouvez réessayer.

## Afficher une liste et agir sur la sélection

L’action **Afficher le dossier en liste** ouvre une liste paginée avec titres, miniatures,
propriétaires et mots-clés. Cochez **Inclure les sous-dossiers et sous-documents** pour
parcourir aussi ses descendants. L’action **Afficher les documents non classés en liste**,
près de la recherche, présente les documents sans classement personnel. La pagination
propose 10, 20, 50, 100 ou 500 documents, avec 50 par défaut.

Dans l’arborescence et la liste de la bibliothèque, **Ctrl+clic** (ou **Cmd+clic** sur Mac)
ajoute ou retire un document de la sélection sans l’ouvrir. **Maj+clic** sélectionne
l’intervalle depuis le dernier clic individuel ; les sous-documents repliés sont exclus.
**Ctrl/Cmd+Maj+clic** ajoute cet intervalle à la sélection existante. Un clic simple
remplace la sélection et ouvre le document. Le compteur permet d’effacer une sélection multiple.
Un changement de recherche, de filtre ou de page vide la sélection.

Pour déplacer plusieurs documents, faites glisser n’importe quel document sélectionné vers
un dossier, sous un document ou vers la zone des documents non classés. Le geste transporte
toute la sélection et conserve son ordre ; le dépôt avant ou après une ligne déplace le groupe
à cette position. Un sous-document sélectionné avec son parent suit celui-ci sans être détaché.
Cela fonctionne aussi depuis la liste paginée avec cases à cocher vers l’arborescence.
Un déplacement groupé est enregistré dans une seule transaction : si un document est refusé,
aucun document du groupe n’est déplacé et toute la sélection reste disponible pour réessayer.
Si la réponse est perdue, actualisez la bibliothèque pour vérifier le classement avant de réessayer.

Dans la liste avec cases à cocher, ces raccourcis fonctionnent aussi sur les titres et les
cases. Un clic sur le fond d’une ligne la sélectionne ; un clic simple sur son titre ouvre
le document. Les documents protégés contre les opérations groupées ne sont pas sélectionnables.

Sélectionnez des documents ou cochez **Sélectionner cette page**, puis ouvrez
**Actions sur la sélection** : supprimer après confirmation, changer le propriétaire,
ajouter ou retirer des mots-clés, ajouter, modifier ou retirer un partage. La sélection
concerne uniquement la page affichée et se vide lors d’un changement de page ou de recherche.
Chaque ajout ou retrait conserve les autres mots-clés et partages propres à chaque document.
Un droit de lecture ou d’écriture s’applique au destinataire choisi sur toute la sélection ;
retirer son partage explicite ne supprime pas les droits hérités d’une équipe ou du partage public.
Les droits du propriétaire restent attachés à la propriété. Un bilan indique les réussites
et les échecs, avec les documents encore accessibles en échec sélectionnés pour une nouvelle tentative.
Une modification concurrente est refusée plutôt que d’écraser les réglages récents.

## Utiliser les raccourcis

Dans la bibliothèque, survolez une ligne de dossier ou de document, ou placez-y le focus
au clavier, pour utiliser les raccourcis. **F2** renomme, **F3** crée un document dans le
dossier ou un sous-document du document, **F4** ouvre le dossier en liste ou le document,
et **F7** crée un sous-dossier (un sous-document sur une ligne de document).
**F3** et **F7** sont réservés à l’arborescence ; les listes de documents ne les utilisent pas.
**Suppr** ouvre la confirmation de suppression de la ligne ciblée ; il ne supprime pas la
sélection en masse. Les raccourcis sont suspendus pendant la saisie, dans les menus et les
dialogues, et respectent les droits et protections de chaque document. Le menu contextuel
des dossiers rappelle les touches disponibles.

## Retrouver les changements

Dans **Documents**, les rafraîchissements courants mettent à jour les lignes concernées
sans vider l’arborescence ni la liste. Les dossiers ouverts et les filtres restent en place,
y compris après une reconnexion. Une erreur de rafraîchissement permet de réessayer en
conservant les documents affichés ; une révocation d’accès les retire immédiatement.

## Écrire et partager

Dans tous les éditeurs de documents, **Ctrl+F** (ou **Cmd+F**) et l’outil **Rechercher** ouvrent
une barre sous les icônes, avec les champs de recherche et de remplacement. Un nouveau clic
sur **Rechercher** masque la barre ; le texte recherché est conservé à sa réouverture.
Les occurrences sont surlignées pendant la saisie, sans modifier le document. Le contenu
reste accessible. **Entrée** dans la recherche ou **Suivant** sélectionne l’occurrence suivante ; les
options permettent de respecter la casse ou de chercher des mots entiers. **Échap** ou
le bouton de fermeture masque la barre et rend le focus au document.
Cette même barre est disponible sur ordinateur et mobile, dans Documents, les documents
ouverts depuis une autre page et en plein écran, y compris pour les contenus au profil
texte riche. En lecture seule, la recherche reste disponible et le remplacement est désactivé.
La recherche n’ouvre plus de modale.

Pour faire évoluer un document avec un agent, demandez une mise à jour des passages concernés.
L'agent conserve les informations utiles et peut ajouter des éléments distincts ; les anciennes
versions restent dans les révisions. Précisez si le résultat attendu est un journal chronologique
ou un compte rendu : cette chronologie reste alors pertinente dans le document.

Pour recevoir un document privé créé par l'agent dans votre travail, demandez-lui de vous
le partager, en lecture ou en modification. Le partage confirmé vous donne accès au lien.

Le [guide des contenus riches](rich-content.md) explique l'édition, les liens et cartes,
les pièces jointes, le partage, les versions et les exports. Pour travailler à côté d'un
agent, ouvrez un document depuis la rubrique Documents de la discussion.

## Partage automatique des répertoires

En haut de la liste d'un répertoire (**F4**), le bloc **Partage automatique du répertoire**
permet d'accorder un accès en lecture ou modification à des utilisateurs, agents et groupes,
ou un accès public aux utilisateurs authentifiés. Ces droits se propagent aux sous-répertoires,
documents et sous-documents, y compris ceux ajoutés ensuite. Un document cumule les partages
de tous les répertoires dans lesquels il est classé ; le droit le plus permissif gagne.
Classer un document appartenant à autrui, même modifiable, ne permet pas de le repartager.
Votre classement reste personnel à modifier. Un lecteur retrouve les répertoires qui contiennent
un document auquel il a accès, ainsi que leurs ancêtres, même sans partage explicite du répertoire.
Cela n’accorde aucun droit sur les autres documents classés au même endroit.

Chaque répertoire a une URL stable `/documents/folders/<uuid>` et une référence
`document://folders/<uuid>/`. Dans sa liste (**F4**), l'icône de lien copie la référence
et **Ouvrir le répertoire** ouvre sa page dédiée. Le nom, l'icône et le contenu peuvent évoluer
sans changer le lien. Cette page liste les sous-répertoires et les documents accessibles de toute
la branche, y compris les sous-documents, avec recherche et pagination.

Pour joindre un répertoire, utilisez **Ajouter une PJ interne** dans Discussion, ou
**Lien Galaris** dans un document. Parcourez `document://folders/`, cochez le répertoire,
puis cliquez sur **Sélectionner**. La carte conserve une
référence vivante et affiche l'icône du répertoire comme miniature. Elle ne copie aucun
document et n'accorde aucun droit : l’agent doit déjà pouvoir lire les documents concernés.
Partager le répertoire reste un moyen d’accorder des droits aux documents que vous possédez.
Les agents découvrent leurs collections avec `file_list("document://folders/")`, puis
lisent le répertoire avec `file_read("document://folders/<uuid>/")`. La réponse contient
l'arborescence JSON avec les sous-répertoires et sous-documents accessibles, par pages de
200 éléments maximum. Ils passent le `next_offset` retourné comme `offset` à la lecture
suivante, puis lisent les URI documentaires souhaitées. Chaque consultation
revérifie les droits ; une révocation empêche les lectures suivantes.

Retirer un partage du répertoire, déplacer un document ou supprimer son répertoire retire
uniquement la contribution correspondante. Les partages propres et les autres sources restent
présents. Un droit hérité retiré directement sur un document revient tant que son ancêtre
l'accorde. Chaque `make update` réapplique l'ensemble de ces règles de manière idempotente.
