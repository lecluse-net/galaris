# URI de ressources et façade de fichiers

## Contrat canonique

`app.file_share` est le système de fichiers virtuel de Galaris. Toute référence durable ou
échangée entre tools utilise une URI canonique :

```text
<scheme>://<locator>
```

- Une URI explicite est obligatoire. Les chemins relatifs et tout ancien schéma local implicite
  sont refusés à l'entrée.
- Le schéma d'une intégration est exactement le `Service.code` connecté à l'agent.
- Un code de Service portant file-share ou Messenger est en minuscules et respecte
  `[a-z][a-z0-9+.-]*`.
- Les protocoles réseau/Web usuels (`http`, `https`, `file`, `ftp`, `sftp`, `ssh`, `ws`, etc.),
  les codes système et les schémas natifs ou futurs sont réservés et interdits comme codes de
  Service externe.
- Les locators sont NFC, utilisent `/`, encodent les segments et refusent contrôles, `..`, query
  et fragment. Seules les URL Web peuvent porter une query ; elle n'est jamais persistée dans
  le Working Set.

## Schémas natifs

| Schéma | Forme | Propriétaire |
|---|---|---|
| `console://` | `console://path/file.ext` | home SSH de la console |
| `memory://` | `memory://uuid` | souvenir gouverné, lecture générique |
| `document://` | `document://uuid`, `document://uuid/attachments/`, `document://uuid/attachments/attachment-uuid`, `document://folders/`, `document://folders/uuid/` | document révisé, ses pièces jointes et collections de répertoires autorisés en lecture seule |
| `data://` | `data://uuid`, `data://uuid/attachments/attachment-uuid` | document Données JSON, droits et historique de `app.document` |
| `file://` | `file://uuid` | fichier interne indépendant enregistré par `core.storage` |
| `https://` | URL publique sans credentials ni fragment | source Web en lecture seule |
| `galaris://` | `galaris://work/<uuid>`, `galaris://text/<uuid>`, `galaris://voice/<uuid>`, `galaris://goal/<uuid>`, `galaris://goal_cycle/<uuid>`, `galaris://topic/<uuid>`, `galaris://processes/<code>`, `galaris://processes/runs/<uuid>`, `galaris://skill/<skill-code>/<path>` | projections métier JSON en lecture seule ; fichiers de skills administrables sous autorisation |

Une collection finit par `/` ou n'a pas de locator, par exemple `document://` ou
`nextcloud://Shared/`. `http://` est parsé afin de produire une erreur explicite, mais son accès
est désactivé. Les URL HTTPS refusent les hôtes locaux, privés et non publics, y compris après
redirection.

La racine `console://` est toujours le home de l'utilisateur SSH. Un locator qui répète ce
home, avec ou sans slash initial, est rebasé avant accès afin de ne jamais produire
`/home/user/home/user/...`.
Lorsque `console://` est disponible, il est l'unique stockage local annoncé par `file_schemes` et
la destination locale par défaut des outils image et audio. Sans console, aucun stockage local ni
destination par défaut n'existe : l'appelant fournit l'URI exacte d'un provider writable. Les
matérialisations techniques sont des temporaires serveur nettoyés et ne deviennent jamais des URI.
Ne pas entretenir deux copies sans besoin explicite ; après un transfert, réutiliser l'URI rendue.
Le Service intégré `console` porte `file_share_config.service = "console"` comme marqueur de
capacité. Ce provider reste natif : il est résolu vers la connexion SSH active et n'est pas ajouté
une seconde fois à la liste des providers connectés.

## Opérations MCP

Toutes ces fonctions sont enregistrées sous le Service intégré `file_sharing`, quelle que soit l'URI
manipulée. `galaris://` reste un schéma/provider et n'attribue pas les fonctions au Service
`galaris`.

`file_schemes` décrit les capacités effectives. `file_list`, `file_info`, `file_search`,
`file_read`, `file_create`, `file_write`, `file_append`, `file_edit`, `file_copy`, `file_move`, `file_rename` et `file_delete`
acceptent des URI et rendent du JSON contenant les URI canoniques. Les limites de pagination,
lecture et écriture sont imposées par le serveur.

