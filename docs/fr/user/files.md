<p align="right"><strong>Français</strong> · <a href="../../en/user/files.md">English</a></p>

# Explorer les fichiers

## Choisir un compte et partager des fichiers

Dans **Connaissances → Fichiers**, choisissez un compte personnel, un
emplacement partagé avec vous ou un agent. **Changer de compte** revient à
cette sélection. Pour ajouter un compte Nextcloud ou SMB, ouvrez
[Connexions](services.md) dans **Services & connexions**.

Ouvrez un dossier pour parcourir son contenu, ou un fichier pour le télécharger.
Le fil d’Ariane permet de remonter dans les dossiers accessibles. Avec le droit
d’écriture, vous pouvez renommer un élément dans un dossier modifiable et
supprimer un fichier après confirmation.

Sur votre compte, utilisez l’icône de partage du dossier ouvert ou d’une ligne.
Choisissez les utilisateurs, les agents ou les équipes et accordez la lecture
ou l’écriture. Un dossier partage son contenu, sous-dossiers compris.
Un fichier partagé seul apparaît directement dans **Partagés avec moi**.
Un destinataire peut conserver des droits par son équipe ou un dossier parent
après la révocation d’un partage direct. Les partages restent associés à leur
chemin d’origine après renommage. Retirez-les avant de réutiliser ce chemin.

<a id="browse-files"></a>
## Ouvrir un emplacement et retrouver un fichier

Dans **Connaissances → Fichiers**, cliquez sur la carte d’un agent pour ouvrir son
navigateur. Le sélecteur permet ensuite de changer d’agent sans désélectionner
l’agent courant. Le compteur à sa droite indique les éléments chargés
dans le répertoire courant. L’arborescence présente les
schémas connus de son système de fichiers virtuel : console SSH, documents,
ressources Galaris et fournisseurs connectés. Elle respecte le périmètre des agents
que vous pouvez gérer et les droits propres à chaque ressource.

Lorsqu’aucun emplacement n’est sélectionné, la grille centrale affiche les schémas
disponibles sous forme de dossiers. Cliquez sur l’un d’eux pour ouvrir sa racine,
puis un répertoire dans l’arborescence ou dans la grille centrale.
Le fil d’Ariane et le bouton de répertoire parent permettent de remonter. Les fichiers
disposent d’une miniature lorsque leur format peut être rendu ; une icône reste
disponible sinon. Cliquez sur un fichier pour afficher son aperçu, sur un Document,
un travail, un Dataset ou un échange pour ouvrir sa vue métier existante. Les formats
sans lecteur intégré se téléchargent.

Sur mobile, **Afficher les emplacements**, près du fil d’Ariane, ouvre l’arborescence.
La navigation se fait par les emplacements, les répertoires et le fil d’Ariane.
Les fournisseurs sans curseur de continuation signalent cette limite ; ouvrez un
sous-répertoire disponible pour poursuivre.

Les boutons **Précédent** et **Suivant** du navigateur retrouvent les agents,
emplacements et répertoires visités. Le fil d’Ariane et le bouton de répertoire parent
participent au même historique. L’URL conserve l’agent et l’emplacement courants :
vous pouvez la copier ou recharger la page pour les retrouver, sous réserve de vos droits.
La navigation du sélecteur de pièces jointes reste locale à sa fenêtre.
Si un jeu de données ouvert contient un brouillon non enregistré, le retour demande
confirmation avant de le fermer ; annuler conserve le brouillon et l’emplacement courant.

Les sous-répertoires apparaissent à mesure que la liste se charge. Toutes les pages de
fichiers se chargent automatiquement, puis les fichiers apparaissent et les miniatures
se chargent à proximité de la zone visible. L’arborescence affiche uniquement les
sous-répertoires reçus. Après une erreur,
**Réessayer** reprend le chargement sans supprimer les fichiers déjà affichés.
**Actualiser** relit le répertoire courant. Changer d’agent ferme ses aperçus et
retire immédiatement les fichiers de l’agent précédent.

