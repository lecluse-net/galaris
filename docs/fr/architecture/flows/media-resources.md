<p align="right"><strong>Français</strong> · <a href="../../../en/architecture/flows/media-resources.md">English</a></p>

# Flux des médias et ressources

Galaris sépare l'identité canonique d'une ressource, son transfert borné et les temporaires
strictement techniques requis par certaines bibliothèques.

Les miniatures des documents et des discussions partagent `core.preview.thumbnails`.
Une URL/URI canonique donne une seule clé SHA-256 et un fichier WebP sans perte sous
`GALARIS_THUMBNAIL_ROOT/<2 premiers caractères>/<2 suivants>/<hash>.webp`, avec des
métadonnées de page JSON sous la même clé si disponibles. Les anciennes miniatures PNG
à plat sont converties et déplacées lors de leur lecture, sans écraser une capture récente.
Le rendu tient dans 320 × 320, conserve proportions et transparence, sans bandes ajoutées.
Les captures documentaires montrent la première page entière. `documents.thumbnail_id`
désigne l’unique fichier WebP courant sous
`documents/<2 premiers caractères du UUID du document>/<2 suivants>/<UUID du document>/<thumbnail_id>.webp`.
Aucun JSON ni historique de miniatures n’est conservé. La synchronisation DbAdmin retire
les anciens JSON de révision et leurs captures ; la prochaine consultation les régénère.
Les captures HTML passent par le navigateur partagé ; les raccourcis `.url` réutilisent
directement l'aperçu de leur URL cible. Chaque domaine contrôle les droits avant d'accéder
au cache. Supprimer un raccourci ne supprime pas l'aperçu de sa cible.

Les fichiers HTML sont des pièces jointes ordinaires : mêmes octets, droits, stockage
et téléchargement que les autres fichiers. Leurs miniatures sont des images WebP du cache
partagé. Discussion ne réimporte plus leur contenu pour créer une copie ou un ticket
d'ouverture : les lecteurs de PJ et de ressources utilisent tous le lecteur commun.
Son enveloppe fixe charge le fichier dans un cadre isolé sans `allow-same-origin` ;
seules les enveloppes de rendu fiables conservent l'origine de l'application. Leur CSP
permet l'affichage interactif sans assouplir celle de l'application. Aucun contenu utilisateur
n'est conservé dans les enveloppes statiques du serveur. L'ingestion d'un fichier HTML
ne télécharge pas les ressources qu'il référence par URL et ne réécrit pas son contenu.

Les pièces jointes Office utilisent le worker isolé de `core.document` en mode aperçu :
LibreOffice exporte uniquement la première page en PDF, puis le worker la rasterise sans
extraction de texte, OCR ni appel LLM. XLS, XLSX et ODS utilisent la première page imprimée
du classeur, sans forcer toutes les feuilles sur une page. Le fichier source reste intact.
Les temporaires de conversion sont supprimés après génération, échec ou annulation ; seul
le WebP rejoint le cache partagé. Ce mode limite la source à 64 Mio, la conversion à 90 secondes
et le worker à 120 secondes après acquisition d’un des deux emplacements partagés avec
l’analyse documentaire. Ses checkpoints sont distincts de ceux de l’analyse complète.
Un échec ne publie pas de cache et permet une nouvelle tentative.