`file_rename(uri, name, expected_lock_version=...)` change le titre d'un Document ou Dataset
sans modifier son URI, son contenu, ses révisions de contenu, ses pièces jointes ni ses droits.
Le jeton `lock_version` vient de `file_info` ; `revision` ne protège que le contenu.
Pour un fichier mutable à chemin, le renommage conserve le parent et rend la nouvelle URI,
sans remplacement d'une entrée existante. Les titres pilotés par un Goal restent protégés.

`file_create` crée une nouvelle ressource et renvoie son URI canonique complète. `file_write`
remplace une ressource existante ; son contenu est soit UTF-8, soit encodé en base64. `file_read`
détecte le texte et renvoie les petits binaires en base64 ; les gros binaires sont passés par URI à
un outil spécialisé ou copiés vers la console quand elle existe.
`file_list("document://folders/")` découvre les répertoires autorisés. Pour un nom fourni par
l'utilisateur, utiliser `file_search(uri="document://folders/", query="Entreprise", mode="name")`
en remplaçant le nom d'exemple. La recherche accepte les noms partiels sans distinction de casse ;
suivre `next_cursor` et lever toute ambiguïté entre homonymes avant de choisir l'URI retournée.
Pour `document://folders/<uuid>/`, `file_read` rend un JSON hiérarchique valide contenant au
plus 200 placements lisibles par page, sous-répertoires et sous-documents compris. Les offsets
comptent ici les éléments (`offset_unit=item`), avec `next_offset` pour continuer ; ce budget
fixe remplace `max_chars` et le JSON n'est jamais coupé. Les `children` sont imbriqués et les
`continuations` rattachent les enfants des pages suivantes aux `parent_key` / `parent_uri`
déjà lus. Une clé de placement distingue les classements multiples. Le contenu documentaire
reste lisible séparément par son URI. Après une réorganisation concurrente, reprendre à zéro.
Pour citer le répertoire, transmettre son URI en conversation ou enregistrer un lien titré
dans `blockquote.galaris-link-card` dans un Document. Le rendu fournit l'icône ; ne pas copier
les documents de la branche ni embarquer les octets de l'icône. Le lien n'accorde aucun droit.
`file_edit` remplace une plage inclusive de lignes UTF-8 (blocs pour les documents HTML).
`file_read`, `file_write` et `file_edit` acceptent aussi un `selector` facultatif quand le
format prend en charge l’opération. Le format résout le sélecteur et valide le résultat.
Les offsets de lecture s’appliquent à la sous-partie. Pour un Document, la révision protège
le contenu entier et les opérations sélectionnées appliquent aussi la portée Documents.
Dans une carte mentale, lire `/nodes` pour découvrir les identifiants, sélectionner un
identifiant pour lire ou remplacer un nœud, ou `<id>/body_html` pour cibler son HTML.
`file_edit` avec `/nodes` applique un lot de commandes de branches fourni en JSON dans `content`.
`file_create(path="data://", name=..., content=...)` crée un Dataset JSON indépendant.
Le document Données possède son contenu, ses droits, son historique et ses pièces jointes.
Le JSON reste libre et valide après chaque écriture. L'ancien `document_type="dataset"` dans
`document://` reste un accès de compatibilité limité aux alias vérifiés. Les définitions de processus
appartiennent à Processus. `file_list` découvre les définitions lisibles sous `galaris://processes/`
et les exécutions sous `galaris://processes/runs/`. `file_read` utilise l’URI exacte.

`file_list` borne une page à 500 entrées. Les collections `galaris://` renvoient un
`next_cursor` lorsqu'une page suivante existe ; le client le repasse sans l'interpréter dans le
paramètre `cursor`. Les requêtes domaine utilisent cet offset avant leur `LIMIT`, afin de ne jamais
charger toute une collection de travaux ou de rounds en mémoire.

`file_copy` est l'unique primitive de copie persistante inter-provider. Une destination collection
conserve le nom fourni par `file_info` sur la source, même lorsque le locator source est un UUID ou
un identifiant provider opaque. Une collection existante est reconnue par les métadonnées du
provider même si l'appelant a omis le `/` final ; un espace provider tel qu'un workspace AFFiNE ou
une room Messenger complète pareillement la destination avec le nom source. Le `/` final reste
nécessaire pour déclarer sans ambiguïté une collection qui n'existe pas encore. Un move
inter-provider est une copie suivie d'une suppression autorisée ; si la
suppression échoue, l'erreur indique explicitement que seule la copie a réussi.

