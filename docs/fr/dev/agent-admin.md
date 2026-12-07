<p align="right"><strong>Français</strong> · <a href="../../en/dev/agent-admin.md">English</a></p>

# Agent

Le service intégré **Agent** (`agent`) regroupe l’annuaire et l’administration. Chaque agent
reçoit une connexion active en mode `usage`, avec `agent_list`, `agent_get`, `team_list`
et `team_members`.
Les commandes d’administration exigent une portée d’équipe ou globale déléguée par un humain
dans **Configurer → Services & connexions → Connexions**. L’assistant **Galaris** proposé
par l’installation reçoit la délégation globale à sa création. Les synchronisations suivantes
conservent les réglages de chaque connexion.

L’annuaire `agent_list(offset=0, limit=50)` retourne du JSON compact : `items`
(identifiant, URI du profil, code, nom et aperçu du poste), `count`, `offset`, `limit`,
`has_more` et `next_offset`. Chaque page reste sous 4 000 caractères pour conserver
toutes ses entrées lors du compactage ordinaire de l’historique. Le budget peut réduire
le nombre d’entrées sous `limit` (1 à 500) : poursuivre avec `next_offset` jusqu’à sa
valeur nulle, plutôt que déduire la fin depuis `count`. Les profils détaillés et leurs
modèles se lisent avec `agent_get`. L’ordre suit les noms puis l’identifiant ; après une
création, suppression ou modification de nom concurrente, recommencer l’inventaire.

Les réponses liées à un agent exposent `agent_id` à partir du profil, de l’appartenance
ou de la connexion concernée. Une entrée d’annuaire conserve son champ `id`. Dans
`team_members`, une personne a `agent_id: null` et garde son identifiant utilisateur.
Les titres et groupes partagés ont aussi `agent_id: null`. `agent_get` renvoie le JSON
avec `agent_id` et le texte détaillé dans `profile`.

## Délégation et droits

Chaque appel vérifie la connexion et l’autorisation effective de la fonction, puis les
droits actuels du responsable humain actif de l’appelant. Ce responsable définit le
périmètre des cibles ; `AGENT_MANAGE_ALL` l’étend à tous les agents. Aucune identité HTTP
n’est nécessaire et aucun rôle sélectionné dans une requête HTTP ne remplace cette délégation.

| Opérations | Droits du responsable, en plus de la connexion et de la fonction |
|---|---|
| Toutes | `AGENT_EDIT` |
| Services et connexions | `CONNECTION_EDIT` |
| Lecture des équipes et groupes | `TEAM_ACCESS` |
| Appartenances | `TEAM_ACCESS`, `TEAM_MEMBERS_EDIT` |
| Création/modification/suppression des groupes | `TEAM_ACCESS`, `TEAM_EDIT`, `AGENT_MANAGE_ALL` |
| Création/modification/suppression des civilités | `AGENT_MANAGE_ALL` |
| Changement de responsable | `AGENT_MANAGE_ALL` |
| Blocages du harnais | `WORK_EDIT` |

L’appelant ne peut ni se supprimer ni changer son propre responsable. Les connexions
des services système sont protégées. Les connexions donnant des pouvoirs administratifs
sont modifiables uniquement par les humains : Agent ne peut pas s’auto-attribuer des
droits, déléguer Agent à un autre agent ou activer un autre Service administratif.
La cible d’une connexion est résolue côté serveur. Une révocation bloque aussi les appels
sur un serveur MCP déjà monté ; la découverte se recalcule avec les droits courants.
La [décision 0148](../../../project/decisions/0148-agent-admin-delegation.md) fixe ce contrat.

## Catalogue

| Domaine | Fonctions |
|---|---|
| Agents | `agent_create`, `agent_update`, `agent_delete`, `agent_options` |
| Avatars | `agent_avatar_set`, `agent_avatar_delete`, `agent_avatar_generate` |
| Appartenances | `agent_team_list`, `agent_team_set` |
| Services | `agent_service_list` |
| Connexions | `agent_connection_list`, `agent_connection_get`, `agent_connection_create`, `agent_connection_update`, `agent_connection_delete`, `agent_connection_params_set`, `agent_connection_param_delete`, `agent_connection_function_list`, `agent_connection_function_set` |
| Harnais | `agent_harness_get`, `agent_harness_set`, `agent_harness_reset`, `agent_harness_status`, `agent_harness_action`, `agent_harness_logs`, `agent_harness_blockers` |
| Civilités | `agent_title_list`, `agent_title_create`, `agent_title_update`, `agent_title_delete` |
| Groupes partagés | `agent_group_list`, `agent_group_create`, `agent_group_update`, `agent_group_delete` |