Les schémas s’ouvrent comme des rubriques d’accordéon sans flèche. L’arborescence
contient uniquement les répertoires visibles. Les messages d’état et les erreurs
s’affichent dans la zone centrale des fichiers ; les erreurs et leur bouton
**Réessayer** sont signalés en rouge. Les fichiers et répertoires cachés, dont le nom commence par un
point, sont masqués. Seuls les schémas permettant de lister les fichiers à leur racine
sont affichés. Les autres restent accessibles par leurs URI.

L’accès à **Fichiers** utilise `FILE_ACCESS` ou `FILE_EDIT`. Le second autorise aussi les
mutations de fichiers. Les Documents, Datasets et souvenirs conservent leurs propres droits :
un droit Fichiers ne les ouvre pas, et lire une pièce jointe depuis son domaine ne demande
pas un droit global Fichiers. Les périmètres des agents et les ACL restent appliqués.
**Préférences → Fichiers** (`/params/files`) rassemble l’indexation : sélectionnez un agent
pour consulter ses parcours, lancer ou annuler une indexation et relancer les réparations.
Cette page utilise séparément `FILE_INDEX_ACCESS` ou `FILE_INDEX_RUN` ; le second autorise
les actions. Elle est accessible sans droit d’exploration Fichiers ni droit Dream.

Sur une connexion Samba ou Nextcloud en mode récursif, lancez le parcours
du dossier souhaité. La demande reste en attente tant que Dream est désactivé
ou que l’activité en cours empêche son démarrage. Dream enregistre l’avancement
par pages de 500 entrées au maximum. Un résultat partiel indique qu’une limite
a interrompu l’exploration. Les pages déjà enregistrées restent disponibles.
Si vous annulez le parcours, la réponse d’une lecture encore en cours sera ignorée.

Si une liste distante est incomplète ou si l’accès est refusé, les fichiers absents
de la réponse restent dans l’index. Leur présence dans l’index ne donne aucun droit
de lecture. Annuler deux fois le même parcours conserve le premier résultat.

Sur un partage Samba, si le nouveau nom du dossier est déjà pris, choisissez
un autre nom et réessayez. Après le renommage, les fichiers déjà indexés
conservent leur identité lorsque le catalogue actualise leur chemin.

<a id="file-actions"></a>
## Prévisualiser, renommer ou supprimer un fichier

Quand un aperçu de fichier interne (`file://`) est ouvert, Fichiers vérifie
à nouveau les droits au retour dans l’onglet, à la reconnexion et chaque
minute tant que l’onglet est visible. Un signal de partage peut avancer cette
vérification. L’aperçu se ferme si le serveur confirme la perte d’accès.
Un autre partage encore valide peut maintenir la lecture. Les copies déjà
téléchargées restent sur votre appareil.

Un clic droit sur un fichier ou un répertoire ouvre son menu contextuel ; au clavier,
utilisez **Maj+F10** sur l’élément. Sur mobile, un appui prolongé ouvre ce menu ; les
icônes sont plus petites et le bouton **⋮** est masqué. Sur ordinateur, ce bouton donne
accès aux mêmes actions dans la grille. Le menu propose **Renommer** et **Supprimer** selon vos
droits d’édition et les capacités du fournisseur. Les répertoires de la console SSH,
de Nextcloud et de Samba peuvent ainsi être renommés et supprimés ; les racines restent protégées.
Sur un dépôt Git dans `console://`, le menu propose aussi **Ouvrir dans l’éditeur de code**
avec le privilège `CODE_ACCESS`. Les checkouts et les worktrees sont reconnus à l’ouverture
du menu. Utilisez le menu du dossier ou faites un clic droit dans la zone des fichiers
du dépôt ouvert. Le clic revérifie les droits du dépôt et ouvre l’éditeur sans créer de discussion.
Fermer puis rouvrir l’éditeur conserve les brouillons non enregistrés dans le navigateur.

Pour renommer, saisissez le nom complet, extension comprise pour un fichier, puis validez.
Le contenu est conservé et aucun élément existant n’est écrasé. Les fichiers internes et
pièces jointes gardent leur URI ; un fichier ou répertoire externe change de chemin.
Une erreur conserve la saisie pour réessayer. Le nom interne est commun aux vues métier,
aux aperçus et aux téléchargements.