Les rendus PDF du backend partagent une section critique entre threads :
[PDFium interdit les appels simultanés](https://pypdfium2.readthedocs.io/en/stable/python_api.html#incompatibility-with-threading),
même sur des documents distincts. Cette section couvre l'ouverture, le rendu et la fermeture
explicite des pages et bitmaps. Les captures navigateur peuvent rester parallèles ; le worker
de conversion possède son propre processus isolé. Format, proportions et stockage restent
identiques. Le test de concurrence dans `app/memory/tests/test_document_thumbnails.py`
exécute la bibliothèque réelle dans un sous-processus pour détecter un crash natif
sans arrêter le reste de la suite.

Dans l’interface, les cartes de ressources des messages attendent la proximité de la zone
visible avant de charger leurs métadonnées. Leurs images et les miniatures de documents
(discussion et bibliothèque) partagent une file de deux chargements simultanés, différés
après le rendu initial. Sortir de la zone visible annule les chargements en attente ; les
changements de contexte ou de session invalident aussi les réponses tardives. L’ouverture
explicite d’un document ne passe pas par cette file. Pour une miniature documentaire, le
serveur contrôle les droits et la révision sans relire le contenu ni l’historique : le client
fournit déjà l’instantané d’impression. L’identifiant dépend de l’empreinte du contenu et
de l’instantané, afin d’isoler les rendus fournis par différents lecteurs. Une modification
efface le pointeur et son fichier. La publication revérifie les droits et la version sous
verrou de ligne ; elle ne crée aucune révision du document. Une nouvelle capture remplace
l’ancienne et les réponses tardives ne peuvent republier une version périmée.

Le graphe affiche directement les octets de la miniature partagée, sans seconde réduction
ni recompression. Son cache compte le poids compressé et une estimation RGBA des pixels
décodés (4 octets par pixel). Le budget visible est de 128 ou 256 images sur desktop et de
32 ou 96 sur mobile, selon les capacités du client ; le cache conserve au plus deux fois ce nombre.

Les services d’avatars de Discussion et d’administration conservent leurs blobs en mémoire
pendant au plus 60 secondes de réutilisation, chacun avec un maximum de 64 entrées et 16 Mio.
Les endpoints restent séparés selon leurs droits ; seuls les appels simultanés au même
endpoint et au même agent partagent la requête. Les lectures réseau rejoignent la file
secondaire des aperçus, tandis qu’un résultat frais en cache revient directement.
Une modification locale d’agent ou d’avatar invalide les entrées concernées des deux services.
Tout changement de session vide les caches et rejette les réponses tardives. Une modification
effectuée depuis un autre client devient visible à la prochaine lecture après expiration.
Les échecs ne sont pas conservés entre lectures ; aucun cache persistant de navigateur n’est utilisé.

Chaque appelant de `getAvatarBlobUrl` reste propriétaire de son URL objet : sa révocation
ne casse pas un autre écran. Les bulles de Discussion partagent une URL tant qu’elles restent
montées. Annuler un lecteur préserve les autres ; le dernier abandon annule le transport.
Les listes de sélection d’agents mutualisent uniquement les lectures simultanées, par
périmètre (`management`, `dialogue`, `teams`), sans conserver le résultat entre ouvertures.

## Fichiers Nextcloud

Le bridge WebDAV conserve les noms décodés ; la façade encode chaque segment une seule fois
lorsqu’elle produit une URI. Lister et rechercher parcourent les dossiers avec `Depth: 1`,
sans dépendre de `Depth: infinity`. Les curseurs sont liés au compte, au dossier et au mode de
parcours ; ceux de recherche incluent aussi l’agent et la requête. Une empreinte des entrées
empêche de continuer silencieusement une page dont le dossier a changé. Les réponses DAV de
métadonnées sont limitées à 8 Mio ; une page parcourt au plus 64 dossiers et 64 niveaux.
Une collection dont la réponse dépasse cette limite produit une erreur explicite.

Les créations et copies sans remplacement utilisent `If-None-Match: *`. Les remplacements,
éditions et ajouts de texte utilisent un ETag fort et `If-Match`. `file_read` et `file_info`
exposent `etag`, transmis ensuite comme `expected_etag` aux mutations. Sans jeton explicite,
une édition protège quand même son propre cycle lecture/écriture. Une lecture destinée au modèle
est bornée à 16 Mo ; les éditions sont bornées à 500 000 caractères. Les transferts conservent
leur budget distinct. Une source Nextcloud modifiée pendant un déplacement vers un autre
provider n’est pas supprimée : le résultat signale que seule la copie a abouti.

Les dossiers ne sont ni supprimés ni déplacés par les opérations génériques Nextcloud.
Les appels ont des délais finis, les téléchargements interrompus effacent leur temporaire et
aucune mutation n’est rejouée automatiquement après une issue réseau ambiguë. Une réponse OCS
de partage doit confirmer le succès et fournir un lien exploitable avant d’être annoncée réussie.
La recherche textuelle signale les fichiers illisibles, binaires ou trop volumineux ignorés.

## Recherche de sources

`search_web` appelle SearXNG par HTTP asynchrone, avec un client possédé par l'appel :
attente réseau et annulation ne bloquent pas la boucle des autres conversations. La réponse
normalisée conserve les sources utiles et les limites de couverture indiquées par le provider.
Des moteurs indisponibles ou des entrées illisibles donnent une recherche dégradée, avec
conservation des résultats partiels ; ils ne prouvent pas l'absence de sources pertinentes.
Une enveloppe invalide, un délai dépassé ou un refus HTTP est un échec de recherche distinct.
Les diagnostics ne recopient ni requête, ni corps de réponse, ni exception brute.

La requête, l'ordre des résultats et `SEARCH_DEFAULT_LANGUAGE` sont préservés. La langue du
diagnostic ne modifie pas implicitement celle du moteur. Aucun filtre lexical de pertinence
n'est appliqué. `SearchClient.search()` garde sa liste pour les consommateurs synchrones ;
`search_response()` et `asearch_response()` exposent également les limites de couverture.
Le service Navigateur regroupe `search_web` et les outils `browser_*`, avec des autorisations
distinctes par fonction. Le transport HTTPS de fichiers conserve sa propre politique.

## Sessions Browser et autorisation des outils

Les codes d'erreur de l'exécuteur sont limités au protocole public. Une enveloppe invalide
ou un code inconnu devient `executor_failed`, sans recopier de message externe ni d'URL
signée. Une session expirée reste un échec explicite ; l'action n'est pas rejouée dans une
nouvelle session. Une nouvelle navigation demeure possible à la demande de l'agent.

Tout appel natif relit la projection d'autorisation courante avant son effet, même si son
serveur MCP a été construit avant une révocation. Une réactivation permet de rappeler une
fonction déjà montée ; elle ne monte pas implicitement de nouvelles fonctions dans le run.

## Pièce jointe entrante

```text
Attachment canonique
  → <service.code>://<room-locator-provider>/<attachment-uuid-local>
  → prompt et outils avec cette URI exacte
  → matérialisation temporaire bornée seulement si un consommateur exige des octets
  → suppression du temporaire
```

Le staging d'entrée ne change jamais l'identité présentée au modèle. Le harnais interne peut
télécharger une image, un audio, une vidéo ou un PDF dans un fichier temporaire afin de construire une entrée
multimodale, mais ce chemin n'est ni adressable par l'agent, ni durable, ni inscrit dans le Working
Set. Les médias non transmis nativement restent chez le provider et sont consommés par leur URI.

Claude embarqué utilise la préparation commune pour les messages du tour et de son historique.
Les images et les PDF passent au modèle en blocs natifs lorsque le modèle et le budget le
permettent. Les autres formats suivent les voies de préparation ou d’analyse disponibles.
Les blocs préparés sont retirés du transcript SDK conservé. Deep repart des références des
messages canoniques et vérifie à nouveau les droits avant de transmettre leur contenu.
Les appels aux modèles d’analyse d’image, de transcription et d’analyse vidéo conservent
le modèle spécialisé et leur finalité. Leur `LLMCall` est rattaché à la tentative de travail,
au round ou à la soumission Deep qui a demandé la préparation. Galaris vérifie de nouveau
le bail après l’attente de capacité chez le fournisseur, avant l’envoi.

`console://` existe uniquement lorsqu'une console est attachée au run et désigne son home. Sans
console, aucun système de fichiers local n'est annoncé : l'agent ne peut manipuler que les
ressources du Messenger courant et les providers compatibles file-share retournés par
`file_schemes`. Une création exige alors une destination provider explicite.

Pour Hermès, le bridge diffuse les binaires sur le canal `raw` du harness manager générique vers
le volume de l’instance de cet agent. Il n’utilise jamais `/api/files`, dont la limite Hermès de
100 Mio ne fait pas partie du contrat Galaris. Les limites du canal de messagerie ou du domaine
média restent applicables ; le transport interne du runtime n’ajoute pas de plafond fixe.

## Pièce jointe sortante

`MessengerFileTransport` résout une room ou un destinataire direct, puis délègue au
`Messenger`. Une recherche de pièce jointe est bornée à l’historique récent. Les bridges qui
supportent de gros fichiers surchargent l’upload/download afin de streamer les octets.

Pour une demande conversationnelle de renvoi, le modèle choisit la pièce jointe et la destination,
puis appelle l'outil autorisé avec sa référence canonique. Le transport contrôle l'accès et la
taille avant de copier les octets existants, sans régénération. Aucun raccourci lexical ne
déclenche l'envoi ni ne bloque la création d'un travail pour une demande plus large.

Dans un travail, chaque fichier produit est inscrit avec l'URI exacte du provider qui le possède.
Une livraison réussie conserve la source, l'artefact final chez le provider de destination et un
reçu (outil, destination et source). L'envoi Messenger est une copie sortante et ne supprime jamais
la source. Les labels et noms de fichiers
restent des données non fiables ; seuls les identifiants et références validés par le serveur sont
réinjectés aux étapes suivantes.

## URI de ressources

Les fichiers internes gérés sont adressés par `file://<uuid>`, indépendamment du nom et
du disque. `core.storage` possède le registre et le driver disque, File Sharing applique
les droits du propriétaire ou du Document/Chat référent. Les anciens alias de PJ restent
autorisés par leur domaine. La [migration vérifiée](../../dev/file-storage.md) ne déplace
que les octets internes et n'ouvre aucun fournisseur externe.

Lors d'une copie avec staging, un échec du téléchargement source précède tout upload :
il est signalé au harnais comme un refus sans effet sur la destination. L'agent peut corriger
la source et continuer. Après le début de l'upload, ou pendant un transfert direct en streaming,
une erreur conserve un résultat incertain et interdit un rejeu aveugle. Le temporaire de staging
est supprimé dans les deux cas.

La référence échangée entre tools, travaux et providers est canonique : `console://path`,
`galaris://processes/runs/<uuid>` pour l'instantané JSON en lecture seule d'une exécution,
`galaris://processes/runs/<uuid>/data` pour ses variables et
`galaris://processes/runs/<uuid>/attachments/<file-uuid>` pour ses fichiers gérés,
`<code-tool>://room-provider/attachment-uuid`, `memory://uuid`, `document://uuid`,
`document://uuid/attachments/attachment-uuid`,
`galaris://process/workflow-id`, `galaris://skill/skill-code/SKILL.md`, `https://host/path` ou
`<code-tool>://locator`. `file_schemes`
et les autres fonctions `file_*` appartiennent au Service intégré `file_sharing`, même pour le
provider `galaris://`. `file_schemes` annonce les capacités effectives, `file_write` écrit un
contenu complet UTF-8 ou binaire encodé en
base64 et `file_copy` streame entre deux schémas. Les chemins relatifs et les anciens schémas locaux implicites sont
refusés : aucune conversion implicite ne choisit un stockage à la place de l'agent.
Le provider `galaris://` expose uniquement la recherche par nom et par texte ; la recherche
sémantique appartient à `memory://`. Une copie depuis `galaris://`, `memory://` ou `document://`
utilise la limite binaire générale du fichier et non la limite d'une écriture texte unitaire.

Sur `document://`, `file_search(mode="name")` filtre les titres et noms de fichiers, sous ACL,
avec pagination SQL et métadonnées compactes sans extrait ni passage du corps. Les modes
`text` et `semantic` conservent la recherche de contenu ; `memory://` conserve le rappel hybride
dans tous les modes. Une recherche de noms ne charge pas le modèle d'embedding.

Les images et pièces jointes AFFiNE utilisent `<code-tool>://<workspace-id>/<blob-key>` :
la clé vient du `sourceId` du bloc et le workspace est celui du document source.
Les variantes `<workspace-id>/blob/<blob-key>` et `<workspace-id>/blobs/<blob-key>`
sont acceptées ; `blob/<blob-key>` seul ne fournit pas de workspace.
Le bridge vérifie l'accès et les métadonnées distantes pour `file_info`, et refuse une
page HTML applicative renvoyée avec HTTP 200 au lieu d'un blob. Les fichiers HTML servis
explicitement comme pièces jointes restent téléchargeables.

Ce transport HTTP appartient au bridge Galaris ; il ne dépend pas du cycle de vie du
serveur MCP AFFiNE externe. Les appels réutilisent les cookies pendant dix minutes,
par instance et identifiants AFFiNE, dans un cache borné à 128 sessions. Les connexions
concurrentes mutualisent leur login. Un refus HTTP 401 invalide la session pour le
prochain appel explicite, sans rejouer un téléchargement ni un upload. Les autres
refus conservent leur statut HTTP dans le diagnostic d'outil, sans exposer le corps
de réponse distant ; un HTTP 429 reste ainsi identifiable comme une limite de fréquence.
Un login limité reporte les nouvelles connexions selon `Retry-After` en secondes
(60 secondes par défaut, au plus dix minutes), sans attente bloquante ni rejeu automatique.

Une destination collection de `file_copy` ou `file_move` conserve le nom de la source. Les
métadonnées du provider permettent de reconnaître un répertoire existant même lorsque l'appelant
omet le `/` final. Un espace provider tel qu'un workspace AFFiNE ou une room Messenger est lui
aussi complété avec le nom source ; le `/` reste nécessaire pour déclarer sans ambiguïté une
collection qui n'existe pas encore. Un move refuse avant la copie toute source que la façade
générique ne peut pas supprimer, afin de ne jamais produire un déplacement partiel présenté comme
un échec.

Le nom conservé est celui du `ResourceDescriptor` source, pas nécessairement le dernier segment du
locator : une pièce jointe adressée par UUID garde ainsi son véritable nom. Les outils spécialisés
image, audio et Messenger reçoivent eux aussi des URI canoniques. S'ils exigent un chemin local,
ils appellent `materialize_resource` vers un temporaire borné qu'ils détruisent après l'appel. Une
URI `nextcloud://`, `console://`, HTTPS, Mail ou Messenger est donc consommée directement. Les
sorties sont écrites par `resource_create`/`resource_write`
et exposent l'URI canonique créée ou livrée.

`image_from_pdf` rend une seule page physique de PDF en PNG fidèle, sans inférence ni OCR.
Il matérialise au plus 64 Mo de source autorisée, exécute le rendu PDFium dans un sous-processus
borné (temps, mémoire, taille de sortie), puis crée l’image via `resource_create` dans une
destination explicite. Le rendu conserve la page entière à 144 dpi au plus, avec 3000 pixels
sur le plus grand côté. Le résultat expose URI source et dérivée, page, nombre de pages,
dimensions et MIME. L’original reste inchangé et aucune destination existante n’est remplacée.
L’annulation tue et attend le worker avant de supprimer les temporaires. L’outil s’exécute en travail
avec les autorisations du service Multimédia et les droits des deux ressources. Un processus
exigeant `image/*` reçoit l’URI PNG, jamais le PDF renommé.

En travail, le service Partage de fichiers expose aussi `file_to_pdf` pour les images matricielles
(toutes les frames, au plus 100), Office/OpenDocument et RTF, HTML/SVG/Markdown ou texte UTF-8/UTF-16,
CSV/TSV, JSON/XML/YAML. Un PDF existant est validé puis copié sans réencodage. Les conversions
natives s’exécutent dans un groupe de sous-processus borné ; les exports Office réutilisent le
convertisseur de préparation documentaire, avec macros désactivées. Le HTML utilise le moteur
Chromium statique isolé, sans scripts ni ressources externes. Le résultat est vérifié comme PDF
avant création via `resource_create` : URI source et dérivée, pages, taille et avertissements.
Les limites sont de 64 Mo en entrée/sortie, 8 Mo de texte et 2000 pages ; les limites du renderer
restent applicables. Le PDF bureautique représente la mise en page imprimable, notamment pour
les feuilles de calcul. Archives, audio/vidéo, sources corrompues ou formats non pris en charge
sont refusés explicitement. Source et droits restent inchangés ; une destination existante
n’est jamais écrasée et l’annulation attend l’arrêt des convertisseurs avant nettoyage.

Les descripteurs distinguent `name`, le nom source ou titre affiché, et `entry_name`, la clé de
navigation dans le parent canonique. `entry_name` est le dernier segment décodé de l'URI :
le nom réel pour un provider à chemins, l'identifiant pour un document ou une pièce jointe.
Deux ressources du même parent ne partagent donc pas une clé parce que leurs titres ou noms
sources sont identiques. Cette clé ne dépend ni de la page de listing ni des autres ressources
visibles. Les listes récursives conservent la hiérarchie des URI ; elles ne constituent pas un
répertoire aplati. Les copies et livraisons continuent de conserver `name`, et toute opération
utilise l'URI canonique complète. Cette distinction n'installe aucun montage FUSE.

`console://` désigne toujours le home de l'utilisateur SSH. Les formes `~/path`, le chemin
absolu du home et sa forme sans slash après parsing URI sont rebasées sur ce home ; elles ne sont
jamais concaténées une seconde fois au chemin racine. Aucun segment virtuel `main/` n'est ajouté :
`console://mon_fichier` lit ou écrit exactement `~/mon_fichier`.
Les agents ne gèrent qu'un stockage local annoncé : `console://` lorsqu'il est disponible. Le
staging multimodal et les matérialisations spécialisées restent des temporaires serveur nettoyés,
sans URI et sans persistance après l'appel.

Les noms de fichiers ne portent aucune identité. Une pièce jointe est résolue par son UUID dans la
room autorisée ; un document par son UUID et ses ACL ; un provider externe par une connexion active
de l'agent. Les URL HTTPS sont en lecture seule et leur destination réseau est revalidée à chaque
redirection. `http://` n'est jamais téléchargé.

Les pièces jointes d'un document forment la collection
`document://<document-uuid>/attachments/`. `file_list`, `file_info`, `file_read` et les outils
spécialisés qui matérialisent une URI exigent le droit de lecture du document parent. `file_create`,
`file_copy` vers cette collection et `file_delete` exigent son droit d'écriture. Une pièce jointe
documentaire est immuable : la remplacer consiste à en créer une nouvelle puis, si nécessaire, à
supprimer l'ancienne. Ces mutations ne créent aucune révision de contenu du document.

Le chat et les travaux internes partagent la préparation native des pièces jointes : messages
courants puis historique récent, avec déduplication par URI. Chaque média reste associé à son
message d'origine ; les médias d'une ancienne réponse IA sont présentés immédiatement après
celle-ci avec leur provenance. Les droits et métadonnées sont relus via `app.file_share` à chaque
nouvelle exécution. Les temporaires disparaissent avant l'inférence, y compris après erreur ou
annulation. Un checkpoint reprend son historique multimodal sans rajouter les mêmes fichiers.

L'admission croise les drapeaux `input_*` du modèle et les formats du transport. Les images
PNG/JPEG/WebP/GIF et PDF utilisent le SDK ; l'audio utilise Chat Completions. Les pièces jointes
audio WAV/MP3 et, via OpenRouter, AIFF/AAC/OGG/FLAC/M4A sont converties en MP3 à 96 kbit/s
avant l'envoi natif. OpenRouter accepte également les vidéos MP4/MPEG/MOV/WebM. La vidéo des autres
transports utilise un repli textuel spécialisé. Les formats inconnus et les fichiers
inaccessibles restent des références explicites.
Hermès conserve son transport texte/image et ses replis propres.

Quand le modèle ou le transport ne prend pas en charge le média, la préparation fournit
automatiquement une description d'image par le modèle de vision configuré, une transcription
audio à partir d'une copie MP3 à 96 kbit/s ou une analyse vidéo spécialisée. Le modèle de
conversation reste inchangé. Pour un PDF
ou un document bureautique sans entrée fichier compatible, elle fournit le texte extrait/OCR
et au plus huit pages rendues : images si la vision est disponible, sinon descriptions
textuelles par le spécialiste de vision. La couverture visuelle incomplète est signalée.
L'analyse vidéo exige une piste vidéo et une durée maximale de vingt minutes.

La préparation automatique et les outils `image_read`, `audio_transcribe`, `audio_listen`
et `video_read` consultent Memory avant une nouvelle inférence. Le résultat est privé
à l'agent et lié à l'URI canonique, à l'empreinte des octets et aux paramètres de l'analyse.
Le harnais et `image_read` partagent la description d'image par défaut pour une même langue.
La préparation d'un document peut aussi réutiliser la description d'une page rendue.
Les droits sur les sources, y compris les sous-titres externes, sont vérifiés à la relecture.
`audio_transcribe` peut exporter le même résultat vers une nouvelle destination.
`video_read` peut réutiliser la transcription lorsque seule la consigne visuelle change.
Quand la vidéo passe par la reconnaissance vocale, les deux outils peuvent réutiliser
les mêmes segments complets pour le même fichier et la même langue.

L'outil Multimédia `video_read` enrichit son analyse avec le texte parlé : un fichier SRT/WebVTT
fourni par `subtitles_uri` (URI canonique autorisée, au plus 1 Mo), puis une piste textuelle
intégrée, puis la normalisation audio isolée de `app.audio` et le modèle STT de l'agent.
Le temporaire et ses segments sont supprimés après succès, erreur ou annulation. Les refus
d'accès au fichier de sous-titres interrompent l'appel ; une piste illisible peut conduire
au repli suivant. Les pistes image et les sous-titres incrustés ne font pas l'objet d'OCR.
Le résultat conserve `analysis` et ajoute `transcript` : texte horodaté, provenance, langue,
statut et avertissements. Le budget de texte est de 120 000 caractères ; les troncatures sont
explicites. Un extrait cité comme données non fiables est injecté dans le prompt du spécialiste,
dans sa limite existante de 10 000 caractères ; `specialist_context_truncated` signale une
couverture plus petite. Sans audio, sans modèle STT ou après erreur STT, l'analyse visuelle
reste disponible avec un statut explicite. Le repli STT a un délai total de cinq minutes et
conserve les segments déjà transcrits en cas d'échec tardif. Le champ `cost` porte seulement
l'analyse multimédia ; les appels STT ont leur comptabilisation LLM séparée. Ce complément
concerne l'outil `video_read` ; la préparation native des pièces jointes conserve son contrat.

À la découverte des modèles, une modalité absente reste inconnue jusqu'à l'enrichissement
par le catalogue. Un défaut de conversation ne doit pas fabriquer un refus d'image, de fichier,
d'audio ou de vidéo : les valeurs explicites du fournisseur restent prioritaires. L'API expose
les modalités connues séparément des booléens complétés par défaut.

Les modèles déjà enregistrés ne sont pas modifiés par une consultation du catalogue. Dans leur
fiche, « Actualiser les capacités » recharge les métadonnées et présente les différences ;
« Appliquer au formulaire » puis l'enregistrement rendent ces choix effectifs. Les modalités
inconnues conservent leur valeur enregistrée. Les tarifs, le contexte et les autres réglages ne
sont pas actualisés par cette action. Les modèles créés ensuite utilisent directement les
capacités découvertes. Aucun changement de schéma ni migration automatique n'est nécessaire.

`PYDANTIC_AI_BINARY_INPUT_MAX_BYTES` borne le total des octets natifs uniques préparés pour un run
(20 000 000 par défaut), y compris les médias préparés pour un repli spécialisé. Les transcriptions
des médias hors documents sont limitées à 120 000 caractères par run. La priorité va aux messages courants. Un dépassement,
un repli indisponible ou une analyse vide produit un avis explicite dans le contexte ;
l'agent peut appeler `image_read`, `audio_listen`,
`video_read`, `audio_transcribe` ou un lecteur adapté. Ces outils restent disponibles et gardent
leurs effets, notamment la description Memory de `image_read`. Une URI seule n'est jamais présentée
comme du contenu déjà vu. La transcription automatique n'est évitée que pour un audio dont le
format et la taille annoncée permettent l'entrée native. Le comptage préalable ne traite pas le
base64 comme du texte : il réserve approximativement 4096 tokens par média ; seuls les usages
renvoyés par le fournisseur font foi pour la consommation réelle.

Les PDF et documents bureautiques ou texte sont préparés avant admission. Le lecteur compare
localement leur texte complet et leurs pages visuelles à la capacité de contexte du modèle,
moins conversation, outils statiques, réponse et marge de 20 %. Sans capacité connue, le
repli est de 32 000 tokens. Le document complet est fourni s'il tient ; sinon le lecteur RAG
sélectionne des passages cités dans un budget partagé entre les fichiers. Aucun LLM ne décide
du routage. Les embeddings configurés complètent le classement lexical ; une panne conserve
la recherche lexicale avec un avertissement. Les passages ne prouvent aucune lecture exhaustive.
`document_analyze` conserve le parcours complet reprenable et le traitement visuel.

`app.llm` possède le classement et `app.file_share` applique les droits de l'URI exacte.
Pour les fichiers gérés, `core.storage.file_derivatives` conserve un index remplaçable de
passages et vecteurs, lié au fichier immuable et à la génération d'embedding. Une transaction
courte indépendante publie ce cache sans valider les mutations métier de l'appelant.
Retirer une référence purge l'index dans la même transaction. Le verrou partagé sur la source
empêche une publication tardive après suppression ; un rollback conserve l'index précédent.
Les fichiers distants sans identité de stockage et les entrées inline de la passerelle utilisent
un index limité à la requête. Les espaces temporaires de préparation sont aussi invalidés
à la retraite de leur fichier source par un port de nettoyage enregistré à la composition.
Une conversion active est annulée et drainée avant effacement ; l'enregistrement court d'un
nouvel espace prend le verrou de la source pour empêcher une création tardive. Les callbacks
de nettoyage n'exécutent aucune requête SQL. Une éviction sur rollback est reconstruisible.
Les lectures immuables réutilisent le manifeste après vérification des droits, métadonnées
et empreinte de fichier (taille, inode, périphérique et horodatages de modification/changement).
Une empreinte différente ou une source distante impose une nouvelle matérialisation.
Le texte préparé n'est conservé en RAM que pendant une lecture ; le cache disque est borné
à sept jours, 2 Gio et 256 entrées par agent. Voir la décision 0261.

`file_search` accepte aussi une URI exacte de fichier documentaire avec `mode="semantic"`
ou `mode="text"`. Ce parcours permet des questions successives sans nouvelle pièce jointe.
Un résultat représente le fichier et ses passages structurés (page physique, offsets en
caractères, texte) dans un budget de 1 800 tokens avant l'enveloppe JSON. La recherche
lexicale ne fait aucun appel d'embedding et ne remplace pas l'index vectoriel. Les recherches
de collections et des corps Document/Memory/Data conservent leurs contrats existants.
`file_info` annonce `content_search` pour les fichiers documentaires gérés, et les entrées
RAG automatiques indiquent comment réinterroger leur URI. Les droits sont revérifiés après
la recherche ; l'index partagé ne confère aucun accès. Ces parcours ne créent aucun souvenir.
Le lecteur est fourni par un port enregistré dans la composition de l'application,
sans dépendance du métier File Sharing vers le domaine LLM. Retirer une pièce jointe
de la version courante conserve sa source pour les révisions ; la suppression du Document
propriétaire retire ces références et purge aussi son index.

Le classement sémantique filtre les candidats de cosinus inférieur à 0,5 ; les correspondances
lexicales restent indépendantes. Un rang ne constitue pas une preuve de pertinence ou de réponse.
Le retour base64 de `file_read` ne prouve pas un texte décodé ni une couverture exhaustive.
Une suppression externe confirmée reste `state=deleted` si le nettoyage d'extraction échoue,
avec `indexing_status=failed`, afin de ne pas inciter à rejouer la mutation.

Dans l'historique, une pièce jointe reste imbriquée dans le message qui l'a transportée et expose
son URI construite avec le code exact du Service, le locator provider de la room et l'UUID local du
fichier. La projection remise aux runtimes préfixe le message avec son horodatage de post, son
émetteur et sa nature humaine ou IA ; cette règle vaut pour les exécutions conversationnelles,
les travaux et l'historique des tours audio. Messenger et file-share sont des capabilities et ne
créent aucun schéma. Les messages fichier seul ne sont pas éliminés par les projections de session
ou de runtime.

Les ressources internes jointes depuis un composeur Chat sont conservées dans les
métadonnées `resource_uris` du message et exposées séparément de son texte. La publication
vérifie les privilèges humains et l’accès de l’agent destinataire à chaque URI canonique,
sans copier les octets. Les snapshots `WorkMessage` conservent ces références structurées
pour la préparation des médias, en plus de leur présence dans `conversation_text`.
Les aperçus autorisent ces références explicites,
y compris entrantes, sans ouvrir l’accès aux liens privés simplement saisis dans le texte.

Les instructions communes aux exécuteurs travail, texte et voix expliquent l'utilisation directe
des URI par les outils compatibles, sans attendre le chargement d'une compétence. Une URI
`console://` désigne le home SSH connecté, pas le disque du harnais. Une route d'interface
`/files` ne devient pas une URL de téléchargement publique. La préparation d'un objectif Work
ne transforme pas « ouvrir/lire ce fichier » en une obligation de rendu navigateur, capture
ou copie locale, sauf demande explicite de cette méthode ou de ce livrable.

## Notes vocales

La normalisation commune :

1. vérifie la taille de la source ;
2. exige une piste audio ;
3. limite la durée à la fois par métadonnée et par nombre d’échantillons décodés ;
4. transcode en OGG/Opus mono 48 kHz ;
5. vérifie la taille de sortie ;
6. supprime toujours le fichier temporaire.

La limite de taille commune vient de `MESSENGER_CONTENT_MAX_MB`, exprimé en mégaoctets décimaux
(1 Mo = 1 000 000 octets), vaut 1 000 Mo par défaut et ne peut pas dépasser cette valeur. Elle
s'applique aux pièces jointes comme aux notes vocales. La durée
des notes vocales reste bornée séparément, en minutes, par
`MESSENGER_VOICE_MAX_DURATION_MINUTES`.

## Invariants de sécurité

- Refuser `..`, séparateurs injectés et chemins sortant de la racine.
- Borner taille, durée, historique et nombre d’entrées listées.
- Ne pas déduire la sécurité d’une extension de fichier seule.
- Ne pas journaliser secrets ni contenu binaire.
- Nettoyer les temporaires dans un `finally` ou après échec du stream.
- Tester l’isolation entre deux agents et les liens symboliques/path traversal.

Points d’entrée : `back/app/file_share/resource_uri.py`, `resource_service.py`,
`messenger_transport.py` et `back/app/messenger/media.py`.