Les consommateurs spécialisés de fichiers utilisent la même façade. `image_read`, les attachments
de `image_generate`, `audio_listen`, `audio_transcribe` et les envois de fichiers Messenger acceptent directement
toute URI lisible annoncée par `file_schemes`. Ils matérialisent les octets dans un temporaire borné,
valident le type utile, puis suppriment toujours ce temporaire. Une copie locale préalable est
donc une erreur de protocole sauf si une seconde ressource persistante est explicitement demandée.
Leurs destinations acceptent pareillement une URI writable et leurs résultats exposent l'URI
canonique effectivement créée ou livrée.

`galaris://` expose notamment `work/`, `text/`, `voice/`, `goal/`, `process/`,
`calendar/`, `contact/` et `agent/`. Les URI existantes de `goal_cycle/` restent lisibles.
La lecture de `skill/` suit les droits d'usage des packages et les modifications suivent
la portée du Service Compétences (`skills`). `galaris://skill/<skill-code>/` liste le package et
`galaris://skill/<skill-code>/<path>` adresse un fichier, par exemple `SKILL.md`.
`text/` et `voice/` sont deux vues filtrées des `ConversationRound` canoniques ; une même UUID
n'est exposée que dans la collection correspondant à son média.
`galaris://goal/<uuid>/cycles/` fournit aussi les cycles d'un Goal. `file_list`, `file_search`,
`file_info` et `file_read` appliquent les ACL du domaine ; `file_copy` permet d'exporter une
projection JSON. `process/` expose uniquement les workflows affectés à l'agent et les adresse par
leur `workflow_id`, identique à celui des outils `process_*`. Les fichiers d'un skill utilisateur
supportent create, write, append, edit, copy, move et delete dans les limites génériques ;
`SKILL.md` reste obligatoire, validé et non supprimable, et les skills système ne sont jamais
modifiables. La projection `galaris://contact/<uuid>` accepte aussi `file_write` et `file_edit`
sur `display_name` et `coordinates` avec le `expected_etag` lu dans la ressource.
Les opérations génériques Contact suivent les droits du propriétaire. La délégation de carnet
s'exerce avec les outils du Service Contact.

Les opérations génériques ne suppriment jamais un souvenir, un document ou une pièce jointe de
messagerie. Une pièce jointe documentaire peut être supprimée par son URI lorsque l'agent possède
le droit d'écriture sur le document parent. Copier un texte vers `document://` crée un document ;
copier vers `document://<uuid>` exige `overwrite=true` et une autorisation d'édition. Copier vers
`document://<uuid>/attachments/` crée une pièce jointe immuable en conservant le nom de la source.
La collection et ses éléments sont lisibles dès que le document parent l'est ; création et
suppression exigent son droit d'écriture.

Messenger et file-share sont des capabilities d'un Service, jamais des schémas. Une pièce jointe
utilise `<service.code>://<room-locator>/<file-uuid>`, par exemple
`nextcloud://talk-token/<file-uuid>` ou `telegram://-10042/<file-uuid>`. Le locator de room est
celui du provider et l'UUID du fichier reste l'identité durable locale. Un Service qui porte les deux
capabilities, comme Nextcloud, sélectionne Messenger lorsque le premier segment désigne une room
connue de cette connexion ; les autres chemins utilisent son transport file-share.

## Working Set et sécurité

Le Working Set conserve les URI, pas les octets. Une écriture/copie réussie inscrit la ressource ;
un move rend la source obsolète ; un delete la marque `stale`. Une copie vers un provider externe
inscrit l'artefact final et un reçu de livraison avec source et destination canoniques.

Ne jamais résoudre soi-même une URI en chemin hôte ou URL avec credentials. Traverser la façade
publique `app.file_share`, qui applique ACL du domaine, connexion active de l'agent, normalisation,
stream borné, politique d'overwrite et validation SSRF.