La suppression demande confirmation et, pour un répertoire, inclut tout son contenu.
Seuls les fichiers internes indépendants de l’agent sont supprimables depuis `file://` ;
les pièces jointes possédées par un domaine conservent ses règles de suppression.
Les projections métier et sources en lecture seule ne proposent pas de mutation.
Après une action, la grille et l’arbre sont actualisés. Si le répertoire ouvert est
supprimé, le navigateur revient à son parent. En cas d’échec pendant une suppression,
actualisez pour vérifier les éléments restants avant de réessayer.

Les vidéos des partages Samba, Nextcloud/WebDAV, AFFiNE, de la console SSH et des
fichiers internes se lisent progressivement, sans attendre le téléchargement complet.
Le lecteur peut demander directement une autre portion pour avancer dans la vidéo ;
la limite de 512 Mio des aperçus téléchargés ne s’applique pas à ce parcours.
Le format et les codecs doivent être pris en charge par votre navigateur. Les liens
HTTPS publics utilisent aussi cette lecture lorsque leur taille est connue ; si le
serveur distant ignore les plages d’octets, un déplacement peut nécessiter de relire
les octets précédents. Les autres fournisseurs conservent leur aperçu habituel.

<a id="agent-locations"></a>
## Retrouver les documents, contacts et autres ressources de l’agent

La racine `file://` contient les fichiers internes indépendants de l’agent sélectionné
et les pièces jointes auxquelles il a accès. Chaque fichier apparaît une seule fois,
même s’il porte plusieurs références. Les droits des pièces jointes restent ceux de
leur domaine propriétaire ; un retrait d’accès s’applique au prochain chargement.
La console n’apparaît
que si l’agent possède une connexion SSH active ; elle est limitée à son répertoire
personnel. Cette page n’ajoute aucun droit ni aucune copie persistante de fichier.

Dans **Documents** (`document://`), les répertoires apparaissent directement à la racine,
avec les fichiers qui ne sont classés dans aucun répertoire accessible. Ouvrir un répertoire
affiche ses sous-répertoires et ses fichiers, sans mélanger les fichiers des niveaux inférieurs.
Un fichier classé dans plusieurs répertoires apparaît dans chacun d’eux ; son URL reste la même.
Le fil d’Ariane suit les noms des répertoires, y compris après l’ouverture d’un lien direct.
Les répertoires deviennent visibles dès qu’un document accessible se trouve dans leur branche,
même sans partage explicite du répertoire. Les classements de tous les utilisateurs sont pris
en compte ; les autres fichiers restent soumis à leurs propres droits.

Les documents Texte et Données sont regroupés dans cet emplacement. Les documents Texte
affichent une miniature et les documents Données leur icône dédiée. Il n’y a plus
d’emplacement `data://` séparé dans Fichiers ; les URI `data://…` existantes restent utilisables.

Dans **Galaris → Goals**, cliquez sur un objectif pour ouvrir directement sa modale.
Les cycles ne sont pas affichés dans les listes ni dans la recherche de Fichiers ;
consultez-les depuis le Goal. Les objectifs sans cycle restent accessibles.

Dans **Galaris → Contacts**, retrouvez le carnet privé de l’agent sélectionné.
Chaque fiche porte le nom du contact. Un clic ouvre sa modale habituelle : vous pouvez
modifier son nom, ses téléphones et ses adresses avec `CONTACT_EDIT` ; `CONTACT_ACCESS`
permet de consulter les mêmes champs en lecture seule. La recherche porte sur les noms et coordonnées.
Cette consultation exige `CONTACT_ACCESS` ou `CONTACT_EDIT`, en plus de l’accès à Fichiers.
Dans un document Texte, **Lien Galaris** permet de sélectionner ce contact dans le même
explorateur et d’insérer sa carte dédiée. Un lien Contact existant peut aussi être converti
avec **Afficher la carte** dans son menu contextuel. Le clic sur la carte ouvre la même modale.
Le document conserve le nom et l’URI ; les coordonnées sont chargées avec les droits du
lecteur, sans être copiées dans son contenu. Partager le document ne partage pas le carnet.
Les agents retrouvent leurs contacts avec `file_list` ou `file_search` sous
`galaris://contact/`. Les URI `galaris://contact/<uuid>` permettent la lecture, l’export
et la modification par les outils File Sharing de l’agent propriétaire. Après `file_read`
ou `file_info`, passez le jeton `etag` reçu comme `expected_etag` à `file_write` ou `file_edit`.
Le JSON peut modifier `display_name` et `coordinates` (téléphones et adresses postales).
Les champs et listes omis sont conservés ; les listes fournies remplacent les listes existantes,
et des listes vides les effacent. Une ancienne version est refusée : relisez la fiche
avant de réessayer. Les identités et métadonnées restent protégées, ainsi que les autres carnets.
Chaque lecture du contact, par son URI ou depuis Memory, produit le JSON de la fiche
actuelle ; aucune copie de son contenu n’est conservée dans les souvenirs.