Les listes ont `skip=0`, `limit=50`, avec un maximum de 500. La création exige explicitement
un responsable et commence avec le harnais interne. Le code permanent et le harnais ne
se modifient pas avec `agent_update`. Omission et valeur nulle sont distinctes ; les champs
éditoriaux restent du HTML. Les réponses décrivent l’effet persisté et les URI disponibles.
Les erreurs MCP incluent un objet `error` avec `kind` et une référence technique, sans secret.

Les paramètres utilisent le stockage chiffré existant ; les lectures masquent les secrets
et distinguent configuration locale, valeur héritée et valeur imposée. Les autorisations
de fonctions sont locales (`default`, `enabled`, `disabled`, `ask`) et ne modifient pas les règles
globales. Un couple agent/Service ne possède qu’une connexion. La suppression des groupes
détache le groupe historique et révoque les accès associés ; une civilité référencée ne
peut pas être supprimée, y compris lorsqu’un agent archivé la référence encore.

Les harnais utilisent les workflows de sélection, de nettoyage et de blocage existants.
Dans l’API HTTP, `GET /api/agents/drivers` expose le transport et la disponibilité.
Une création accepte le code d’un harnais embarqué disponible dans `agent_driver`.
Pour une fiche existante, `PUT /api/harnesses/agents/{id}` accepte `driver_code` pour un
harnais embarqué et `harness_id` pour un harnais du catalogue.
L’outil MCP `agent_harness_reset` peut recevoir le `driver_code` d’un harnais embarqué disponible.
Sans ce paramètre, il rétablit Pydantic AI.
Une action n’est admissible que si le fournisseur et l’état courant la proposent.
Les résultats distinguent `completed`, `in_progress` et `error`. Les logs sont bornés
à 5 000 lignes, 2 000 caractères par ligne et 200 000 caractères au total, avec expurgation
des credentials et chemins. Les travaux bloquantes sont référencées par URI complète ;
aucune commande d’arrêt de travail n’est fournie.

## Portrait généré

Seule `agent_avatar_generate` disparaît lorsque l’usage image du profil effectif de
l’appelant n’est pas configuré avec un modèle produisant des images, un fournisseur actif
et les credentials requis par son profil fournisseur. Ce contrôle local ne vérifie pas
la validité des credentials auprès du fournisseur.
Un profil hérité convient ; le modèle de chat ou celui de l’exécuteur ne sert jamais de repli.
La disponibilité est réévaluée à la découverte et à l’appel, même dans une session conservée.

Le portrait utilise le prénom, le nom, le genre de la civilité et la personnalité
de la cible. Le HTML est lu comme texte descriptif et reste inchangé en base. Les instructions
facultatives, au plus 4 000 caractères, précisent apparence, cadrage ou ambiance.
Elles déterminent aussi le style, y compris un portrait humain réaliste ; aucune apparence
non humaine n’est imposée. Via le service Agent, la régénération remplace l’avatar existant après succès. Avant de conclure à une fonction indisponible,
l’agent consulte `services_list` et distingue le catalogue autorisé du contexte courant.

Dans la fiche agent, **Générer un avatar** ouvre une modale de consignes facultatives.
La génération commence uniquement après validation dans cette modale et utilise le profil
LLM par défaut de l’installation. Les consignes restent saisies après une erreur pour permettre
une nouvelle tentative ; annuler avant validation ne déclenche aucun appel fournisseur.

`agent_avatar_generate` appelle directement le service utilisé par `image_generate`,
attend l'image et l'enregistre. La réponse contient `status="success"`, `registered=true`,
l'URI de la cible. Aucun Process ni job de processus n'est créé.
Avant enregistrement, les droits, le responsable, le profil et la date de modification de l'agent
sont revérifiés. Une erreur fournisseur, une révocation ou une modification concurrente
conserve l'état courant ; la fonction ne resoumet pas automatiquement la génération.
DbAdmin purge les anciennes définitions `agent_admin:<agent>:avatar` et leurs exécutions,
jobs et événements, après résolution de leurs éventuelles travaux d'attente.

