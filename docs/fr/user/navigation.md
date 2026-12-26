<p align="right"><strong>Français</strong> · <a href="../../en/user/navigation.md">English</a></p>

# Se repérer dans Galaris : menus, écrans et parcours

Le **Tableau de bord** utilise `DASHBOARD_ACCESS`. Les **Contacts** utilisent
`CONTACT_ACCESS` ou `CONTACT_EDIT`, indépendamment des souvenirs. Les onglets de **Rôles &
autorisations** suivent leurs droits propres : privilèges, rôles et affectations peuvent être
consultés ou administrés séparément. Un onglet non autorisé ne charge pas ses catalogues.

Dans **Utilisateurs**, les affectations de rôle et les équipes apparaissent sous les champs
du compte selon vos droits. Pour un nouveau compte, ajoutez les affectations et les équipes,
puis cliquez sur **Créer** pour tout enregistrer ensemble. Pour un compte existant, les ajouts,
les retraits et le choix du rôle **Par défaut** sont appliqués immédiatement. Ce rôle est
activé à la prochaine connexion et apparaît aussi dans **Mon profil**.

Les onglets Fournisseurs, Modèles disponibles et Modèles utilisés suivent leurs droits
propres. Les réglages de Préférences se délèguent aussi par fonction. Le
[guide des privilèges](../admin/privileges.md) détaille les droits et les périmètres ;
changer de rôle peut donc changer les onglets et les actions disponibles.

**Connaissances → Documents** regroupe les types Texte et Données. Le filtre de type retrouve les documents JSON. Voir le [parcours Données](datasets.md).

Ce guide aide à trouver une fonction dans l’application. La
[carte des menus générée depuis le frontend](../architecture/generated/navigation.md)
donne les libellés exacts, routes, descriptions et conditions d’accès de la version livrée.
Les chemins ci-dessous sont relatifs à votre instance Galaris.

Pour comprendre les jalons, les plans, les questions et les reprises, consulter le
[guide des travaux](work.md).

Le [client Windows/Linux](desktop.md) reprend ces mêmes menus avec des onglets et une session
propre à chaque serveur HTTPS. Son installation et ses mises à jour sont distinctes de celles du serveur.

## Retrouver un travail et intervenir

L’accueil utilisateur regroupe vos équipes, les agents que vous pouvez contacter et des liens
vers les espaces ouverts à votre rôle. Cliquez sur un agent pour consulter sa fiche. Les travaux,
leurs attentes, erreurs et commandes de reprise se consultent dans **Superviser → Activité →
Travaux**. Les autorisations restent dans **Superviser → Permissions**.

Les recherches se font dans les écrans concernés : Documents, Discussion, Activité, Objectifs,
Fichiers et Mémoire. La page Welcome (`/welcome`) propose **Réaliser votre première mission**
après la configuration, pour préparer une demande et suivre son document.
Voir le [guide de découverte](README.md).

Pour le rôle Administrateur, Welcome reste l’accueil par défaut jusqu’au clic sur
**Configuration terminée — ouvrir l’accueil**, même si l’instance est préconfigurée. Après
confirmation, l’accueil administrateur regroupe les conversations non lues, les indicateurs de
consommation et **Activité récente**. La confirmation est propre à votre compte. `/welcome`
reste disponible pour les étapes que votre rôle permet de consulter.

Dans **Services → Connexions**, **Périmètres et autorisations** ouvre Permissions pour l’agent filtré,
ou propose d’en sélectionner un. **Actualiser les outils** recharge les catalogues des services
connectés et reconstruit leur index de recherche. Le bilan reste affiché après l’opération,
y compris en cas d’actualisation partielle. Un échec permet de réessayer sans perdre la liste.

Lors de l’acquisition Dream, une information complémentaire peut enrichir un souvenir personnel
modifiable en conservant son contenu, ses mots-clés et ses sources. Une contradiction reste un
souvenir distinct relié au précédent ; elle n’efface pas l’ancienne information. Une modification
concurrente bloque l’enrichissement sur sa révision périmée. Les documents et projections gérées
ne sont pas enrichis par cette opération. Consultez les contenus, sources et relations dans Mémoire
pour examiner les informations et les corriger selon vos droits.

Lors de la première ouverture d'un onglet ou d'un éditeur, un indicateur de chargement
peut apparaître brièvement. Le reste de la page reste utilisable. Si le chargement échoue,
**Réessayer** relance l'ouverture sans recharger la page ni effacer les saisies en cours.
Une erreur persistante laisse la vue en échec ; les autres actions restent accessibles.

Les catalogues et les préférences affichent l'échec de leur propre chargement : une autre
action réussie ne masque pas ce diagnostic. Utilisez **Réessayer** dans la bannière concernée.
Dans Discussion, le détail d'un travail reste ouvert quand les messages se synchronisent ;
changer de conversation le ferme.

Les arborescences de données regroupent les branches de plus de 100 entrées en
répertoires virtuels numérotés, avec une icône de dossier compressé cyan. Dépliez la
tranche souhaitée pour afficher ses éléments. Les très grandes collections ajoutent
des niveaux de regroupement. Les fichiers des Skills et les dossiers Mail restent accessibles
directement, sans regroupement numéroté. Le navigateur de fichiers (`/files`) affiche aussi
les répertoires réels directement et charge la suite au défilement.

## Ouvrir les menus

La page **À propos** (`/about`) présente la version, les fonctionnalités et une rubrique
**Technologies et remerciements** : logos, rôles et liens vers les principaux projets
utilisés, dont LibreOffice et VS Code via code-server. Le bouton **Licence** ouvre les
informations de licence de Galaris et les notices tierces disponibles.

Une fois connecté, utilisez la barre latérale à gauche. Si elle ne montre que des icônes,
dépliez-la avec le bouton menu. Sur un écran de moins de 1024 pixels CSS de large,
le bouton menu de la barre supérieure ouvre le tiroir de navigation. Les sections restent
les mêmes ; leur visibilité dépend du rôle actif et des fonctions disponibles.
Le logo de la barre latérale mène à l’accueil `/`.

Le menu du compte s’ouvre en cliquant sur votre nom ou avatar, en haut à droite.
Il regroupe le profil, les tokens API personnels, la langue, le thème, les affectations
permettant de changer de rôle et la déconnexion. Le rôle affiché sous le nom permet de
vérifier le contexte courant. Les préférences personnelles de langue et de thème sont
distinctes des **Préférences** d’administration de l’instance.

## Les sections principales

Les documents, fichiers, pièces jointes, objectifs, travaux et sujets proposent aussi leurs
actions au clic droit. Au clavier, placez le focus sur l’élément ou l’un de ses contrôles,
puis utilisez **Maj+F10**. Les commandes disponibles
dépendent de vos droits et de l’état de la ressource ; les confirmations restent applicables.
Dans Documents, le bouton **…** des dossiers et documents ouvre aussi ce menu. **Copier
l’URL du dossier** ou **Copier l’URL du document** copie la référence de la ressource.
Les messages et les éléments de la liste des conversations du Chat conservent le menu du navigateur.
Le menu des travaux du Chat permet aussi de déplier ou replier le travail sans ouvrir sa fiche.
Dans les menus contextuels, les sous-menus s’ouvrent au survol et restent ouverts pendant le passage du pointeur vers
leurs commandes. Le clic, le toucher et le clavier restent disponibles ; un sous-menu voisin
remplace le précédent.
Un clic ou un toucher hors du menu ferme immédiatement toute sa chaîne de sous-menus,
y compris dans sa zone d’origine ou dans un contenu embarqué. L’élément cliqué reste utilisable.

En mode développement uniquement (`APP_ENV=dev`), la rubrique **Développeurs** apparaît juste
après **Administrer**, au même niveau. **Développeurs → Référence graphique**
ouvre `/graphic-reference`. Cette page réunit la palette Solaire, les contrôles de
formulaire, les boutons, une mini-modale intégrée et sa version ouvrable, les dossiers
ouverts/fermés avec leurs tailles, la navigation, les séparateurs redimensionnables,
les états, les contenus et les éditeurs. Les interactions utilisent des données fictives
et ne sauvegardent rien. Le changement de thème est temporaire et le bouton Réinitialiser
rétablit les exemples. Le tableau des glyphes propose une recherche, les illustrations
embarquées et les catalogues d’icônes de documents ; l’inventaire des composants indique
leurs fichiers consommateurs. Les icônes personnelles des utilisateurs ne sont pas chargées.
La route est exclue des constructions des autres environnements.

**Développeurs → Inventaire des outils** (`/tool-inventory`) présente les
services intégrés de Galaris et leurs outils natifs. La recherche porte sur les
services et les noms d’outils. Chaque ligne indique l’ouverture en conversation,
l’autorisation logicielle par défaut et la règle du service si elle a été définie.
Chaque service présente l’activation prévue pour une connexion automatique,
les paramètres, leurs défauts logiciels et les valeurs configurées au niveau du
service. Le périmètre par défaut et les choix possibles sont visibles pour les
services qui déclarent `services.management_scope`.
Les valeurs secrètes sont masquées. La consultation nécessite `SERVICE_ACCESS` ou
`SERVICE_EDIT`.

| Section | Ce qu’on y trouve |
|---|---|
| **Configurer** | Fournisseurs & modèles, Agents, Services & connexions, Compétences |
| **Agir** | Discussion, Objectifs, [Gestion de projet](project.md), Processus |
| **Connaissances** | Documents, Fichiers, Mémoire, Agenda, Mails, Contacts, Sujets |
| **Superviser** | Tableau de bord, Activité, Consommation, Dream, Permissions, Journal des échecs |
| **Administrer** | Préférences, Laboratoire, Console, Utilisateurs & Droits, Plugins |
| **Développeurs** (mode dev uniquement) | Référence graphique, Inventaire des outils |

Dans la documentation technique, « Chat » correspond au menu **Discussion**,
« travaux » à l’onglet **Travaux** d’**Activité**, « Topics » à **Sujets**
et « Lab IA » au **Laboratoire**. Ces termes désignent les mêmes domaines ; ils ne sont
pas autant de menus supplémentaires.