Dans **Galaris → Skills**, cliquez sur un skill générique ou personnel pour ouvrir sa
modale de lecture, avec `SKILL.md` affiché en premier. Ses fichiers restent consultables
dans cette modale. Les skills génériques sont regroupés dans des dossiers virtuels portant
le nom de leur catégorie ; **Sans catégorie** rassemble les skills non classés.
Seules les catégories contenant des skills accessibles sont affichées. Le classement ne
déplace aucun fichier et conserve les liens des skills, même après renommage ou changement
de catégorie. **Compétences personnelles** conserve les dossiers nommés d’après le prénom
et le nom de chaque agent. Le sélecteur de pièces jointes permet toujours de parcourir les
fichiers du skill.

Dans **Galaris → Dépôts de code**, cliquez sur le chemin d’un dépôt pour ouvrir
l’éditeur de code. L’accès exige `CODE_ACCESS` et les droits propres au dépôt.
Fermer la fenêtre masque l’éditeur ; le rouvrir conserve les fichiers non enregistrés.

<a id="browse-mail"></a>
## Lire un e-mail ou récupérer sa pièce jointe

Un agent peut posséder plusieurs boîtes chez le même fournisseur : créez plusieurs connexions
au même Service doté du protocole Mail, avec une adresse et des identifiants par connexion.
Le navigateur du fournisseur présente les comptes séparément lorsque plusieurs boîtes sont actives.

Dans **Mail**, les dossiers IMAP reprennent la hiérarchie de la boîte connectée à l’agent,
y compris les dossiers parents sans messages. Ouvrez un dossier pour afficher ses sous-dossiers
et ses messages, du plus récent au plus ancien. La liste charge 50 éléments à la fois au défilement
et présente l’objet, l’expéditeur, la date et l’état lu/non lu. Cliquez sur un message pour lire
ses en-têtes et son texte ; **Lire la suite** charge la page suivante des longs messages.
Les pièces jointes se consultent ou se téléchargent depuis le lecteur ; le menu du message
permet de télécharger l’original `.eml`.

Cette consultation exige `MAIL_ACCESS` ou `MAIL_EDIT`, en plus de l’accès à Fichiers, et respecte
le périmètre des agents gérés. Elle ne marque pas les messages comme lus, ne crée pas de travail
et ne donne aucune autorisation de traitement à l’agent. Les dossiers Envoyés, Archives et
Corbeille sont consultables par l’utilisateur. Les mails HTML sont présentés sous forme de texte,
sans exécuter leur contenu ni charger leurs images distantes. La recherche dans Mail et les
mutations IMAP ne sont pas proposées dans ce navigateur.

Les messages `INBOX` dont l'agent est autorisé à traiter le contenu deviennent recherchables
dans **Memory** après indexation par Dream. Le résultat reste lié au compte Mail d'origine.
Les noms des pièces jointes sont recherchables dès leur inscription au catalogue. Les réglages
média de Dream déterminent si leur contenu est aussi analysé.

Le paramètre Mail **Dossiers de messagerie autorisés** (`allowed_mailboxes`) s'applique aussi
à cette navigation et aux téléchargements : seuls les dossiers listés sont consultables.
Un parent peut apparaître pour atteindre un sous-dossier autorisé, sans exposer ses propres
messages. Une liste vide autorise tous les dossiers.