`agent_avatar_set` lit une URI canonique autorisée avec `app.file_share` dans un temporaire
borné, ensuite nettoyé. Upload, URI et génération partagent le décodage réel JPEG/PNG/GIF/WebP,
la limite de 15 Mio et les limites de dimensions (16 millions de pixels, 8 192 par côté).
Avant chaque enregistrement, le module Agent applique l’orientation EXIF puis convertit
l’image en JPEG optimisé (qualité 85), avec un maximum de 500 × 500 pixels, proportions
conservées, sans recadrage ni agrandissement. La transparence devient un fond blanc,
les animations utilisent leur première image et les métadonnées EXIF sont retirées.
Cette conversion s’applique au POST HTTP, aux URI et aux portraits générés.
La date `agents.updated_at` est explicitement actualisée à chaque écriture d'avatar,
même identique, avec l'horloge PostgreSQL. Elle protège aussi contre un avatar remplacé
puis restauré dans une même transaction. Toute modification intermédiaire de l'agent
empêche la publication d'un portrait en attente ; les anciens snapshots sans cette date
sont également refusés. Les lecteurs UI utilisent cette date pour charger le nouvel avatar
à la réouverture, sans colonne de révision dédiée.
Une réponse d'un ancien chargement de la liste ne peut pas retirer un portrait courant ;
son URL temporaire est libérée.

## Vérification

`back/app/agent/tests/test_agent_admin.py` vérifie le parcours CRUD sans contexte HTTP,
le périmètre, les protections des connexions, les 34 fonctions, la révocation et la disponibilité
image sur un serveur monté, ainsi que la génération directe sans Process et ses issues d’échec.
Il exerce aussi le transfert URI réel derrière une frontière fournisseur synthétique,
le nettoyage des temporaires et le parcours MCP des harnais avec travaux bloquantes.
`e2e/specs/agent-admin.spec.mjs` exerce l’API et l’UI assemblées avec un fournisseur synthétique :
création, génération, remplacement, réouverture par navigation Vue sans rechargement,
civilité renommée et refus après révocation.
Ces tests ne mesurent pas la qualité photographique d’un fournisseur réel.

Commandes : `make tests ARGS='app/agent/tests app/connection/tests app/harnesses/tests app/services/tests app/image/tests app/process/tests core/team/tests'`,
`make tests-e2e ARGS='agent-admin.spec.mjs --project=chromium'`, `make typecheck`,
`make docs-prepare`, `make architecture-check`. DbAdmin supprime l'ancienne colonne de
révision d'avatar avec `make sync-db` en développement.

### Recette avec un fournisseur réel

Recette réalisée en développement le 2 octobre 2026 avec OpenRouter authentifié et
`google/gemini-3.1-flash-image`, via le serveur MCP HTTP réel et les réponses humaines
à l'API d'autorisation. Deux portraits photographiques fictifs ont été générés et enregistrés
en 10,797 s puis 10,317 s, en JPEG de 500 × 500 pixels sans métadonnées EXIF.
Les cheveux argentés, les lunettes et la veste verte de la cible sont visibles ; ses champs
HTML sont conservés et le modèle utilisé est celui de l'appelant.
Le remplacement et la réouverture par navigation Vue sont vérifiés sur ordinateur et mobile,
avec comparaison de l'empreinte du portrait affiché à celle du JPEG enregistré.

Aucun appel fournisseur avant accord ni après refus, et aucun
appel supplémentaire au rejeu des continuations terminées. Le compte fictif a été désactivé,
ses agents archivés et ses jetons révoqués après recette. Un message
`WebSocket closed without opened.` est observé pendant la connexion ; aucun échec API ni
erreur navigateur n'est observé sur le parcours du portrait. Cette recette qualifie le
fournisseur image derrière MCP ; elle ne qualifie pas les quatre SDK de harnais avec
leurs propres modèles distants et ne constitue pas un déploiement.

Pour renouveler la recette après configuration humaine des credentials image de l'appelant :

1. Utiliser un appelant et une cible entièrement fictifs ; activer Agent pour l'appelant
   et vérifier que la génération est disponible.
2. Donner à la cible une civilité et un profil HTML descriptif distincts de ceux de l'appelant,
   puis demander un portrait photographique avec `agent_avatar_generate`.
3. Attendre la réponse `registered=true` ; vérifier le modèle image de l'appelant,
   les traits décrits de la cible et la conservation de ses champs HTML.
4. Vérifier le portrait dans l'UI après navigation et réouverture, puis son remplacement
   par une deuxième génération réussie.
5. Ne pas resoumettre automatiquement un appel interrompu ; publier uniquement
   les conclusions techniques et mesures agrégées, sans profil réel ni capture individuelle.

Réception : portrait photographique exploitable, persisté par un fournisseur authentifié
et visible à la réouverture. Les garanties synthétiques de suivi, remplacement, conflits
tardifs et révocation ne prouvent pas la qualité photographique du fournisseur.