## Agenda et Mails

**Connaissances → Agenda** (`/calendar`) s’ouvre sur **Moi**, même sans agent.
Le même sélecteur donne accès aux agendas de vos agents et au suivi de leurs travaux.
Les vues Mois, Semaine, Jour et Planning sont disponibles pour tous ces agendas.
La consultation demande `CALENDAR_ACCESS` ou `CALENDAR_EDIT`. La modification demande
`CALENDAR_EDIT`. La création de connexions reste dans Services & connexions.
Voir [Agenda et lancements de travaux](calendar.md). L’ancien lien `/connection/calendars`
ouvre le même espace.
L’entrée Agenda se trouve juste sous Mémoire.
[Connaissances → Mails](work.md#mail-journal) s’ouvre sur `/mail`. L’ancien lien `/connection/mail` y redirige.
La consultation demande `MAIL_ACCESS` ou `MAIL_EDIT`. Décider un envoi
demande aussi `PERMISSION_DECIDE` et le statut de valideur désigné.

## Fournisseurs, modèles et agents

**Configurer → Fournisseurs & modèles** (`/llm`) propose :

| Onglet | Usage | Lien direct |
|---|---|---|
| Fournisseurs | Configurer les services de modèles et consulter leur catalogue | `/llm?tab=providers` |
| Modèles disponibles | Gérer les modèles exposés à Galaris | `/llm?tab=models` |
| Modèles utilisés | Affecter les modèles par profil et définir les profils principal et de secours par défaut | `/llm?tab=usage` |

Les tarifs d’entrée, de sortie et de lecture du cache des modèles configurés sont
actualisés chaque nuit vers 3 h, dans le fuseau horaire de l’installation. Dans la
fiche d’un modèle, désactivez **Actualiser les tarifs chaque nuit** pour conserver
des prix manuels ou négociés. La fiche présente la source et la date de chaque tarif
importé. L’API du fournisseur est prioritaire, avec complément par models.dev pour
le même fournisseur et l’identifiant exact du modèle. Une valeur absente reste
inchangée ; un tarif explicitement nul est conservé comme zéro. En cas d’échec,
les derniers prix et leurs dates sont conservés, avec une nouvelle tentative après
30 minutes. Un arrêt est rattrapé au redémarrage. Les coûts historiques ne sont pas
recalculés. La fraîcheur dépend des informations publiées par les sources.

La configuration d’un fournisseur s’enregistre automatiquement après un test de connexion
réussi, à chaque modification lorsqu’il est actif et que les champs requis sont remplis,
ainsi que lors de sa désactivation, même si des champs sont incomplets. Les modifications
d’un fournisseur déjà inactif restent en brouillon jusqu’à un test réussi ou un enregistrement
manuel. En cas d’erreur d’enregistrement, la saisie est conservée ; utilisez **Enregistrer**
pour réessayer.

Les champs de clés API restent masqués pendant la saisie et ne proposent pas d’icône œil.
Les clés enregistrées sont chiffrées et ne sont jamais réaffichées : le champ vide porte
l’indicateur fixe `**********`. Le libellé reste visible en petit à l’intérieur du champ.
Laissez-le vide pour conserver la clé, ou saisissez une
nouvelle clé pour la remplacer. Le petit bouton de suppression dans le champ demande une
confirmation puis supprime la clé enregistrée. Supprimer une clé obligatoire désactive le
fournisseur ; supprimer une clé facultative conserve son état. Ce fonctionnement est commun
à la clé des modèles et à la clé de gestion facultative d’OpenRouter.

**Superviser → Consommation** affiche **Mes limites d’utilisation** dans un bloc dédié.
Cliquez sur **Modifier mes plafonds** dans ce bloc si votre rôle le permet. Les autres comptes
figurent dans un tableau à trois colonnes de plafonds. Une cellule vide indique une utilisation
illimitée. Les jauges du menu ouvrent cette page.
[Limites d’utilisation de l’inférence](usage.md)

Dans la configuration d’un fournisseur compatible, **Consommation et crédits** affiche les
limites remontées par le service : fenêtres et crédits supplémentaires ChatGPT, crédits ElevenLabs, consommation de clé
Mammouth AI et OpenRouter, soldes DeepSeek et crédits SunoAPI.org. Ces données s’actualisent
automatiquement toutes les cinq minutes tant que le panneau est ouvert. **Actualiser les limites**
relit le service sans génération. Le panneau précise si les chiffres concernent le compte
entier ou la clé API ; ils incluent ses usages hors de Galaris. Une jauge apparaît seulement
lorsqu’un plafond permet de calculer un pourcentage. Les montants conservent leur unité,
les zéros et les dépassements ; une erreur peut être retentée. Les quotas de l’application
Mammouth sont distincts de ses crédits API. OpenRouter affiche uniquement le montant restant,
sans jauge ni pourcentage calculé sur les achats cumulés. Sans clé de gestion, ce montant
concerne le budget disponible pour la clé API ; le solde global nécessite une clé de gestion.
Le champ **Clé de gestion (facultative)** permet
d’enregistrer cette seconde clé, chiffrée en base, sans remplacer la clé API des modèles.
Le lien **Créer une clé de gestion OpenRouter** ouvre la page dédiée du fournisseur.
Cette clé dispose de droits administratifs et Galaris l’utilise uniquement pour lire les
crédits et la consommation du compte. Une clé déjà enregistrée reste masquée ; une nouvelle
saisie la remplace, et **Supprimer la clé de gestion** rétablit le montant restant pour la clé API.
La clé ElevenLabs doit autoriser
**User → Read** pour consulter l’abonnement. Une donnée absente reste inconnue.
Le catalogue **OpenAI — ChatGPT** propose une variante **Fast** pour chaque modèle dont
le compte connecté annonce ce mode. Ajoutez-la comme un LLM distinct, puis affectez-la
aux usages souhaités ; le modèle standard reste disponible séparément. La variante Fast
conserve les capacités et le réglage de raisonnement du modèle d’origine, avec une consommation
d’abonnement plus élevée. Un refus explicite de ce mode par OpenAI reste visible comme une erreur.

Dans **Configurer → Fournisseurs & modèles → Fournisseurs → OpenAI — ChatGPT**, chaque
connexion apparaît dans sa propre carte. **Ajouter une connexion** permet de choisir un
**Utilisateur** ou de laisser le champ vide pour attribuer la connexion plus tard. Il ne peut
y avoir qu’une connexion par utilisateur. Les personnes autorisées à modifier les fournisseurs
peuvent cliquer sur **Connecter le compte** avant ou après avoir choisi l’utilisateur. Le code
OpenAI peut être transmis au titulaire. Modifier ou effacer le champ **Utilisateur** ne
déconnecte pas le compte. Tant que ce champ est vide, la connexion ne sert à aucun appel.
Chaque carte affiche sa propre consommation dès que son compte est connecté, même sans
titulaire ou lorsque la connexion est désactivée. Le réglage **Connexion active** se gère
sur chaque carte.
**Supprimer** retire la connexion sans supprimer les modèles configurés. Les utilisateurs
peuvent aussi connecter leur compte depuis **Mon profil → Mon abonnement ChatGPT**.
**Actualiser les connexions** relit les changements depuis une autre session.

Le réglage **Appels simultanés** s’applique à toutes les connexions ChatGPT prises ensemble.
Il est indépendant des quotas de chaque abonnement et sa valeur 0 signifie sans limite Galaris.

Pour ChatGPT, le solde des crédits supplémentaires apparaît en crédits, sans jauge, à côté
des fenêtres de l’abonnement. Un solde nul reste affiché ; un montant absent ou un accès
illimité n’est pas présenté comme zéro. Ces crédits sont distincts des crédits de l’API OpenAI.

La configuration Fireworks AI n’affiche aucun panneau de solde ou de consommation,
car le solde prépayé ne peut pas être lu avec la clé API.
La [disponibilité par fournisseur](../dev/provider-quotas.md) distingue les lecteurs intégrés
des API nécessitant une intégration ou des droits supplémentaires.

Dans **Fournisseurs → Ressources disponibles**, la liste **Type de ressources** conserve
les icônes et filtre le catalogue du fournisseur. **Documents / PDF** présente les modèles
de chat déclarant les fichiers en entrée et le texte en sortie. Ajoutez un modèle, puis
affectez-le à **Modèle d’analyse de document** dans **Modèles utilisés**. Si les métadonnées
du fournisseur sont incomplètes, un modèle compatible peut manquer à cette liste.

Chaque onglet utilise ses droits : `LLM_PROVIDER_ACCESS`/`LLM_PROVIDER_EDIT` pour les
**Fournisseurs**, `LLM_MODEL_ACCESS`/`LLM_MODEL_EDIT` pour les **Modèles disponibles**, et
`LLM_PROFILE_ACCESS`/`LLM_PROFILE_EDIT` pour **Modèles utilisés**. L’écran choisit un onglet
autorisé, y compris après un changement de rôle. Les catalogues de sélection en lecture seule
ne donnent pas le droit de modifier les fournisseurs.

### Créer un agent

Pour vérifier les profils existants avant une création assistée, l’agent dispose de
`agent_list` : il doit suivre toutes les pages de cet annuaire compact, puis utiliser
`agent_get` pour lire les fiches pertinentes. Une page courte ne signifie pas que la
liste est terminée ; le curseur de continuation indique la suite.

L'assistant **Galaris** proposé à l'installation porte un avatar dédié : un G bleu et vert
sur un fond de réseau étoilé.
Son [guide de connaissance produit](../admin/product-knowledge.md) est chargé automatiquement
dans ses réponses texte et voix par tours, et ses travaux internes, sous ses droits existants.
Vous pouvez personnaliser ou supprimer son avatar ; les mises à jour conservent votre choix.
Le renommage ou la suppression de cet assistant ne déclenche pas sa recréation lors d'une mise à jour.

**Configurer → Agents** (`/agent`) contient les onglets **Agents**, **Équipes** et
**Civilités**, selon les droits. **Agents** affiche les agents dont vous êtes le manager
et ceux de vos équipes. La vue **Tous les agents** rassemble ces fiches quand plusieurs
onglets d’équipe sont disponibles. Pour créer un agent, ouvrez l’onglet **Agents**, puis
**Nouvel Agent**. Pour modifier un agent existant, ouvrez sa fiche depuis la liste.
Les onglets de cette fiche ne sont pas les onglets de la page : ils regroupent notamment
le général, les modèles et le MCP selon les droits. Le choix du moteur des travaux appartient
à la fiche de l’agent. Elle s’affiche dès l’ouverture ; les sélecteurs se chargent ensuite.
Dans **Général**, le choix du harnais suit les champs d’identité.
Le mode **Harnais interne + Claude Agent** est sélectionné par défaut.
Rig traite les tours de conversation ordinaires et les appels simples au modèle.
Claude Agent exécute les travaux agentiques et les sessions `@deep` avec un modèle Anthropic compatible.
Chaque harnais externe configuré et actif apparaît sur sa propre ligne.
Pour changer de harnais, attendez la fin des travaux actifs. Si seuls des travaux
en pause bloquent le changement et que vous pouvez les modifier, le dialogue
vous propose deux choix. **Annuler** les conserve. **Terminer les travaux et
continuer** les marque en erreur et invalide leurs demandes d’accord en attente
avant l’enregistrement du changement.
Pour créer ou remplacer le portrait, cliquez sur **Générer un avatar**, saisissez les
consignes souhaitées dans la modale (apparence, style, cadrage), puis validez la génération.
Un portrait humain réaliste peut être demandé. L’avatar actuel est conservé en cas d’échec ;
les consignes restent disponibles pour réessayer. Ce bouton exige un modèle image configuré
dans le profil LLM par défaut et une fiche enregistrée.
Les profils et les voix sont actualisés à l’ouverture de **Modèles**. L’administration des harnais se trouve dans
**Administrer → Préférences → Harnais** (`/params/harnesses`). Les entrées de harnais
dépendent du catalogue serveur : utilisez le lien affiché, sans inventer leur identifiant.

Le serveur Rust utilise Rig et Claude Agent. Les endpoints OpenAI Messages exploités indépendamment restent configurables dans **Administrer → Préférences → Harnais → Harnais externes**.
Dans l’onglet **Harnais interne**, un seul formulaire règle les limites communes aux deux moteurs embarqués.

Dans **Modèles**, choisissez le **Profil principal** et, si nécessaire, un
**Profil secondaire (secours)**, puis enregistrez la fiche. Un principal vide suit le
profil courant. Le sélecteur secondaire propose **Profil de secours par défaut (nom)**
si l’instance en a un, ou **Aucun profil de secours** sinon. Un profil secondaire explicite
est prioritaire. Affectez un modèle différent au même usage dans le profil de secours.
[Configurer le profil de secours par défaut](README.md#fallback-profile-setup)

En cas de défaillance admissible du fournisseur, le harnais interne peut basculer vers
le profil de secours en conservant les résultats des outils déjà exécutés.
La fiche de l'appel dans **Superviser → Activité → Activité LLM** indique le motif de la bascule.
Un harnais externe passant par la gateway Galaris bénéficie du secours avant la publication
de sa réponse ; un flux déjà transmis conserve son fournisseur. Les modèles choisis
explicitement par l'API de profils et la voix native suivent leurs contrats propres.

Pour déléguer cette administration à un agent, activez sa connexion optionnelle **Agent**
dans **Services & connexions**. Elle est active par défaut à la création de l’assistant **Galaris** ;
une désactivation ultérieure est conservée. Ses 31 fonctions restent limitées aux droits et au périmètre de
son responsable humain. Le portrait généré utilise le modèle image de l’appelant ; attendez
la confirmation d’enregistrement, puis rouvrez la fiche de la cible.
Voir le [contrat Agent](../dev/agent-admin.md) pour les connexions, équipes et harnais.
À l’enregistrement d’un avatar d’agent, l’image est convertie en JPEG et réduite à
500 × 500 pixels au maximum, en conservant ses proportions, sans agrandir les petites images.

Dans la fiche d’un agent enregistré, **Général → Générer un avatar** crée un avatar à partir
de ses noms, du sexe renseigné dans sa civilité, de sa personnalité et de sa fiche de poste.
La forme et le style sont libres, avec une nature d’agent IA visuellement identifiable.
Le canevas reste carré, sans masque ni recadrage circulaire.
Le bouton apparaît uniquement si le **profil LLM par défaut** dispose d’un modèle image
actif et configuré. Enregistrez les modifications de la fiche avant la génération.
Galaris demande un avatar de 1024 × 1024, adapte les dimensions au modèle, puis enregistre
le résultat comme les autres avatars. Une erreur conserve l’avatar
précédent ; toute modification de l'agent pendant la génération empêche son remplacement,
y compris un avatar remplacé puis restauré.

## Outils, connexions et compétences

**Configurer → Services & connexions** (`/services`) sépare trois besoins :

| Onglet | Usage | Lien direct |
|---|---|---|
| Services | Consulter les Services et leurs fonctions | `/services` |
| Connexions | Configurer les connexions associées aux agents | `/services?tab=connections` |
| Autorisations | Administrer les règles d’accès aux services et fonctions | `/services?tab=authorizations` |

Dans **Connexions**, les connexions des agents historisés sont masquées. Les paramètres
s’actualisent après l’enregistrement et à chaque retour dans l’onglet. Les filtres
s’appliquent à la liste chargée ; si son chargement échoue, utilisez **Réessayer**.
**Filtrer par agent** propose les agents de vos équipes et ceux dont vous êtes responsable.
Le tableau affiche les connexions correspondantes. Pour un agent de votre équipe confié à
un autre responsable, **Consulter la connexion** ouvre une fiche en lecture seule avec
l’agent, le service et l’état. Les paramètres et les actions de gestion sont réservés au
périmètre de gestion.

Sur la ligne d’une connexion, **Permissions** affiche son **Périmètre de gestion**. Pour un
service système sans onglet **Configuration**, comme **Travaux**, c’est aussi là qu’il se modifie.
Le rôle actif doit permettre de modifier les connexions et de gérer tous les agents. Pour
**Travaux**, gardez **Personnel** pour limiter la gestion à ses propres travaux et à ceux que
l’agent a demandés. **Délégation de travaux** est un réglage distinct, sur **Équipe** par défaut.
Ces deux choix restent propres à la connexion et indépendants des autorisations de fonction.

Les connexions Console que vous gérez signalent dans la liste un `galaris-exec` absent
ou à mettre à jour. Si la vérification SSH échoue, `galaris-exec` apparaît comme non vérifié.
**Installer ou mettre à jour galaris-exec** est disponible directement dans la configuration SSH.
Le paquet inclut VS Code pour ouvrir les dépôts de l’agent dans la discussion.

Quand vous lancez un Travail avec votre agent et **Harnais interne + Claude Agent**, la Console
peut exécuter des commandes sur le compte SSH configuré. Par défaut, ouvrez le
détail de la demande d’autorisation pour vérifier la commande et son répertoire
avant de répondre. Un refus empêche l’exécution. Avec `galaris-exec` v2 ou v3,
l’agent peut suivre une commande longue dans ce Travail. La lecture de la
sortie est activée par défaut. L’envoi de texte et l’arrêt demandent un accord.
Si le résultat d’une commande se perd, vérifiez l’état de la machine avant de
demander à l’agent de recommencer.

Dans **Services**, **Services internes à Galaris** regroupe les définitions intégrées protégées par le
logiciel. Les Services créés ou importés restent dans **Services personnalisés**, y compris
lorsqu’ils utilisent un bridge dédié comme Nextcloud ou AFFiNE. Le nom du bridge ne
détermine pas l’origine du Service. n8n n’est pas créé comme Service standard ; une ancienne
entrée n8n est conservée comme Service personnalisé avec ses références de processus.

Dans **Autorisations**, seules les connexions des agents non historisés sont proposées.
Chaque fonction dispose des colonnes **Global (tous)** et **Cette connexion**,
avec les choix Activé, Désactivé et Sur demande. La colonne sélectionnée indique la règle applicable.
Choisir un mode global remet la connexion de cet agent en héritage, sans retirer les exceptions
des autres agents. La sauvegarde suit vos choix successifs et signale les erreurs.

Le bridge Grav a été retiré. Il n'est plus proposé dans la configuration du partage de
fichiers ; les anciennes configurations Grav sont refusées comme service inconnu.

Pour les providers de fichiers compatibles et la Console SSH, **Indexation des fichiers**
utilise par défaut **Uniquement les fichiers déjà connus**. Les fichiers et répertoires
retournés par les listes et recherches `file_share` deviennent des fiches privées dans
Memory ; Dream peut ensuite enrichir les fichiers pris en charge. Le mode
**Découverte et indexation** confie aussi le parcours à Dream : un répertoire
par travail, sans LLM, quand Galaris est disponible. **Préférences > Dream > Reparcours des
fichiers** règle l'actualisation périodique, chaque lundi à minuit par défaut.
Les réglages existants, y compris une désactivation explicite, restent conservés. Voir le
[parcours d’indexation](../admin/service-administration.md).

Dream regroupe les copies identiques d'un fichier **par agent**, grâce au SHA-256 de ses
octets complets. La fiche commune conserve les différents emplacements et un résumé partagé.
Elle conserve aussi une URL principale de visualisation, stable lors de la découverte
d'une copie et actualisée si la source est déplacée ou supprimée.
Dans une fiche ou le détail d'un fichier du graphe, **Emplacements du fichier** donne accès
aux miniatures et au téléchargement de l'original, ainsi qu'à l'aperçu plein écran pour
les formats disposant d'un lecteur. Les droits de
chaque source restent applicables ; une copie modifiée ne remplace pas les autres.

Dans la définition d’un Service personnalisé, chaque paramètre de connexion peut recevoir un
libellé, une description et une valeur par défaut. Pour un texte ou un entier, **Ajouter un
choix fixe** permet de définir les valeurs proposées et leurs libellés : le formulaire affiche
alors une liste déroulante. Le code technique reste visible sous le libellé. Ces contrôles sont
communs aux connexions des agents, aux paramètres globaux et au test MCP. Sans choix définis,
la saisie reste libre ; les mots de passe restent masqués. Les choix et libellés sont conservés
lors de l’export et de l’import YAML.

Pour déléguer la gestion du catalogue et des connexions, activer explicitement **Services**
et suivre le [parcours d’administration déléguée](../admin/service-administration.md).
L’assistant Galaris reçoit cette connexion active lors de sa création initiale ; une
désactivation ultérieure est conservée.
Le candidat MCP se prépare depuis **Services → Nouveau service → Tester la connexion** ; seul
sa référence temporaire est transmise à l’agent, les secrets restent côté serveur.

Les demandes d’autorisation décrivent l’action proposée, les paramètres à vérifier et la portée
de la décision. Les Objectifs, les manipulations de fichiers et les commandes des harnais
ont des intitulés métier. La liste de **Permissions** permet aussi de rechercher ces intitulés.
Pour un e-mail, vérifiez les destinataires, les copies et copies cachées, l’objet, le message
et les pièces jointes du mail préparé. Sa version HTML est disponible en texte source.
La description et le suivi proposés pour un Objectif conservent leur mise en forme dans
**Permissions** et dans les nouvelles demandes du **Chat**. Dans **Permissions**,
**Détails techniques** permet de consulter les paramètres JSON.
Une notification abrégée le signale : ouvrez la demande pour lire le contenu complet.

Une demande d’autorisation pour une fonction MCP configurable, par exemple `topic_create`,
propose **Autoriser cette action**, **Refuser cette action**, **Toujours autoriser cette
fonction** et **Toujours interdire cette fonction**. Les choix permanents mémorisent la décision sur la connexion de cet
agent, quels que soient les paramètres des futurs appels. Les autres fonctions conservent
leurs règles. Pour redemander une confirmation, remettez la fonction sur **Sur demande** dans
les autorisations de la connexion. Les demandes suivent la langue du responsable (français,
anglais ou chinois), puis la langue par défaut de l’installation si son profil n’en définit pas.
Dans le Chat interne, la phrase « Réponse à… » des réponses par bouton suit la langue de
l’interface, y compris après réouverture ou changement de langue. Le titre de la demande
et le libellé du choix restent ceux de la demande d’origine. Après enregistrement d’une
réponse, la carte d’autorisation du **Chat** et la demande examinée dans **Permissions**
affichent uniquement le bouton choisi.

Pour une action locale d’un harnais OpenAI Messages compatible avec les demandes
d’autorisation, choisissez
**Toujours autoriser ce type d’action** ou **Toujours interdire ce type d’action**.
La décision concerne cet agent, ce harnais et le nom exact
de l’action, quels que soient ses paramètres, y compris dans les travaux suivantes. Par exemple,
autoriser `write_file` n’autorise pas l’exécution de commandes. Les autres demandes déjà en
attente restent à traiter ; un refus permanent bloque aussi les départs déjà approuvés.
Dans **Permissions**, **Décisions sur les types d’action des harnais** permet de retirer la décision.
Un changement de harnais, de configuration ou de
responsable exige un nouvel accord. Une révocation empêche les prochains départs ; une action
déjà commencée peut se terminer.
Le harnais interne est exclu de ce mécanisme d’accord par type d’action du harnais.

Pour les accès du navigateur, ouvrez la connexion **Navigateur** de l’agent. **Sites publics
autorisés** est le choix initial des nouvelles installations : les méthodes HTTP et WebSocket
publics passent sans accord par site, sous réserve des filtres et refus explicites. Les instances
existantes gardent leur politique ; un paramètre auparavant absent devient **Autorisation par site**.
Le réseau local est bloqué par défaut ; activez `allow_local_network` pour permettre une demande
de permission distincte. Le mode public ne donne aucun accès local.
Un blocage de configuration ne crée pas de demande d'autorisation : aucun bouton n'attend
votre réponse tant que ce réglage bloque l'accès. Les fichiers joints peuvent être lus par
leur URI source sans ouvrir leur page dans le navigateur.
Le filtre de destinations reste prioritaire. Répondez à la question dans la messagerie ou avec
les boutons du chat interne : accord et refus sont mémorisés par agent, type d’accès et origine
(domaine, protocole, port). Les GET publics ne posent pas de question avec les réglages par défaut.
Le choix **Toujours autoriser tous les sites** mémorise un accord pour tous les
domaines, protocoles, ports et chemins, avec les méthodes HTTP configurées et WebSocket,
pour cet agent. Les nouvelles destinations web ne demandent plus d’autorisation de site.
Les filtres, les refus explicites et les permissions distinctes du réseau local restent prioritaires.
**Toujours interdire tous les sites** mémorise le refus sur cette même portée : les méthodes
configurées et WebSocket sont bloqués sans nouvelle question, même en mode public autorisé.
Les méthodes qui ne demandent pas de permission, comme GET par défaut, conservent leur politique.
Les boutons **Autoriser et mémoriser** et **Refuser et mémoriser** restent limités au type
d’accès demandé. En mode **Autorisation par site**, supprimez l’accord « tous les sites » pour que
ces accès nécessitent à nouveau un choix. Revenir à ce mode ne crée aucun accord implicite. Les anciens accords limités à un seul site conservent cette portée.
**Superviser → Permissions** (`/permissions`) ouvre le tableau de bord d’un agent, sans onglets.
Choisissez l’agent, puis utilisez la recherche et le filtre d’état sur toutes les sections :
approbations en attente, Services et fonctions, types d’action des harnais, contacts et accès réseau.
La liste présente deux niveaux : chaque Service de l’agent, puis ses fonctions et prompts.
Les connexions désactivées restent présentes pour pouvoir les réactiver ; les Services sans connexion
sont exclus. Cette page propose uniquement l’activation et les autorisations, sans configuration
technique ni bouton de connexion. Les skills et les droits sur les ressources se gèrent sur leurs pages dédiées.
Examinez les demandes sans réponse, puis autorisez l’action, refusez-la ou choisissez
**Toujours autoriser** ou **Toujours interdire** lorsque ces options sont disponibles.
Le choix permanent porte sur la fonction de cette connexion, ou sur le type d’action de ce harnais
pour cet agent, quels que soient les paramètres et les travaux futures. Un changement de harnais,
de configuration ou de responsable rend la décision du harnais obsolète.
Les demandes d’accès réseau se traitent aussi ici.
Le filtre Agent s’applique à toute la page. Les demandes traitées quittent cette liste ; les demandes
d’action expirées n’y figurent plus. Une réponse ponctuelle ne crée aucune autorisation permanente.

Les sections affichent les autorisations, interdictions, valeurs par défaut et règles héritées.
Les connexions montrent la règle locale de `services.management_scope` et une bascule avec
les choix propres au Service. Un gestionnaire global disposant du droit de modifier les connexions
peut changer ce périmètre ou revenir à sa valeur par défaut. Ce réglage reste local à la connexion.
La section **Fonctions et prompts des outils** rassemble les fonctions de tous les Services connectés,
y compris celles interdites ou sur demande. Sélectionnez un Service dans la liste à gauche pour
voir ses fonctions et autorisations à droite. Les réglages de périmètre et d’activation sont
en tête de ce panneau. Sur mobile, la liste précède les détails du Service sélectionné.
La liste de gauche affiche tous les Services correspondants, sans pagination ni défilement interne.
Les compteurs **Autorisés**, **Interdits**, **Sur demande** et **En attente** filtrent toute la page ;
cliquez de nouveau sur le compteur actif pour revenir à tous les états. Ils remplacent le sélecteur
de décision et se combinent avec la recherche. Les fonctions à droite restent paginées à 50 éléments par défaut.
**Paramétrages personnalisés** affiche les règles de fonctions propres à l’agent sur ses Services actifs,
et les périmètres locaux, lorsqu’ils diffèrent de la règle héritée, ainsi que les décisions mémorisées
des harnais, contacts et accès réseau. Les règles globales sont exclues. Un Service désactivé compte
une fois au niveau de sa connexion ; ses fonctions ne sont ni listées ni comptées dans ce filtre.
Les demandes en attente sont alors masquées. **Réinitialiser les filtres** efface la recherche,
le filtre d’état et le filtre des paramétrages personnalisés, sans changer l’agent sélectionné.
Le nombre de paramétrages personnalisés correspond à la recherche courante, sur toutes les
pages, et reste disponible même lorsque ce filtre n’est pas activé.
Toutes les décisions utilisent des bascules multi-états avec la position courante présélectionnée.
Les boutons affichent des icônes comme les autorisations des skills : vert pour autoriser,
rouge pour interdire, orange pour demander ou attendre, gris pour hériter. Une infobulle
précise chaque choix ; double coche et symbole d’interdiction distinguent les décisions permanentes.
Pour une fonction, choisissez **Autoriser**, **Interdire**, **Sur demande** ou **Hériter**.
La sélection indique la règle locale ; l’état effectif tient aussi compte de l’activation du Service
et reste affiché séparément. Une erreur d’enregistrement conserve la sélection enregistrée.
**Sur demande** impose une approbation même si le réglage global est actif ; **Hériter** rétablit
la règle globale ou celle du logiciel. Les décisions mémorisées des harnais, contacts et accès réseau
peuvent aussi être modifiées ou retirées. Un catalogue externe indisponible affiche un avertissement
et conserve ses règles connues ; les types d’action des harnais jamais observés restent sur demande.
Les prochaines demandes suivent la
politique courante ; retirer un refus ne crée pas d’accord et ne rejoue aucune action bloquée.
Les traces techniques d’exécution restent conservées pour empêcher les doubles exécutions et permettre
la reprise des travaux ; cette page ne les présente pas comme des permissions.
Pour le navigateur, une action bloquée attend une nouvelle tentative après votre réponse ; les
formulaires ne sont pas resoumis automatiquement.

Pour donner la connaissance du produit à un agent, partez d’**Autorisations**, trouvez sa
connexion **Galaris**, puis suivez le [guide de connaissance produit](../admin/product-knowledge.md).
Une compétence fournit des instructions ; l’accès effectif aux fonctions dépend aussi
des Services et connexions autorisés.

**Configurer → Compétences** (`/skill`) contient **Compétences** (`?tab=skills`),
**Compétences personnelles** (`?tab=personal`), y compris les packages appris lors des rétrospectives, et
**Autorisations** (`?tab=authorizations`) avec le privilège `SKILL_ASSIGN`.
Cette dernière page gère l’affectation des compétences ; elle ne remplace pas les autorisations
des Services ni les rôles du compte humain.

L'onglet personnel permet de lire et modifier les packages des agents gérés, de les activer
ou supprimer, de changer leur propriétaire et, avec la gestion globale, de les convertir
entre personnel et générique. Le [guide des compétences](skills.md) précise les révisions,
les quotas et la délégation locale du Service `skills`. La gestion ne donne pas l'usage d'un
package personnel étranger.

Les nouvelles connexions Compétences sont actives par défaut avec le choix
**Usage + gestion de ses compétences personnelles** (`personal`) :
l'agent peut créer et entretenir ses propres packages sans modifier ni réaffecter les
compétences générales administrées. Les désactivations existantes et les
portées explicites restent prioritaires ; voir **Services & connexions → Connexions** pour les changer.

Ses colonnes **Global (tous)**, **Catégorie** et **Cet agent** proposent Actif/Bloqué et mettent
en évidence la règle applicable. La règle de catégorie concerne l’agent sélectionné.
Une exception de compétence pour cet agent prévaut sur sa règle de catégorie, puis sur le global.
Modifier une règle globale ou de catégorie conserve les exceptions plus spécifiques.
Dans le catalogue **Compétences**, **Désactiver pour tous** suspend un générique malgré ces
exceptions, y compris un package système. L'édition des compétences et la gestion globale des
agents sont requises ; fichiers, affectations et gestion MCP administrative sont conservés.

Les compétences fournies **Galaris**, **Galaris Lab** et **Connaissance de Galaris** sont
regroupées par défaut dans la catégorie **Galaris**. La synchronisation classe aussi les
compétences existantes sans catégorie, en conservant vos classements personnalisés.

## Discuter, suivre un travail et retrouver son résultat

Pour échanger avec un agent, ouvrez **Agir → Discussion** (`/chat`). Pour un objectif
durable, ouvrez **Agir → Objectifs** (`/goal`). Pour lancer un workflow prédéfini,
ouvrez **Agir → Processus** (`/process`). Les analyses de pièces jointes et de gros rapports
restent accessibles depuis la demande faite à l'agent et ne créent aucune entrée dans
ce catalogue de workflows. Le [guide utilisateur](README.md) explique
quand choisir une conversation, un travail ou un Goal.

Dans le formulaire d'un objectif, la **Fréquence** se règle en secondes, minutes, heures,
jours, semaines, mois ou années. Ces unités représentent des durées fixes : une semaine
vaut 7 jours, un mois 30 jours et une année 365 jours. Elles ne fixent pas une date dans
le calendrier ; les fenêtres horaires autorisées continuent de s'appliquer.

Sous **Qui supervise ?**, la section **Action à déclencher** propose les processus
accessibles à l’agent responsable. Choisissez un processus capable de démarrer avec ses
valeurs par défaut. Les cycles manuels et automatiques attendent la fin de son exécution,
consultable dans **Cycles** avec **Voir l’exécution du processus**. Le réglage par défaut
est **Pas de processus, lance un travail**.

Le **Prochain cycle** indique le premier horaire compatible avec la plage globale et
celle de l'objectif, une fois le délai écoulé. Les dates utilisent le fuseau du planning
affiché en haut de la page. Un cycle dû hors plage reste en attente jusqu'à l'ouverture ;
modifier les plages recalcule l'horaire annoncé. Si les plages ne se croisent pas ou que
le système est globalement pausé, aucun prochain horaire automatique n'est annoncé.
**Lancer un cycle maintenant** conserve son exception aux plages horaires.

La description d'un Goal est un simple texte HTML. Son suivi est un document non classé,
présent dans la liste Documents mais absent de l'arborescence tant que vous ne le classez pas.
Aucun dossier Objectifs n'est imposé. Les dossiers déjà créés gardent leur nom et se modifient
comme les autres dossiers, sans traduction ou renommage automatique.

Chaque nouveau travail de cycle reçoit le lien du document de suivi, à lire par pages selon
les besoins, ainsi que le résultat du cycle précédent. Le suivi reste modifiable ; aucun
modèle de monitoring ne le réécrit. Seul le LLM décisionnel du profil peut répondre
`CONTINUE` ou `STOP`. Sans ce modèle, les travaux continuent selon leur planning sans
clôture automatique. Un blocage ou une panne du monitoring ne met pas le Goal en pause.

Si l’agent vous pose une question pour un objectif, répondez dans le fil de discussion.
En cas d’ambiguïté, ajoutez la référence de la question à votre réponse. Le fil affiche un
accusé de réception, puis l’état constaté à la fin du cycle. Si le cycle initial a échoué,
Galaris transmet votre réponse au prochain cycle autorisé. Le message de suivi indique
si l’objectif est terminé ou demande encore du travail.
Les pauses humaines et les questions au référent conservent leur fonctionnement.

La page **Processus** affiche les processus métier internes. Les détails d'une exécution et son diagramme se chargent seulement
à l'ouverture de sa fiche ; vous pouvez fermer celle-ci pendant le chargement et la rouvrir.

Les traitements de **Processus** utilisent le moteur de leur définition affectée.
**Préférences → Processus** configure actuellement n8n ; les autres logiciels nécessitent
un bridge installé. Le [guide des moteurs externes](../dev/process-engines.md)
explique cette préparation à l'administrateur et au développeur.

L’accueil de **Discussion** présente toutes les conversations, comme la rubrique
**Conversations** de la fenêtre de chat, puis les agents. Les conversations anciennes et
sans message sont incluses, avec les mêmes filtres et la pagination habituelle.

Le canal interne se règle par agent dans **Services et connexions → Connexions**.
Modifiez la connexion **Chat**, puis le réglage **Canal interne**. Les messageries externes
utilisent leurs propres connexions.

Les outils MCP compatibles affichent leur tableau sous la réponse dans le Chat interne.
**Filtrer** ouvre le formulaire du service et actualise le tableau à la demande.
Sur ordinateur, ouvrez un Document Texte modifiable à côté du chat, puis choisissez
**Insérer dans le document**. Les lignes affichées sont ajoutées en HTML éditable,
avec le nom de la source. [Insérer un tableau MCP](documents.md#mcp-tables)

Pendant une réponse, **Mettre en pause** vous laisse le temps de rédiger un complément.
L’envoi du message reprend automatiquement avec la demande initiale et votre complément.
**Reprendre la réponse** permet de continuer sans nouveau message ; **Arrêter la réponse**
abandonne la réponse en cours. L’outil déjà engagé termine avant la pause ou l’arrêt.

Sur téléphone ou tablette, **Retour** insère un saut de ligne. Utilisez le bouton d’envoi
pour publier le message en conservant le focus dans la saisie et le clavier ouvert.
Sur ordinateur, **Entrée** envoie et **Maj+Entrée** insère un saut de ligne, même dans
une fenêtre étroite.

Dans la saisie des conversations, **Ajouter une PJ interne** se trouve dans la zone de dépôt
de fichiers, hors du champ texte. Les fichiers locaux et les ressources internes sélectionnées
s’affichent ensemble dans cette zone et restent des pièces jointes
du brouillon et peuvent être retirées avant l’envoi, même sans texte. Après publication,
leurs cartes et miniatures apparaissent sous le message. Les fichiers conservent leur URI
source (`file://`, `console://` ou le schéma du service), sans copie ni remplacement par
une URL de page Galaris. Les droits de la source et de l’agent destinataire restent requis.
Un modèle compatible reçoit directement l’image, le PDF, l’audio ou la vidéo. Sinon, les
spécialistes configurés fournissent une description ou une transcription textuelle ;
les analyses indisponibles et les couvertures incomplètes sont signalées explicitement.

À l’ouverture d’une discussion, les messages s’affichent sans attendre le catalogue des
commandes ni l’état des appels. Les aperçus de liens et les miniatures de documents se
chargent progressivement à proximité de la zone visible ; vous pouvez lire et rédiger
pendant leur chargement, et ouvrir un document avant que sa miniature soit prête.
Les aperçus des pièces jointes, y compris Markdown, se chargent aussi à l’approche de
l’écran. Les aperçus récents sont réutilisés pendant la consultation de l’historique,
avec une mémoire limitée : un ancien aperçu peut se recharger lorsque vous y revenez.
Les médias visibles, ouverts ou en lecture restent disponibles. Changer de discussion
annule les transferts en attente. En cas d’échec, utilisez l’action
de rechargement de l’aperçu ; le téléchargement du fichier original reste disponible.
Dans les longues discussions, la position de lecture est conservée lors du chargement
des messages précédents et du redimensionnement. Après avoir placé le focus dans
l’historique, utilisez **Début**, **Fin** et **Page précédente/suivante** pour parcourir
les messages chargés. **Ctrl+F** (ou **Cmd+F**) rend ceux-ci accessibles à la recherche
du navigateur. Un média en lecture reste actif pendant le défilement.
Les cartes de liens et leurs miniatures sont brièvement réutilisées lors d’un retour
sur un message. Les mises à jour et suppressions documentaires reçues les actualisent,
y compris lorsque le message est hors écran.
Les bulles d’un même agent partagent le chargement de son avatar ; ses initiales restent
visibles tant que l’image n’est pas disponible.
Les avatars sont aussi réutilisés brièvement entre les autres écrans. Un remplacement ou
une suppression effectués dans l’application invalident leur cache ; la déconnexion le vide.

Dans la discussion, supprimer un document le retire immédiatement de la rubrique **Documents**
et ferme son panneau ou sa modale, sans effacer le message en cours de rédaction.
La rubrique **Code source** regroupe les dépôts associés à la discussion et recherche à
l’ouverture ceux du home SSH de l’agent si vous possédez sa Console active. Les chemins
complets depuis le home, tels que `work/galaris`, permettent de distinguer les dépôts de même
nom. Un clic ouvre le VS Code interne ; **Actualiser les dépôts** relance la recherche.
La rubrique se replie comme les autres rubriques de la colonne latérale.

Les listes d’agents sont réutilisées pendant une minute ; les titres, groupes et paramètres
pendant cinq minutes. Les sauvegardes correspondantes invalident le cache concerné.
Pour voir immédiatement un changement effectué depuis une autre session, rechargez la page
avec **F5** : tous ces caches mémoire repartent à vide.

Le suivi se fait dans **Superviser → Activité** (`/work`) :

| Onglet | Contenu | Lien direct |
|---|---|---|
| Conversations textuelles | Historique des échanges courts et des rounds | `/work?tab=conversations` |
| Appels téléphoniques | Historique vocal | `/work?tab=voice` |
| Travaux | Travaux durables, état et détails d’exécution | `/work?tab=work` |
| Activité LLM | Appels aux modèles | `/work?tab=llm` |
| Processus | Suivi des exécutions de workflows, avec `PROCESS_READ` | `/work?tab=processes` |

Ne cherchez pas un menu latéral « Conversations » ou « Travaux » séparé : ce sont des onglets
d’**Activité**. **Discussion** sert à échanger ; **Activité** sert à suivre les exécutions.
Le pictogramme de tête qui pense repère les **Travaux**, notamment dans **Activité** et **Discussion**.
L’accès à cet écran ne donne pas accès à toutes les conversations ni à tous les agents.

Les références à un travail, à un round de conversation ou à un tour vocal ouvrent leur
fiche en modale sur la page où vous les sélectionnez. Si une autre fiche est déjà ouverte,
elle reste en place et retrouve son onglet et son brouillon à la fermeture de la modale.

Pour un plan qui doit produire et livrer un fichier, le résultat annoncé par l'agent est
rapproché de la production et de l'envoi enregistrés. Un autre fichier déjà livré ne suffit
pas à valider le plan ; un fichier périmé ou un envoi non confirmé peut laisser le travail
en erreur. Consultez la cause dans le détail du travail. Si le fichier final est conservé
et qu'aucun envoi vers la destination demandée n'a été tenté, la reprise peut se limiter à
sa livraison. Un envoi dont l'issue est incertaine doit être vérifié avant toute répétition.

Si vous demandez un bilan enregistré même lorsque le travail échoue, le plan peut conserver
cette action de clôture. Le travail reste en erreur avec sa cause et son bilan ; les travaux
échoués attendent votre décision de reprise. Une reprise manuelle actualise aussi le bilan.

Dans **Activité LLM** et le détail d’un travail, **Arrêter cet appel LLM** interrompt une
inférence en cours avec le droit `LLM_CALL_CONTROL`, dans le périmètre des agents gérés.
Confirmez la demande puis attendez son état terminal : l’accusé de réception ne signifie
pas encore que le fournisseur est arrêté. La trace et les coûts sont conservés ; ces
inférences ne proposent pas de corbeille. Le travail ou conversation en attente peut signaler
une interruption. Pour suspendre un travail en conservant sa reprise, utilisez plutôt la
pause du travail.

Dans **Préférences → Travaux**, **Durée maximale d’un appel LLM (minutes)** vaut 30 par
défaut. Un appel sans résultat terminal est interrompu et mis en erreur à cette échéance,
même si le modèle continue à réfléchir ou à produire une réponse partielle. Chaque appel
est chronométré séparément : un travail comprenant plusieurs appels peut durer des heures.
Les changements s’appliquent aux nouveaux appels.

## Documents et connaissances

La [bibliothèque documentaire](documents.md) explique création, dossiers, sous-documents,
listes, traitements groupés et raccourcis clavier.

**Connaissances → Documents** (`/documents`) sert à retrouver et créer les documents Texte (HTML), Données (JSON) et Carte mentale.
En développement, le format **Dessin (Sample)** permet de tracer, gommer, annuler et
enregistrer une image PNG. L'Historique permet de revoir ses révisions. Le format
est présenté dans le [guide des Samples](../dev/plugin-authoring.md).
L'icône **Conversation** de la barre d'outils de l'éditeur permet d'échanger avec un agent dans cette page, en ouvrant un
fil existant ou en créant une conversation. Le document reste le centre du travail ;
**Discussion** conserve sa fonction de suivi des conversations et des activités.
Le bouton **Créer un document** et les menus contextuels proposent les formats disponibles.
Les anciens liens `/dataset` redirigent vers cette bibliothèque filtrée sur Données.
**Connaissances → Mémoire** (`/memory`) propose **Liste**
et **Graphe** : ouvrez la page puis choisissez l’onglet, sans supposer un paramètre d’URL.
Les contacts sont dans `/memory/contacts` ; les regroupements thématiques dans
**Connaissances → Sujets** (`/topic`). Le partage d’un lien ne donne pas accès au contenu.

Les anciens liens `/memory/documents` redirigent vers `/documents` en conservant le document
et la pièce jointe sélectionnés. Les anciens formulaires HTML restent accessibles dans la bibliothèque.

Cliquez sur une ligne de sujet, ou sur sa carte mobile, pour ouvrir son contenu.
Dans un sujet, les lignes des travaux, rounds texte, tours audio, espaces, documents et
mémoires ouvrent leur cible dans une modale sans quitter le sujet. Le clavier permet aussi
de les ouvrir. Fermez la modale avec son bouton de fermeture ou en cliquant à l’extérieur.
Le bouton **Retour**, sous le titre du sujet, ramène à la liste.

Une discussion ouverte en modale se cale sur les derniers messages. Remontez tout en haut
pour charger automatiquement les messages précédents, sans perdre votre position de lecture.
Revenez tout en bas pour actualiser les derniers messages, ou utilisez la flèche descendante.

Les documents supprimés disparaissent de la liste des documents du chat. Leurs anciennes
références dans les messages indiquent **Document supprimé**, sans permettre d’ouvrir leur contenu.

Les deux onglets placent l'agent et la recherche sur la première ligne, puis le sujet
et l'interlocuteur juste dessous. Dans **Liste**, la date cible et son bouton d'application
complètent ces filtres. Les champs se réorganisent sur les petits écrans.

Dans **Graphe**, les souvenirs se chargent sans filtre de période ni plafond global de nœuds.
La vue d’ensemble charge les souvenirs et les répertoires par lots de 4 000 nœuds au maximum.
Si les relations sont trop nombreuses, le graphe charge des lots plus petits.
Le zoom révèle les fichiers déjà indexés. La génération d’une miniature manquante peut contacter le service distant.
Un fichier déplacé ou supprimé peut donc rester visible jusqu’à la prochaine synchronisation.
L’ouverture de la ressource vérifie sa disponibilité et les droits d’accès.
Les compteurs de nœuds et de relations portent sur les données chargées qui passent
les filtres. Un seul symbole peut représenter plusieurs nœuds à l’écran.
En vue d’ensemble, les nœuds proches de même nature se regroupent dans les zones denses.
Les répertoires restent séparés par partage. Zoomez ou ouvrez un groupe pour en voir le détail.
Chaque groupe se déplie selon sa propre distance à la caméra et la place disponible.
Ses liens internes apparaissent quand leurs extrémités se séparent.
Jusqu’à 100 enfants par nœud, tous participent à l’affichage. Au-delà, la proportion
retenue en vue d’ensemble diminue progressivement jusqu’à 5 % à partir de 10 000 enfants.
Cette proportion s’applique à la partie visible de la branche. En mode automatique,
une grande branche affiche au plus 100 symboles au départ et jusqu’à 140 en zoomant.
Au-delà de 100 symboles individuels dans le champ, le graphe masque progressivement
les symboles qui se chevauchent entre branches, ainsi que leurs liens. Il privilégie la sélection,
puis les nœuds structurants et, à priorité égale, les plus proches.
En vous rapprochant de la branche, vous en voyez davantage à mesure que l’espace se libère.
Le nœud sélectionné reste prioritaire. Le dézoom réduit de nouveau le nombre de symboles.
Dans **Densité du graphe**, à côté du zoom, choisissez **Épurée** pour réduire le nombre
de symboles ou **Détaillée** pour en voir davantage. **Automatique** est le réglage initial.
Les liens plus épais entre groupes peuvent représenter plusieurs relations de même type,
de même sens et de même statut. La sélection met en évidence le voisinage du nœud.
Sous l'en-tête du graphe, la légende regroupe les types de nœuds, les relations,
puis les repères d'ancienneté et les commandes de zoom et de plein écran.
La taille et l'opacité des nœuds suivent une échelle relative linéaire de dernière activité,
du plus ancien au plus récent dans le graphe chargé. La légende affiche les deux dates
extrêmes ; masquer un type de nœud ne change pas cette échelle. Les nœuds anciens restent
visibles et leurs libellés conservent leur contraste.
Les éléments masqués par un filtre, un repli ou le cadrage contribuent à la taille de leurs
représentants visibles, jusqu'à quatre fois leur diamètre normal. Leur poids se partage entre
les représentants liés les plus proches et remonte les parents masqués ; les enfants connus
mais encore non chargés contribuent aussi. Le compteur d'éléments masqués reste visible même
si certains n'ont aucun représentant. Leur réapparition retire ce poids sans déplacer les nœuds.
Le graphe est uniquement en 3D. Dans les vues denses, le nombre de libellés est limité.
Survolez un symbole ou sélectionnez-le avec les flèches pour en lire le titre.
Si WebGL est indisponible, un message permet de réessayer.
L'actualisation automatique applique les ajouts, modifications et suppressions en arrière-plan,
toutes les cinq minutes quand l'onglet est visible. Elle conserve la caméra, les positions,
les filtres et les branches ouvertes, y compris après reconnexion. Les dossiers déjà chargés
sont aussi actualisés. Une erreur temporaire laisse le graphe utilisable ; les changements
de session ou de droits d'accès continuent à retirer les données protégées.
En vue éloignée, les titres privilégient les nœuds structurants et les plus connectés.
Les symboles rétrécissent avec la distance. Un voisin hors champ reste relié à son
nœud visible par un lien qui se termine sur un petit point coloré au bord du graphe.
Cliquez sur le point ou sélectionnez-le avec les flèches et appuyez sur Entrée.
À partir du zoom proche,
zoomer davantage écarte leurs positions sans les agrandir. Les autres titres restent filtrés pour
éviter les superpositions, y compris au zoom maximal ; le survol ou la sélection les révèle.
Les souvenirs ayant exactement les mêmes relations avec des sujets, contacts ou autres
ancres structurantes sont regroupés avec un compteur.
Le dézoom minimal correspond au graphe entier ajusté à la fenêtre, toujours centré après
déplacement ; le zoom peut atteindre un million de fois ce cadrage. À l’approche d’un nœud,
le graphe réutilise sa miniature ou demande sa génération. Chaque image apparaît dès
qu’elle est prête et que l’espace le permet. Elle remplace l’icône à la même taille
et conserve ses proportions.
Masquer une nature recadre la vue en conservant les coordonnées 3D des autres éléments.
Les répertoires racines gardent leur titre visible même en vue éloignée. La mémoire enregistre
le libellé du Service comme titre, ou son schéma sans libellé, par exemple `nextcloud://`.
Les anciens titres « . » et « / » sont corrigés lors de la synchronisation ; les titres
personnalisés valides sont conservés. Le graphe utilise ce titre enregistré.

Dans **Liste**, les documents, pièces jointes et fichiers indexés affichent leur miniature
lorsqu'elle est disponible. Un clic sur la ligne ou la carte ouvre la fiche ; les droits
d'écriture déterminent si son contenu peut être modifié.

Dans **Liste**, modifiez **Date et heure cibles** puis appliquez le filtre pour consulter
les souvenirs correspondant à cette date. La saisie et les correspondances utilisent le
fuseau global configuré dans Galaris (`TZ`), même si votre navigateur utilise un autre fuseau.
Les champs temporels d'un souvenir n'ont aucun sélecteur de fuseau.

La fiche d'un item sépare **Mémoire**, **Liens et relations** et **Historique**.
Dans **Mémoire**, les aperçus des contenus associés précèdent les mots-clés et le contenu ;
la temporalité utilise des champs compacts. Le titre affiche la nature du souvenir,
la dernière activité, le nombre d'accès et la révision. Une suppression protégée y apparaît
en badge d'avertissement avec son explication en infobulle.
Les souvenirs autonomes sont privés à leur agent, sans titre à saisir ni partage.
Dream fusionne automatiquement les doublons compatibles pendant l'inactivité lorsqu'ils
atteignent le seuil de similarité configuré, fixé initialement à **92 %**. Ce seuil se règle
dans **Préférences > Mémoire** ; la fusion n'a plus de choix de mode. Les anciens modes sont
retirés à la mise à jour, en conservant le seuil personnalisé. Désactiver Dream suspend ce
traitement avec les autres travaux d'entretien.
Dream peut aussi retenir un fait durable issu d'un message audio transcrit ou d'une pièce
jointe déjà analysée dans un travail lié à la conversation. Il conserve les preuves et leurs
limites de couverture ; une pièce jointe non analysée ne suffit pas à produire un fait.
Une preuve arrivée plus tard peut compléter les souvenirs. Pour les nouveaux souvenirs issus
de ce traitement, retrait de la source, correction de la transcription ou révocation de la
connexion retirent le fait du rappel s'il n'a aucune autre provenance indépendante valide.
Pour un document, ce contenu est une synthèse facultative : **Ouvrir le document**
ouvre une seconde modale pour modifier son titre, son contenu complet et son partage,
en conservant la fiche mémoire et son brouillon. Cette mémoire ne peut pas être oubliée
séparément : supprimer le document depuis son éditeur supprime aussi son résumé et les
versions du contenu. Retirer le partage la retire des mémoires de l'agent concerné, tout en la
conservant pour le propriétaire et les autres lecteurs autorisés. Les pièces jointes et fichiers indexés
s'ouvrent en plein écran lorsqu'un lecteur prend en charge leur format ; les fichiers audio
ont un lecteur directement dans leur aperçu. Les documents Office, tableurs et autres
formats sans lecteur conservent leur miniature lorsqu'elle est disponible et proposent
uniquement le téléchargement de l'original, sans plein écran. Une indication
signale si le document a changé depuis la synthèse. La recherche utilise toujours
le document complet et la synthèse et retourne un seul résultat.
Une ressource verrouillée affiche **Lecture seule** comme état, sans commande de verrouillage.
Le document et sa fiche mémoire partagent les mêmes mots-clés. Vous pouvez les modifier
depuis les deux fiches avec les droits du document. Une modification actualise l'autre
fiche ouverte sans perdre son brouillon de contenu et ne crée pas de version de synthèse.
Si les mêmes mots-clés ont changé ailleurs pendant votre saisie, l'enregistrement signale
un conflit et conserve votre brouillon. Résumé et mots-clés restent courants, sans historique
propre ; restaurer une ancienne version du contenu les conserve.
Les actions Dream et les autres boutons partagent une rangée alignée à droite dans le pied
de la fiche. Chaque bouton conserve son contenu sur une ligne ; la rangée peut se répartir
sur plusieurs lignes selon la largeur disponible.
Fermez la fiche avec la croix ou l'arrière-plan ; elle ne propose plus de bouton Annuler.
**Liens et relations** regroupe la provenance, les voisins du graphe
et les relations explicites. Vous pouvez y ajouter une relation selon vos droits.
Le passage d'un onglet à l'autre conserve le brouillon ; **Enregistrer** reste disponible
dans les deux premiers onglets.

Un clic sur un nœud ouvre sa modale directement. Elle conserve les métadonnées du graphe
(nature, dernière activité, nombre d'accès) et la navigation vers ses voisins,
y compris les dossiers et conversations. Le bouton de fermeture ou l'arrière-plan ramène au graphe.

La modale propose des boutons pour les traitements Dream compatibles avec le nœud :
générer sa description, **Régénérer la miniature** d'un fichier, d'une pièce jointe ou d'un
document HTML, analyser un PDF ou document Office avec le modèle
documentaire, vérifier les souvenirs ou **Synchroniser les liens du graphe**. Pour un
document, cette dernière action actualise ses pièces jointes, ses références et ses liens
vers les dossiers. Pour un dossier, elle actualise les dossiers et leurs liens parent-enfant
dans toute votre arborescence. Ces boutons
exigent un droit d'édition Mémoire et la propriété de la ressource. Ils déclenchent le
traitement immédiatement, même lorsque Dream automatique est désactivé ou en attente.
Une nouvelle analyse remplace la description générée ; les notes personnelles des fichiers
du catalogue et l'historique restent conservés. La régénération d'une miniature relance
le rendu même si une image existe déjà ; un échec conserve l'image précédente.
Enregistrez vos modifications avant de lancer
une action. Un échec peut être retenté et une modification concurrente prévaut sur l'analyse.

Le graphe replie les branches d'au moins huit feuilles exclusives avec un compteur. Zoomez,
cliquez sur le groupe pour voir les éléments, puis dézoomez
pour les replier. Les nœuds partagés conservent leurs relations.
Le serveur calcule et enregistre les coordonnées 3D à la première lecture de chaque page,
en reprenant les positions horizontales et verticales déjà enregistrées. Les nœuds masqués
ou repliés gardent leur place. Les ouvertures suivantes réutilisent ces coordonnées et le
serveur place les nouveaux nœuds près des ancres connues. Chaque utilisateur conserve
ses propres positions, natures masquées, branches ouvertes et cadrage, pour chaque agent
et contexte de recherche/Topic/contact. Les nouveaux nœuds d'une nature masquée restent
masqués. Un état enregistré invalide ou incompatible est automatiquement abandonné : le
positionnement est reconstruit et enregistré, sans modifier les données Mémoire. Une erreur
réseau permet de réessayer sans fermer ni déplacer le graphe ; les sauvegardes reprennent
aussi lors des interactions suivantes.
Le bouton **Réinitialiser le positionnement**, à gauche d’**Actualisation auto**, abandonne les
positions enregistrées pour le contexte courant, recalcule le placement automatique et
recadre la vue. Les filtres de types restent actifs ; le nouveau placement est enregistré
pour les prochaines ouvertures.
Le zoom, le dépliage et la fermeture du détail conservent les positions. Le dézoom allège
aussi les liens et les titres. Les grandes cartes placent les éléments près de leurs ancres
avant stabilisation, en chargeant toutes les pages correspondant aux filtres.
Le chargement par région côté serveur reste décrit dans le
[projet de graphe mémoire à plusieurs niveaux de détail](../../../_bmad-output/backlog/story-graphe-memoire-multiechelle.md) du backlog BMAD.

## Préférences, supervision et compte

**Administrer → Plugins** (`/plugin`) affiche une carte par plugin avec son icône,
sa version, son état, sa description et ses capacités. Avec le droit de gestion,
importez une archive signée puis utilisez l'interrupteur **Activation** sur sa carte.
L'en-tête est atténué lorsque le plugin est inactif.
Ouvrez **Versions et historique** dans la carte pour consulter les opérations récentes
et choisir une autre version. Les préréglages apparaissent après activation dans
**Configurer → Services & connexions → Nouveau service**. Enregistrer une fiche crée un Service local.
Dans **Plugins**, la désactivation retire le préréglage du catalogue et la
désinstallation conserve les Services et Connexions déjà créés.
Si le catalogue signé révoque une version, sa carte indique le motif du blocage et
son historique enregistre le retrait de l'activation. Les contenus déjà enregistrés
restent accessibles selon leurs droits.

**Catalogue** affiche les archives signées mises à disposition par l'opérateur.
Sélectionnez une version pour passer par l'aperçu et l'installation. Un éditeur signé
autorisé ajoute son type dans Documents après activation. Pour un modèle Données,
utilisez **Télécharger le modèle** sur la carte et importez le JSON dans Documents.

En développement, l'interrupteur **Activation** apparaît aussi sur les Samples déjà
présents, et leur état est conservé au redémarrage. Désactiver **Dessin (Sample)** retire
le format des choix de création et conserve l'accès aux PNG enregistrés. Les exemples
s'utilisent dans Documents et Services. [Guide des Samples](../dev/plugin-authoring.md)

**Administrer → Préférences** (`/params`) présente une grille de rubriques et des sous-menus :
Système, Langue, Messagerie, Mémoire, Dream, Voix, Processus, Travaux et exécution,
Harnais, Recherche, Navigateur, Janus, Instructions et Journaux. La
[carte générée](../architecture/generated/navigation.md) donne la route de chaque rubrique.

Les prompts de comptes rendus de réunions et de synthèses de vidéos YouTube, ainsi que leurs
réglages avancés, se trouvent dans **Préférences → Instructions** (`/params/instructions`).
L’ancien lien `/params/audio` redirige vers cette page ; les valeurs et les droits Audio sont conservés.

**Insérer un IF dans un prompt d’agent**

Dans **Préférences → Instructions**, ouvrez le prompt à modifier. Sélectionnez une consigne
ou placez le curseur à l’endroit voulu. Sous **Insérer un IF**, choisissez une condition.

- **Étape d’exécution** propose les étapes du prompt ouvert, avec leur nom et leur code.
- **Connexion active au service** permet de rechercher un service par nom ou par code.
  La liste dépend de vos droits. Vous pouvez aussi saisir le code exact du service.
  C’est à l’exécution que Galaris vérifie si l’agent dispose d’une connexion active.

L’éditeur entoure la sélection ou insère un bloc vide à compléter. Enregistrez la
personnalisation. Pour combiner deux conditions, imbriquez les blocs. Par exemple,
cette consigne s’applique uniquement dans le chat si l’agent a une connexion active
au service dont le code est `calendar`.

```text
{{#if stage:chat}}
{{#if service:calendar}}
Consulte les événements existants avant de proposer un horaire.
{{/if}}
{{/if}}
```

Placez chaque balise sur une ligne séparée. Le texte hors bloc s’applique à toutes les
étapes du prompt. Une condition ne donne aucun droit supplémentaire. Une personnalisation
remplace tout le champ. Conservez les blocs qui doivent rester actifs.

| Prompt | Étapes disponibles (`stage`) |
| --- | --- |
| Exécuteur de travaux | `work`, `dispatcher`, `step`, `synthesis`, `service-skill`, `mail-review`, `calendar`, `plan-recovery`, `document-analysis`, `process-activity`, `goal-cycle`, `goal-review`, `document-summary` |
| Exécuteur de conversations textuelles | `chat`, `process-inputs`, `conversation-memory`, `contact-owner`, `contact-match`, `memory-deduplication` |
| Exécuteur vocal | `voice`, `voice-greeting` |
| Connaissance opérationnelle de Galaris | `work`, `chat`, `voice` |
| Politique des actions conversationnelles | `chat`, `voice` |
| Planification | `planner` |
| Objectif du travail | `work-objective` |
| Suivi des objectifs | `goal-tracking` |
| Résolution et continuité des sujets | `topic` |

Dans **Préférences → Messagerie** et l’onglet **Messagerie** d’un Service, les indications réseau
permettent de préparer les [tests des passerelles depuis une instance locale](../bridges/telegram-whatsapp.md).
Telegram, Matrix et Nextcloud Talk n’exigent pas d’URL publique Galaris pour les messages.
WhatsApp nécessite un webhook HTTPS public ; son avertissement apparaît avec une adresse locale,
privée ou sans HTTPS. OneBot demande une adresse joignable depuis l’adaptateur, y compris via
un réseau local ou un VPN. Ces avertissements se basent sur l’adresse du navigateur et ne bloquent
pas l’enregistrement.

Les onglets **OneBot 11** et **WhatsApp** des préférences affichent un panneau
**Messagerie expérimentale**. En cas de problème, utilisez **Signaler un problème sur GitHub**
pour faire un retour dans les [issues du projet](https://github.com/lecluse-net/galaris/issues).

Dans **Travaux et exécution → Planner**, la planification se règle avec la profondeur maximale et
le nombre maximal de feuilles. Il n’y a pas de plafond distinct sur le nombre total d’étapes.

Les agents exécutent directement les actions simples. Pour une mission longue ou complexe,
ils disposent d'un suivi durable avec jalons et prochaine action, sans fragmenter un livrable
unique. Si le périmètre ou la profondeur attendue reste ambigu, l'agent pose une question dans
la conversation et attend la réponse avant de commencer. Sans réponse à l'échéance, le travail
signale une erreur ; le silence ne vaut pas choix. Le suivi est consultable avec `work_get`.

Quelques distinctions utiles :

- **Superviser → Dream** (`/dream`) montre l’activité ; **Préférences → Dream**
  (`/params/dream`) règle son fonctionnement.
  La page Dream ouvre **Suivi** par défaut, avec les indicateurs et la progression des actions.
  **Historique** regroupe les opérations et leurs filtres.
  **Préférences → Fichiers** (`/params/files`) permet de choisir un agent, consulter ses
  parcours, lancer une indexation, l'annuler ou relancer les réparations.
- **Superviser → Journal des échecs** (`/incident`) sert au diagnostic. Avec le droit de purge,
  la corbeille dans **Motifs regroupés** supprime, après confirmation, le motif sélectionné,
  toutes ses occurrences et leurs traces. Les autres motifs restent dans le journal.
  **Vider le journal des erreurs** supprime définitivement les occurrences, leurs traces et leurs
  motifs après confirmation. **Préférences → Journaux** (`/params/logs`) configure la conservation
  et propose aussi cette purge.
  Un agent autorisé peut consulter ce journal via **Galaris** avec `incidents_list`
  filtre et pagine les erreurs, puis `incident_get` ouvre la trace d'une occurrence.
  Activez la connexion et déléguez le périmètre personnel, équipe ou tous selon le besoin.
  Seul « tous » donne accès aux incidents sans agent et aux diagnostics globaux des motifs.
- **Administrer → Laboratoire** (`/lab`) regroupe l’analyse de travaux et les évaluations
  par mécanisme. Le menu apparaît si le rôle actif donne accès à au moins une de ses
  entrées. Voir le [guide du Lab](lab-ai.md).
- Le menu du compte ouvre le profil (`/authorize/profile`) et **Mes Tokens API**
  (`/user/tokens`). Il sert aussi à changer la langue, le thème et le rôle actif.
  La gestion des jetons personnels et des jetons MCP des agents exige une session
  web authentifiée. Un jeton API ne peut ni les lister, créer, modifier ou supprimer,
  ni obtenir un JWT web par renouvellement ou changement de rôle, même pour un administrateur.
  Le mot de passe, le profil, l’avatar, le MFA, les aides masquées, le rôle par défaut
  et les préférences personnelles LLM/voix se gèrent également en session web.
  Les jetons API ne peuvent pas créer, modifier ou supprimer un compte via les routes
  d’administration. Les privilèges habituels restent nécessaires dans l’interface web.
- **Administrer → Utilisateurs & Droits** (`/users`) réunit les comptes, les équipes et les
  rôles. Dans **Utilisateurs**, recherchez un nom ou un e-mail et combinez les filtres
  **Rôle**, **Équipe** et **Statut**. Les affectations se gèrent dans la fiche du compte.
  Pour créer un compte, saisissez et confirmez son mot de passe ou activez **Envoyer une
  invitation par e-mail**. Le destinataire dispose de 24 heures pour choisir son mot de
  passe et activer son compte. Dans la fiche d’un compte en attente, **Renvoyer l’invitation**
  envoie un nouveau lien et remplace le précédent. Le serveur d’envoi se configure dans
  **Administrer → Préférences → Système → SMTP de la plateforme**.
  Choisissez la sécurité de la connexion et l’authentification proposées par votre relais, puis
  saisissez un destinataire et sélectionnez **Envoyer le test**.
  Dans **Rôles**, sélectionnez un rôle en haut de la page, puis activez ou
  désactivez ses privilèges en cliquant sur leur ligne ou leur interrupteur. Chaque
  changement est enregistré immédiatement. Seule la liste défile, avec les rôles en haut.
  L’onglet **Privilèges**, qui organise les catégories, est réservé au mode développement.
  L’onglet **Équipes** (`/users?tab=teams`) gère les [équipes, leurs membres et leurs chefs](teams.md).
  Dans la fiche d’un compte, la case **Chef d’équipe** figure à côté de chaque équipe sélectionnée.

<a id="missing-action"></a>
## Un menu ou un bouton manque

Vérifiez d’abord le rôle actif dans le menu du compte. La carte générée indique les
privilèges de visibilité : dans une même liste, un seul suffit ; les contraintes du
parent s’appliquent aussi aux sous-menus. Les actions de création, modification, partage
et suppression peuvent demander des droits supplémentaires, contrôlés par l’API.

Certaines entrées ont aussi une condition de disponibilité : **Discussion** peut être
désactivée globalement ; **Mails** demande un service mail disponible ;
la **Console** dépend de l’exécuteur intégré ; **Préférences → Navigateur** dépend de la
disponibilité du navigateur. Les sous-menus de harnais proviennent du catalogue serveur.
Une section sans entrée visible disparaît. Un lien direct ne contourne aucun droit.

Un agent qui vous guide doit donner le chemin **section → écran → onglet → action**,
avec les libellés de votre langue, et signaler les prérequis utiles. S’il ne connaît pas
votre rôle ou votre configuration, il doit demander le libellé ou message affiché,
plutôt que conclure qu’une fonction n’existe pas. La carte documentaire décrit les
possibilités du logiciel ; elle ne constitue pas une observation de votre session.
Lorsqu'un travail durable est remplacé depuis la conversation, son successeur attend
l'arrêt confirmé des travaux et processus associés. Un arrêt distant incertain reste
en attente ; il ne provoque pas de second lancement. Une Goal active nécessite sa propre
coordination. Les travaux indépendants et vos pauses manuelles sont conservés.
Si une destination ne correspond pas à la demande, l'agent peut demander une précision
sur le même travail avant d'envoyer ou de modifier une ressource.