Pour savoir si un e-mail reçu a déclenché un travail ou suivre un envoi soumis à validation, ouvrez le [journal des mails](work.md#mail-journal).

## Rechercher dans les ressources indexées

Une recherche d'agent dans `memory://` peut retrouver un souvenir personnel ou un
passage d'un Document, d'un fichier documentaire, d'un e-mail admis ou d'un travail
métier terminée. Chaque résultat suit les droits de sa source. Les e-mails suivent
les droits du compte et les conditions de traitement du message. Un Document
partagé devient consultable par ses lecteurs sans une nouvelle analyse par agent.
Le classement compare les souvenirs et les ressources selon les références exactes,
le type de pièce demandé et les passages qui répondent à la recherche.

Une question comme « Quelle est l’échéance de la facture FCT-714 ? » retrouve le
passage sur l’échéance même si la référence se trouve dans le titre ou dans un autre
passage de la pièce. La recherche de montants et d’échéances vérifie la référence
exacte et signale l’absence de preuve lorsque les ressources accessibles ne
contiennent aucun passage correspondant.

« La semaine dernière » filtre la recherche du lundi au dimanche dans le
fuseau horaire de Galaris. Les résultats indiquent la date de la source ou de
l’événement et la période effectivement recherchée. Une date explicite dans un
titre, la date d’un e-mail ou l’ancre complète d’un souvenir peut servir de
repère. Un titre comme « Bilan 2021 » indique la période couverte. Un ajout ou une
réindexation en 2026 laisse ce bilan consultable comme source historique.
Pour « récent », la fenêtre couvre les 30 derniers jours, aujourd’hui compris.

À chaque round texte qui prépare une réponse avec Memory, les souvenirs et les
extraits de l’index partagé se classent ensemble pour les huit places du rappel
par défaut. Les documents neutres restent
utilisables quand l’interlocuteur est inconnu. Pour « ma dernière prise de sang »
ou « ma facture », la recherche exige un lien explicite entre la personne concernée
par le document et le contact courant. Un nom seul ou le rôle de destinataire ne
suffisent pas. L’agent applique les droits de lecture avant de retenir les extraits.

Pour une source indexée, `file_info` indique les mots clés, la synthèse et le topic
lorsqu'ils sont disponibles. La synthèse éditée d'un Document reste prioritaire.
Le devis, la facture et le bon de livraison peuvent apparaître comme pièces liées
si la même référence de commande et le même émetteur sont lisibles dans les
sources et que l'agent peut consulter chaque pièce. Une recherche exacte dans
`file_search` peut citer les passages de la version courante.

Lorsqu'une suppression est confirmée, ou que l'indexation constate la disparition d'un
fichier externe, l'item mémoire lié est supprimé avec ses contenus et index si aucune
autre URI ne le rattache à une ressource. Une panne ou un refus d'accès ne déclenche
pas cet effacement. Un item partagé entre plusieurs emplacements reste conservé
jusqu'à la disparition du dernier emplacement.

## Convertir un fichier en PDF

Demandez à l’agent de convertir un fichier lisible en PDF. Son outil `file_to_pdf` accepte
les images PNG/JPEG/WebP/GIF/TIFF/BMP, Word/Excel/PowerPoint, OpenDocument, RTF, HTML,
SVG, Markdown et les contenus textuels (dont CSV, JSON et XML). Depuis le Chat, la demande
de conversion passe par un travail autorisée à utiliser `file_to_pdf`. L’outil crée un nouveau
fichier avec sa propre URI, sans modèle génératif ni console.
L’original reste intact et une destination existante n’est jamais remplacée.

Les images multipages conservent toutes leurs frames, jusqu’à 100. Les documents bureautiques
suivent leur mise en page imprimable ; les cellules masquées ou non imprimables peuvent donc
ne pas apparaître. Le HTML est rendu sans scripts ni ressources externes. L’agent reçoit les
avertissements de conversion. Les sources et sorties sont limitées à 64 Mo, les textes à 8 Mo
et les PDF à 2000 pages ; les limites du moteur de rendu restent applicables.
Les archives, sons, vidéos, formats non pris en charge et fichiers corrompus sont refusés explicitement.

## Documents volumineux transmis à un agent

Pour lire un document HTML Galaris avec `file_read`, l’agent reprend à `next_offset`
sur la même révision. Si un travail relit la même page en boucle, le harnais lui indique
le curseur exact. Un arrêt pour répétition affiche ce point de reprise dans le travail.

En mode automatique, Galaris estime localement la place du document dans le contexte
du modèle choisi, en tenant compte de la conversation, des outils et de la réponse
à produire. Un document qui tient est fourni intégralement ; sinon, Galaris utilise
le RAG : il recherche dans le texte extrait et fournit des passages avec leurs pages
et positions. Le choix ne demande aucun appel à un LLM. Si la capacité du modèle
est inconnue, une limite prudente de 32 000 tokens est utilisée.

La recherche combine mots et embeddings quand le modèle d'embedding est configuré.
Sans embeddings disponibles, elle fonctionne par mots et indique cette limite.
Les passages sélectionnés ne constituent pas une lecture exhaustive : pour analyser
toutes les pages ou leurs figures, demandez une analyse complète. Elle s’exécute dans une
travail disposant de `document_analyze`. Les pages sans texte extractible sont signalées.

L'agent peut ensuite poser d'autres questions sur le même fichier avec
`file_search(uri="file://…", query="question précise", mode="semantic")`, ou utiliser
l'URI exacte d'une pièce jointe documentaire ou d'un fichier distant lisible.
Une URL HTTPS publique qui se termine par `/` peut aussi désigner une page exacte.
Chaque question vérifie les droits courants et réutilise l'index disponible pour
fournir une sélection de passages avec leurs pages et positions. `mode="text"`
recherche par mots sans appel d'embedding. Les métadonnées des fichiers documentaires
gérés indiquent cette capacité à l'agent. Ces recherches ne créent ni souvenir personnel
ni copie du fichier dans la mémoire Galaris.

L'index RAG d'un fichier téléversé géré par Galaris suit ses droits et sa durée de vie.
Supprimer le fichier purge ses passages indexés et ses vecteurs ; une indexation
encore en cours ne peut pas les recréer après suppression. Retirer une référence
purge aussi ce cache ; une autre référence encore autorisée peut le reconstruire.
Les fichiers distants et les données de fichier envoyées directement à la passerelle
sans identité de stockage Galaris utilisent un index limité à la requête.

Les extractions temporaires suivent aussi la suppression de la source ; une conversion
en cours est interrompue avant leur effacement. Pour les fichiers immuables gérés,
les questions suivantes réutilisent la préparation sans relire tous les octets, après
vérification des droits et de l'identité du fichier. Les sources distantes sans identité
immuable restent relues pour éviter de servir un ancien contenu.

Un passage sémantiquement trop éloigné n'est pas retenu. Un résultat reste une preuve
à interpréter dans son contexte : ne rien retrouver ne prouve pas que l'information
est absente du document. Recevoir des octets PDF en base64 ne prouve pas une lecture
du texte ou de toutes les pages.

## Photos des agents

Un agent peut consulter la photo d'un autre agent accessible dans l'annuaire partagé.
`agent_list` et `agent_get` indiquent son `avatar_uri` lorsqu'une photo existe :
`galaris://agent/<id>/avatar`. Cette ressource suit les mêmes droits de lecture que la fiche,
sans accorder de droit de dialogue ni d'administration.

Pour voir ou analyser la photo, l'agent passe directement cette URI à `image_read(file=…)`.
L'agent peut réutiliser sa description depuis Memory lors d'un prochain échange. Les outils
audio et vidéo réutilisent également leurs résultats si le fichier et les paramètres correspondent
et si l'agent a toujours accès aux sources.
`file_info` fournit le type d'image et la taille ; `file_read` rend les petites images en
base64 et `file_copy` permet une copie vers une destination autorisée. L'URI reste stable
quand la photo est remplacée et rend toujours la photo actuelle. Sans photo, ou après la
suppression de l'agent, la ressource est indisponible. Ces lectures ne créent aucun Document.
