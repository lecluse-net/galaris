<p align="right"><strong>Français</strong> · <a href="../../en/reference/functional-catalogue.md">English</a></p>

# Galaris — catalogue détaillé des fonctionnalités et des concepts

Galaris est une plateforme auto-hébergée pour constituer une équipe d’agents IA, lui donner des
moyens d’action et suivre son travail dans la durée. Elle réunit les conversations, les travaux,
les objectifs, les documents, la mémoire, les modèles IA et les intégrations dans un système commun.
Un même agent peut discuter avec une personne, consulter ses informations autorisées, produire un
livrable, solliciter un collègue, déclencher un workflow externe et conserver les connaissances utiles.

Chaque chapitre décrit un usage, les droits nécessaires et les limites à connaître. Le catalogue couvre le code de la révision consultée, qui peut inclure des fonctions postérieures à votre version installée. L’accès dépend du rôle, des Services connectés et des modèles configurés.

| Vous cherchez… | Ouvrez… |
|---|---|
| Un exemple de travail de bout en bout | [Parcours complets](#parcours) |
| La raison pour laquelle une fonction est indisponible | [Conditions d’accès et limites](#limites) |
| Le nom et le rôle d’un outil qu’un agent peut appeler | [Inventaire des fonctions MCP](#mcp) |
| Le module qui porte une fonction et ses sources | [Index des modules](#couverture) · [Cartographie générée](../architecture/generated/project-map.md) |

Les contrôles de livraison figurent dans le chapitre [Exploitation](#exploitation). Les évolutions proposées et leur statut sont consignés dans le [registre des plans](../../../project/plans/README.md).

## Sommaire

1. [Les concepts et leur articulation](#concepts)
2. [Prise en main et interface commune](#interface)
3. [Comptes, rôles et équipes](#comptes)
4. [Identité et gestion des agents](#agents)
5. [Modèles IA, profils et fournisseurs](#modeles)
6. [Harnais et environnements d’exécution](#harnais)
7. [Conversations et chat natif](#chat)
8. [Messageries externes et contacts](#messageries)
9. [Voix et appels en direct](#voix)
10. [Travaux, planification et collaboration](#taches)
11. [Objectifs durables](#objectifs)
12. [Mémoire et recherche de connaissances](#memoire)
13. [Documents, cartes mentales, Datasets et applications](#documents)
14. [Dossiers thématiques](#sujets)
15. [Dream et apprentissage](#dream)
16. [Bibliothèque de compétences](#skills)
17. [Outils, connexions et serveur MCP](#outils)
18. [Fichiers et ressources](#fichiers)
19. [Recherche web et navigateur](#web)
20. [Console, environnement Linux et code source](#console)
21. [Images, audio, musique et vidéo](#medias)
22. [Courrier électronique](#mail)
23. [Calendriers et déclenchements](#calendrier)
24. [Processus métier, n8n et webhooks](#processus)
25. [Lab IA et évaluation](#lab)
26. [Activité, coûts et incidents](#supervision)
27. [Réglages, hébergement et exploitation](#exploitation)
28. [Exemples de parcours complets](#parcours)
29. [Conditions de disponibilité et limites](#limites)
30. [Inventaire des fonctions accessibles aux agents](#mcp)
31. [Couverture des modules et sources](#couverture)

<a id="concepts"></a>
## 1. Les concepts et leur articulation

### Les objets que l’on manipule

| Concept | Ce qu’il représente | Comment il sert dans Galaris |
|---|---|---|
| **Utilisateur** | Une personne disposant d’un compte | Se connecte, gère ses préférences, dialogue, supervise ses agents et reçoit les accès accordés. |
| **Agent** | Une identité IA durable | Possède un nom, une personnalité, une fiche de poste, un manager humain, des modèles, des outils, des compétences et une mémoire. |
| **Équipe** | Un groupe d’humains et d’agents | Organise les appartenances, autorise les dialogues prévus et peut recevoir un partage documentaire. |
| **Modèle / ressource IA** | Une capacité d’inférence chez un fournisseur | Produit du texte, des embeddings, des images, une transcription, une voix ou un média selon ses capacités. |
| **Profil de modèles** | Une sélection cohérente de ressources IA | Affecte des modèles aux quatre niveaux de texte et aux usages spécialisés. Peut être courant, propre à un agent ou choisi par un humain. |
| **Modèle de décision** | Une ressource spécialisée dans les choix fermés | Choisit parmi des réponses autorisées pour le routage, les sujets ou la mémoire ; la rédaction reste confiée au modèle texte du même profil. |
| **Harnais** | Le programme qui fait travailler l’agent | Exécute la boucle modèle–outils, restitue sa progression et rend son résultat à Galaris. |
| **Service / outil** | Une intégration ou un ensemble de capacités | Déclare ses fonctions, ses paramètres et éventuellement ses services de messagerie, de fichiers ou de réception d’événements. |
| **Connexion** | L’accès d’un agent à un Service | Porte l’activation, la configuration, les credentials et les fonctions autorisées pour cet agent ; les connexions des huit services système sont obligatoires et protégées. |
| **Inférence durable** | Une requête modèle conservée avant son exécution | Fige demande et autorité, conserve tentatives et résultats, permet lecture, abonnement, pause, arrêt, reprise et rejeu explicites. |
| **Compétence** | Un paquet de consignes et de ressources | Explique une méthode réutilisable ; ses fichiers peuvent accompagner les instructions. Une compétence ne confère pas de droit sur un Service. |
| **Conversation / salon** | Un échange sur un canal déterminé | Conserve les messages, leurs auteurs, les fichiers, les sujets et les travaux qui en découlent. |
| **Round** | Le traitement d’un ou plusieurs messages reçus | Agrège l’entrée, exécute une réponse courte et enregistre ses actions, tentatives et livraisons. |
| **Work / travail** | Un travail avec un résultat identifiable | Conserve une consigne autonome, un agent, des étapes éventuelles, des tentatives et un résultat durable. |
| **Plan / travail délégué** | Une décomposition réelle du travail | Chaque étape devient un travail suivi avec ses dépendances, ses critères et ses livrables. |
| **Goal / objectif** | Une finalité poursuivie sur plusieurs cycles | Relance du travail selon une fréquence ou un objectif parent ; juge l’avancement et conserve un suivi. |
| **Cycle d’objectif** | Un passage de travail et d’évaluation | Relie un travail à un verdict et prépare la suite du Goal. |
| **Process / processus** | Un workflow métier interne BPMN ou externe | Possède une définition et des exécutions suivies ; le moteur natif orchestre activités IA, humaines, outils, code, branches et sous-processus. |
| **Acteur de processus** | Un rôle nommé humain ou agent | Affecte les activités à leur exécutant ; les variables d’entrée/sortie déterminent le contrat de chaque activité. |
| **Dépôt de code** | Un checkout Git de la Console SSH | S’ouvre dans VS Code OSS depuis le chat, avec droits propres et référence `galaris://code/<uuid>`. |
| **Fichier interne** | Des octets immuables sous `file://<uuid>` | Possède un nom modifiable, des métadonnées et des références métier ; son accès suit ses propriétaires ou les ressources qui le retiennent. |
| **Run / tentative** | Une exécution concrète | Permet de distinguer un essai, une reprise et une nouvelle exécution, avec leurs coûts et erreurs. |
| **Mémoire personnelle** | Une connaissance durable privée d’un agent | Est recherchable, révisable et attribuée à ses sources ; l’administration de l’agent ne la partage pas avec les autres agents. |
| **Document** | Une ressource de type Texte (HTML) ou Données (JSON) | Conserve identité, titre, propriétaire, versions, résumé courant et partages ; une page Texte peut associer médias et application interactive. |
| **Dataset / document Données** | Un document JSON `data://` | Partage la bibliothèque et les contrats des documents Texte ; chaque ressource garde ses droits et son historique, indépendamment des pages qui la référencent. |
| **Application dans un document** | Du HTML, du CSS et du JavaScript exécutés dans la page | Permet formulaires, simulateurs et visualisations ; son accès aux Datasets exige les droits du lecteur et son accord personnel pour la version du document. |
| **Dossier documentaire personnel** | Un classement propre à un utilisateur, avec une référence stable | Organise les documents accessibles ; son partage automatique peut accorder des droits supplémentaires sur les documents de son propriétaire, sans modifier le classement des autres utilisateurs. |
| **Mémoire de pièce jointe** | Le compagnon textuel et documentaire d’un fichier joint | Conserve l’identité de la pièce jointe, ses métadonnées, les descriptions acquises et les liens avec les documents qui l’utilisent. |
| **Topic / dossier thématique** | Un sujet commun à plusieurs activités | Relie conversations, travaux, documents, souvenirs et participants au-delà d’un seul canal. |
| **Contact** | Une personne observée par un agent | Relie ses identités de messagerie et les connaissances associées dans le périmètre de cet agent. |
| **URI de ressource** | L’adresse canonique d’un objet ou fichier | Permet aux outils de lire et transmettre la même ressource sans inventer de chemin local. |
| **Dream** | Le travail de fond de la plateforme | Classe les sujets, extrait des connaissances et entretient la mémoire. |
| **Lab IA** | L’espace d’expérimentation | Capture des cas, compare des modèles et mesure les mécanismes avec des jugements et des preuves conservés. |
| **Connaissance de Galaris** | La documentation de la version installée, recherchable par les agents autorisés | Réunit guides, navigation, architecture, décisions et plans avec leur provenance ; les plans restent identifiés comme prospectifs. |
| **Incident** | Une défaillance enregistrée | Relie l’erreur à son contexte, regroupe les occurrences et conserve le diagnostic et le correctif. |

### Du message au résultat

```mermaid
flowchart TD
    H[Humain ou événement externe] --> C[Conversation]
    C --> R[Réponse courte]
    C --> T[Travail durable]
    H --> G[Goal]
    G --> Y[Cycle]
    Y --> T
    T --> P[Plan et travaux délégués]
    T --> O[Outils et collègues]
    C --> X[Processus BPMN ou externe]
    O --> X
    O --> D[Documents et fichiers]
    T --> F[Résultat et livraison]
    X --> F
    F --> C
    F --> J[Jugement du Goal]
    J --> G
    C --> B[Journal et preuves]
    T --> B
    B --> M[Dream et mémoire]
    M --> C
    M --> T
```

La conversation reste disponible pendant qu’un travail de fond avance. Un Goal ne se réduit pas
à une répétition de prompt : ses cycles relisent le suivi et les résultats antérieurs. Un Process
peut continuer dans n8n pendant que Galaris suit son état. Le document sert de support commun aux
productions successives, et la mémoire conserve les connaissances qui méritent d’être retrouvées.

La plateforme sépare **production**, **livraison** et **preuve** : un texte disant « fichier envoyé »
ne remplace pas le résultat du transport. Elle conserve l’origine des ressources, l’outil exécuté,
son résultat et, lorsqu’il existe, le reçu de livraison.

<a id="interface"></a>
## 2. Prise en main et interface commune

- **Parcours de bienvenue.** Sept étapes sélectionnables présentent la configuration initiale,
  dont la langue par défaut. La timeline s’adapte à la largeur, avec précédent/suivant et accès
  aux écrans de configuration selon les droits ; le choix de langue s’enregistre automatiquement.
  Pour le rôle Administrateur, ce parcours reste la page d’accueil du compte jusqu’à sa confirmation explicite, même sur une
  instance préconfigurée. Le logo Galaris y ramène tant qu’il n’est pas terminé ; un échec
  d’enregistrement conserve le parcours visible et permet de réessayer.
- **Accueil guidé.** Les blocs de découverte contrôlent la présence d’un modèle de chat réellement
  utilisable, d’agents, d’outils, d’une connexion de messagerie active, de compétences et de processus.
  Ils tiennent compte des droits et de la configuration déjà présente.
- **Première mission accompagnée.** Après la configuration indispensable, Welcome propose une
  synthèse de notes, une présentation de projet ou un plan de travail, avec exemples fictifs
  modifiables. Le parcours crée une conversation et soumet un travail durable à l’agent choisi,
  puis conserve son suivi dans l’onglet navigateur. Un réessai d’envoi garde la même identité.
  Il distingue travail terminé et document disponible à vérifier, sans accorder de droits ni
  activer d’outil ; les inférences utilisent les modèles et coûts habituels.
- **Aides contextuelles.** Les écrans métier expliquent les notions et parcours propres à Galaris.
  La croix et « J’ai compris » masquent durablement l’aide pour le compte courant, y compris
  sur ses autres appareils. Une erreur d’enregistrement laisse l’aide visible et permet de réessayer.
- **Navigation par domaine.** Accès au chat, aux agents, à l’activité, aux objectifs, aux documents,
  à la mémoire, aux sujets, à Dream, au Lab, aux incidents, aux processus, aux modèles et aux réglages.
  Certains domaines apparaissent comme onglets ou panneaux d’une page commune.
- **Interface français/anglais/chinois simplifié**, thème clair ou sombre et palette commune **Solaire**. La langue de
  l’interface est distincte des langues de travail des agents et des langues des contenus.
- **Notifications refermables.** Les notifications temporaires peuvent être fermées immédiatement ;
  leur expiration automatique reste active. Les infobulles utilisent un contraste lisible.
- **Repérage de l’environnement.** Les éditions développement, test, préproduction et démonstration
  possèdent un bandeau et un libellé distinctifs ; seule l’édition `dev` active le mode développement.
- **Interface adaptative.** Le mode mobile s’applique sous 1024 pixels CSS ; à partir de cette
  largeur, la disposition desktop s’applique. Les panneaux, formulaires et éditeurs s’adaptent.
- **Application installable.** La PWA peut être ajoutée à l’écran d’accueil sur Android et iPhone,
  avec une session persistante. Les nouvelles versions renouvellent le cache de l’interface et
  rechargent automatiquement les onglets après installation, en conservant les sessions.
- **Actualisation en direct.** Messages, activité, états de travail, appels LLM et Dream utilisent
  les événements temps réel. Les abonnements ciblent les consommateurs actifs, sous contrôle
  des droits ; une reconnexion restaure les abonnements et resynchronise les vues concernées.
  L'ouverture des pages regroupe les demandes d'abonnement pour préserver le suivi du Chat
  pendant le démarrage.
- **Recherche, filtres et pagination.** Les listes métier proposent les filtres adaptés : texte,
  agent, statut, période, sujet, propriétaire ou fournisseur selon le domaine. La convention des
  listes paginées est 50 lignes par défaut avec 10, 20, 50, 100 ou 500 lignes.
- **Chargement à la demande.** Les sélecteurs d’agents et de sujets chargent leurs options à
  l’ouverture, conservent les valeurs déjà choisies et permettent une nouvelle tentative après
  erreur. Les filtres concernés écartent les réponses tardives d’un ancien contexte.
- **Diagnostics compréhensibles.** Les erreurs API précisent le problème reçu, la route concernée
  et le statut HTTP disponibles ; elles distinguent aussi délai dépassé et problème réseau.
- **Attente des opérations longues.** Le client HTTP de l’interface n’impose plus de délai maximal
  général, notamment pour les analyses du Lab, transferts documentaires et opérations de harnais.
  L’annulation explicite reste possible et les réponses d’une ancienne session sont rejetées.
  Les limites propres au serveur, au fournisseur et aux proxys continuent de s’appliquer.
- **Ouverture des ressources.** Les liens internes, références de travaux et pièces jointes ouvrent
  le bon détail ou la visionneuse sous contrôle des droits ; les références et données JSON peuvent
  être copiées dans les vues d’inspection concernées.
- **Historique du navigateur.** Précédent/Suivant retrouve les conversations, documents, Datasets
  et emplacements de fichiers visités, sur ordinateur et mobile. Les brouillons sont protégés
  et les réponses tardives d’un ancien emplacement ne remplacent pas la sélection courante.
- **Pages d’information.** La page « À propos » présente Galaris, ses fonctionnalités, crédits et
  licence. Le bas du menu donne accès à cette page et affiche la référence Git de construction
  (tag exact, sinon branche ou commit court). Bienvenue et traitement des routes inconnues
  complètent le shell applicatif.
  Les crédits recensent aussi les technologies utilisées et leurs licences.
- **Guidage documenté.** Le guide de navigation décrit les parcours par section, écran et onglet ;
  une carte générée depuis le frontend conserve routes, libellés FR/EN et conditions de visibilité.
  Les agents disposant de la connaissance du produit peuvent s’y référer pour guider l’utilisateur.
- **Menus contextuels communs.** Conversations, messages, documents, fichiers, travaux, objectifs
  et sujets proposent leurs actions applicables au clic droit et au clavier ; sélection de texte,
  droits et saisies sont respectés. Un clic extérieur ferme la chaîne de menus sans bloquer la cible.
- **Référence graphique en développement.** Développeurs présente palette, composants, icônes,
  états et éditeurs avec données fictives et interactions sans sauvegarde. La route et sa navigation
  sont exclues des constructions hors `dev`.

La PWA ne transforme pas les agents en logiciel autonome hors connexion : les actions métier ont
besoin du serveur Galaris et des services qu’elles utilisent.

### Client desktop Windows et Linux

Le client **Electron** ouvre l’interface du serveur Galaris dans une fenêtre dédiée. Les paquets
x64 prévus sont un installateur Windows NSIS, une AppImage Linux et, facultativement, un paquet
Debian. Leur disponibilité dépend des fichiers effectivement proposés par la publication.
L’utilisateur renseigne l’origine HTTPS de son serveur, puis retrouve la connexion habituelle.
Chaque origine possède ses propres cookies et données locales ; un changement de serveur ne
révoque pas la session précédente. Une connexion échouée conserve le serveur déjà enregistré.

Les onglets partagent la session du serveur et conservent l’état de leurs pages pendant la
navigation. Les liens internes ouverts dans un nouvel onglet restent dans le client ; les liens
externes ouvrent le navigateur habituel. Les titres suivent la page et la langue courantes.
`Ctrl+T`, `Ctrl+W`, `Ctrl+Tab` et `Ctrl+Maj+Tab` créent, ferment et parcourent les onglets.
Ils ne sont pas restaurés au redémarrage. Le correcteur français/anglais propose suggestions et
ajout au dictionnaire ; le téléchargement initial des dictionnaires nécessite Internet.

Windows et AppImage recherchent leurs mises à jour au démarrage puis toutes les six heures.
Le téléchargement précède une décision explicite de redémarrage ; fermer le client ne lance
pas l’installation. Debian se met à niveau manuellement. Le client et l’interface servie ont
des cycles de mise à jour indépendants. Les protections contre la perte de saisie restent
applicables à la fermeture, au changement de serveur et au redémarrage pour mise à jour.

Les pages serveur n’ont ni accès Node ni preload ; elles restent isolées des fonctions natives.
Micro, caméra, notifications et lecture du presse-papiers demandent un accord natif. Le serveur
et le réseau restent nécessaires. La fermeture quitte le client, sans fonctionnement garanti
en arrière-plan ; périphériques physiques, Web Push et installation signée entre versions
restent à qualifier sur les plateformes concernées.

Sources : [installation et usages desktop](../user/desktop.md),
[architecture desktop](../../../project/decisions/0292-desktop-client.md),
[politiques et tests desktop](../dev/desktop.md).

### Partager un outil ou montrer une fenêtre depuis le poste

Le menu **Galaris → MCP locaux** du client Windows/Linux permet de découvrir ou d’importer une configuration et de choisir le serveur MCP à partager. Avec le droit de modifier les Services, activez son relais puis configurez la connexion et les outils de l’agent. Le poste doit rester éveillé et le client ouvert. Dans le Chat texte, l’agent peut aussi demander une capture. Sur le poste à l’origine du message, choisissez l’écran ou la fenêtre, vérifiez l’aperçu et décidez de l’envoi à chaque demande. [Guide du client desktop](../user/desktop.md)

### Chargement, session et actualisation

Les vues lourdes, éditeurs et onglets se chargent à leur ouverture. Un échec propose **Réessayer**
sans recharger la page ni effacer les saisies. Les sélections d’agents mutualisent les lectures
simultanées par périmètre, sans résultat conservé entre ouvertures ; les civilités, groupes et
paramètres utilisent leurs caches de session bornés. Les sauvegardes invalident les caches concernés,
et la déconnexion les vide. Un rechargement complet permet de voir immédiatement les changements
d’une autre session. Les miniatures et aperçus du chat se chargent près de la zone visible ;
les messages et la rédaction restent utilisables. Les avatars mutualisent leurs lectures et
s’invalident après remplacement ou suppression. Ces mécanismes ne constituent pas une mesure
chiffrée de gain de performance.

Les vérifications de mise à jour sont réessayées même si l’indicateur réseau du navigateur reste
à tort hors ligne. Le mode développement désactive le cache PWA. Les chargements communs
d’identité, d’agents et de privilèges mutualisent les demandes concurrentes et ignorent les
réponses d’une ancienne session pour éviter les rafales de requêtes et les remplacements tardifs.

Les catalogues français et chinois se chargent au premier usage ; le changement de langue
s’applique après leur lecture et rejette un choix devenu périmé. Un échec permet de réessayer,
avec l’anglais disponible au démarrage. La PWA restaure son thème et signale sa couleur à Chrome
au retour au premier plan ; le renouvellement du manifeste/WebAPK Android reste géré par Chrome.
Son fond natif de secours est sombre, indépendamment de la couleur momentanée de l’interface.

Les instantanés des catalogues sont isolés par session et rôle. Un renouvellement de token
conserve les données ; une déconnexion ou un changement de rôle les réinitialise. Les lectures
et sauvegardes concurrentes gardent leur propre diagnostic : une action réussie n’efface pas
l’erreur d’une autre. Les réponses d’un ancien fichier, agent ou formulaire ne remplacent pas
la sélection courante. Les lectures périodiques concernées s’arrêtent dans un onglet masqué,
puis reprennent à son retour ; les événements temps réel restent traités.

Sources : [guide utilisateur](../user/README.md), [PWA](../user/pwa.md),
[onboarding](../../../back/app/onboarding/), [shell](../../../front/app/index/),
[aides par compte](../../../back/core/user/help_service.py), [navigation](../user/navigation.md),
[première mission](../../../front/browser-tests/work-experience.spec.mjs),
[carte des menus](../architecture/generated/navigation.md),
[attente HTTP](../../../front/core/apiWaiting.test.mjs).

<a id="comptes"></a>
## 3. Comptes, rôles et équipes

### Comptes et sessions

- Création du premier compte administrateur sur une instance vierge. Les inscriptions suivantes
  sont fermées par défaut ; l’administrateur peut les ouvrir dans les préférences Système.
  Un compte ainsi créé reçoit ses droits par attribution de rôle.
- Connexion, déconnexion et modification du profil. **Mes préférences** rassemble identité,
  langue, sécurité, modèles, voix, identités de messagerie et affichage documentaire du chat.
- Gestion des utilisateurs : création, consultation, modification, activation et suppression selon
  les privilèges ; protection du dernier accès administrateur.
- Nom affiché et avatar personnel : téléversement, affichage et suppression.
- Choix personnel du profil de modèles et de la voix, également administrable pour un autre compte
  par un utilisateur autorisé. Ces choix servent notamment à la dictée et à la lecture des documents.
- Second facteur **TOTP** : préparation, confirmation, consultation de l’état, désactivation et
  régénération des codes de secours. Les codes de secours sont à usage unique.
- Protection contre les tentatives de connexion répétées ; renouvellement de session par jetons
  rotatifs et révocation de la famille de sessions concernée.
- Une connexion explicite attend le chargement de l’identité avant de fermer le formulaire ;
  une erreur reste affichée et une réponse tardive d’une ancienne session ne remplace pas le compte courant.
- Gestion de tokens personnels : création avec libellé, activation, désactivation et suppression.
  Les tokens d’intégration sont distincts des tokens MCP par agent.

### Inviter une personne et préparer son accueil

Dans **Administrer → Utilisateurs & Droits**, ouvrez la fiche du compte pour attribuer ses rôles et ses équipes. Avec le SMTP de la plateforme configuré, choisissez l’invitation par e-mail. Le destinataire dispose de 24 heures pour définir son mot de passe en suivant le lien. Si l’envoi échoue, le compte reste en attente et un nouvel envoi remplace le lien précédent. [Inviter un collègue et reprendre un envoi en échec](../admin/README.md#invite-colleague)

À la connexion, un membre retrouve ses équipes et les agents qu’il peut contacter. Il peut ouvrir la fiche d’un coéquipier. Dans **Connexions**, il peut consulter le Service et l’état de la connexion d’un agent de son équipe. L’accès aux paramètres et leur modification demandent des droits de gestion. [Parcours par rôle](../user/navigation.md)

### Droits et rôles

La gestion des comptes, du profil, du mot de passe, de l’avatar, du MFA, des préférences personnelles
et des jetons personnels/MCP exige une **session web authentifiée**. Un jeton API, même administrateur,
ne permet pas ces mutations, ne donne pas accès à la gestion des jetons et ne peut obtenir un JWT
web par renouvellement ou changement de rôle. Les privilèges métier restent requis dans le web.

Galaris applique un **RBAC**, c’est-à-dire des droits regroupés en rôles puis affectés aux personnes.
L’administration permet de gérer les privilèges, les rôles, leurs affectations et des listes de
privilèges. Un utilisateur peut sélectionner son rôle actif et son affectation par défaut selon
les possibilités qui lui sont accordées.

Les droits portent séparément sur la consultation, l’édition, l’administration et certaines actions
spécifiques. Les menus utilisent ces droits, mais les API et les accès aux ressources les vérifient
aussi. Être manager d’un agent, membre d’une équipe ou lecteur d’un document sont des relations
complémentaires : elles ne donnent pas automatiquement tous les droits d’administration.

Les Contacts, Fichiers, indexations, historiques texte/voix, appels LLM, Permissions,
modèles, profils et harnais possèdent leurs droits propres. Les rubriques de Préférences
se délèguent également par fonction : les droits système ne donnent pas accès à tous les
réglages. Les catégories de privilèges sont traduites à l'installation, puis administrables ;
renommages, suppressions et déplacements survivent aux synchronisations. Elles ne confèrent
aucun droit. Le [guide des privilèges](../admin/privileges.md) détaille les codes, les
périmètres et la reprise ponctuelle des rôles existants.

Les vues composites conservent les droits de chaque domaine source : un Sujet, un aperçu ou une
travail lié n’ouvre pas un historique, Document ou Dataset autrement interdit. Lecture et édition
se délèguent séparément, y compris pour les réglages par fonction. Une approbation exige aussi le
privilège de décision actuel du répondant désigné ; rétablir un droit révoqué ne rejoue pas une
ancienne réponse.

### Équipes et autorisations de dialogue

- Créer, renommer, supprimer et réordonner des équipes ; le réordonnancement fonctionne par glisser,
  au toucher et au clavier.
- Ajouter ou retirer des humains et des agents ; chacun peut appartenir à plusieurs équipes.
- Consulter les effectifs et les membres ; rechercher les humains et sélectionner les agents.
- Deux membres partageant une équipe peuvent utiliser les dialogues autorisés par les canaux.
  Le manager conserve l’accès à ses agents ; l’administrateur disposant du droit global peut les
  contacter. Entre agents, la portée de chaque connexion de messagerie précise si les échanges
  sont interdits, limités aux équipes communes (défaut) ou autorisés plus largement.
- Les autorisations ne se transmettent pas par un troisième membre et ne donnent pas accès aux
  conversations personnelles d’autres humains.
- Retirer un droit bloque les nouveaux échanges et les nouveaux fragments de réponse concernés.
  Un travail déjà admise conserve son propre cycle de vie.
- Le partage d’un document avec une équipe suit les membres actuels de cette équipe. Il reste
  distinct de l’autorisation de chat.

Les appels vocaux natifs utilisent leur privilège spécifique `CHAT_CALL` dans une conversation
personnelle ; les règles d’équipes ne doivent pas être interprétées comme leur seul contrôle.

Les agents consultent l’annuaire mixte avec `team_list` et `team_members`, sans délégation
Agent. Ils peuvent découvrir les équipes vides, filtrer les membres humains ou agents
et paginer les résultats ; les comptes humains ne livrent ni adresse électronique ni détail
de compte. `agent_list` accepte aussi un filtre d’équipe. Cette découverte n’accorde aucun
droit de contact, de partage ou de gestion.

Sources : [comptes](../../../back/core/user/router.py), [autorisations](../../../back/core/authorize/router.py),
[équipes](../user/teams.md), [contrat des équipes](../../../back/core/team/contracts.py).

<a id="agents"></a>
## 4. Identité et gestion des agents

Un agent garde son identité à travers les conversations, les travaux et les changements de modèle.
Sa fiche permet de renseigner :

- son code système stable, son prénom obligatoire, son nom facultatif, sa civilité et son avatar ;
- son intitulé de poste, sa fiche de poste et sa personnalité en texte enrichi ;
- son manager humain et ses appartenances aux équipes ;
- son profil de modèles, sa voix et son harnais d’exécution ;
- ses connexions aux outils, ses compétences autorisées et son accès MCP.

Un agent peut porter seulement un prénom. La création et les modifications refusent un prénom
vide ou composé d’espaces ; le nom peut être omis ou effacé sans empêcher l’enregistrement.

Les fiches, avatars et civilités sont administrables selon les droits. Le code permanent sert aux
intégrations et aux espaces de travail ; il ne change pas pendant la vie de l’agent. La suppression
libère ce code pour un nouvel agent sans effacer l’historique ; les anciens agents archivés libèrent
également leur code lors de sa réutilisation. Un doublon actif produit une erreur explicite.
Les sélecteurs d’agents
filtrent selon l’action : agents administrables pour une modification, interlocuteurs autorisés
pour un chat, membres possibles pour une équipe.
La lecture des avatars suit le périmètre du sélecteur sans exiger l’administration des agents ;
leur téléversement et leur suppression conservent leurs droits distincts.

Les civilités standard suivent la langue de l’interface ; les libellés personnalisés restent
ceux saisis par l’administrateur. Leur initialisation préserve les suppressions et personnalisations.

Les agents peuvent découvrir les collègues disponibles et lire leur fiche détaillée avec les
outils `agent_list` et `agent_get`. Une délégation conserve l’auteur de la demande et le destinataire ;
elle ne transforme pas silencieusement l’agent exécutant en un autre agent.

Les résultats de l’annuaire exposent aussi une URI `galaris://agent/<id>` permettant de relire
le profil courant, notamment sa fiche de poste et sa personnalité, sous les droits applicables.

La fiche donne également accès au statut du harnais, aux opérations de cycle de vie disponibles,
aux logs et aux travaux qui empêchent un changement d’environnement. Elle fournit l’URL MCP et les
tokens à utiliser pour connecter un client externe au périmètre de cet agent.

### Administration déléguée et portraits

Le service **Agent** expose `agent_list` et `agent_get` en mode `usage` par défaut. Avec une
délégation, il permet de créer, modifier et supprimer des agents, et de gérer leurs équipes,
connexions, permissions locales, harnais et références partagées. Les commandes d’administration
vérifient les droits du responsable humain actif. La portée locale de la connexion s’intersecte avec ce périmètre
humain, dont seul `AGENT_MANAGE_ALL` permet l’extension globale.
Elle ne permet pas à l’agent de se supprimer, de changer son propre responsable ou d’attribuer
des connexions administratives. Les services système restent protégés et une révocation vaut
aussi pour un serveur MCP déjà ouvert.

La fiche s’ouvre immédiatement, puis charge ses sélecteurs ; les civilités sont parcourues
au-delà de la première page. Les actions Sur demande exigent un accord humain explicite ou
une autorisation permanente correspondante. Changer de responsable invalide les autorisations
mémorisées de harnais.

Un avatar peut être téléversé, lu depuis une URI autorisée ou généré à partir de l’identité et
de la personnalité de la cible. La génération utilise le modèle image du profil de l’appelant,
attend l’enregistrement et ne crée pas de Process. Les trois parcours enregistrent un JPEG
optimisé d’au plus **500 × 500 pixels**, proportions et orientation préservées, sans agrandissement
ni métadonnées EXIF. Une erreur, une révocation ou une modification concurrente conserve l’avatar
courant ; les lectures tardives ne le remplacent pas. La disponibilité de la génération exige
une ressource image configurée, sans repli implicite vers le modèle texte.
Dans la fiche agent, **Générer un avatar** ouvre une modale où saisir les consignes avant
de lancer la génération avec le profil LLM par défaut. Les consignes précisent notamment
le style, y compris un portrait humain réaliste, et restent disponibles après un échec.
L’agent utilise `agent_avatar_generate` pour régénérer et remplacer le portrait d’une cible
autorisée via le service Agent.

Toute modification de la fiche agent pendant une génération empêche son remplacement, y compris
un avatar remplacé puis restauré ; l’état courant reste conservé.

Sources : [contrat Agent](../dev/agent-admin.md),
[délégation et parcours MCP](../../../back/app/agent/tests/test_agent_admin.py),
[administration des autorisations](../admin/service-administration.md).

### Assistant Galaris proposé à l’installation

Un agent **Galaris** est proposé une seule fois, avec une mission d’aide à la compréhension,
à la configuration et à l’administration de la plateforme. Il utilise le **harnais interne**,
suit le **profil LLM courant** et dépend du premier administrateur actif. Sur une installation
vierge, sa création attend l’inscription de cet administrateur ; une installation existante
reçoit également la proposition à la synchronisation de la base.

Ses connexions et compétences ordinaires sont initialisées. Ses connexions **Galaris**,
**Agent** et **Services** sont activées lors de cette création. Galaris porte les fonctions
documentaires et les inspections autorisées par la portée de Services. Les compétences `galaris-knowledge`, `galaris-lab`
et `galaris-plugin-development` sont autorisées individuellement pour cet assistant, tout en restant désactivées
globalement. La connexion Lab reste inactive : disposer de la compétence ne suffit pas à exécuter ses outils.

Lors de cette création, Services, Agent et Compétences sont actifs en portée de gestion `all`.
Chat est actif avec la portée de communication inter-agents `all`.
Objectifs et Processus démarrent actifs en portée personnelle.
Les assistants déjà initialisés ne reçoivent pas automatiquement cet élargissement ; leurs
restrictions et désactivations restent conservées.

L’agent reste entièrement personnalisable : identité, mission, profil, harnais et autorisations.
Les synchronisations suivantes préservent ces choix, les révocations et sa suppression ; elles ne
le recréent pas après renommage ou suppression dans l’application. Si le code `galaris` existe
déjà, un suffixe permet de créer la proposition sans modifier l’agent préexistant. L’assistant
exige toujours un modèle utilisable et les connexions nécessaires pour agir.

Sources : [schémas Agent](../../../back/app/agent/schemas.py),
[API Agent](../../../back/app/agent/router.py), [interface Agent](../../../front/app/agent/),
[initialisation](../../../back/app/agent/defaults.py),
[garanties de personnalisation](../../../back/app/agent/tests/test_default_agent.py).

<a id="modeles"></a>
## 5. Modèles IA, profils et fournisseurs

### Connecter et inventorier des ressources IA

L’administration des modèles permet de :

- choisir un fournisseur dans le catalogue ou définir un serveur compatible personnalisé ;
- configurer son URL, ses paramètres, son authentification et son activation ;
- tester la connexion, découvrir ses modèles et ressources, puis sélectionner celles à utiliser ;
- enregistrer un code Galaris stable, un libellé, le nom technique du modèle et ses capacités ;
- consulter ou renseigner contexte maximal, modalités d’entrée/sortie et informations tarifaires ;
- distinguer les ressources texte, décision, vision, documents, embeddings, images, transcription, voix,
  analyse audio/vidéo, musique, bruitages et génération vidéo ;
- récupérer des métadonnées tarifaires disponibles ; le bridge `models_dev` enrichit le catalogue ;
- installer ou supprimer un modèle lorsque le fournisseur expose cette gestion, notamment Ollama ;
- connecter et déconnecter l’authentification par code d’appareil pour le profil qui la prend en charge.

Une capacité déclarée par un fournisseur n’est pas une promesse pour tous ses modèles : le catalogue
et la ressource choisie déterminent les fonctions effectivement disponibles.
La configuration d’un fournisseur s’enregistre automatiquement après un test de connexion réussi,
et les modifications suivantes des champs concernés sont enregistrées sans bouton de sauvegarde.
Une même ressource peut cumuler plusieurs capacités, par exemple texte, vision et documents ;
leur sélection est conservée lors de l’enregistrement et de la réouverture du modèle.

Le catalogue du fournisseur propose un sélecteur de type de ressource, incluant **Documents / PDF**
et **Décision**. Le filtre documentaire retient les modèles déclarant des **fichiers en entrée et
du texte en sortie** ; des métadonnées incomplètes peuvent masquer un modèle compatible. La
découverte multimodale conserve toutes les capacités d’un même modèle ; le rafraîchissement
explicite permet de renouveler les métadonnées disponibles.

La page **Fournisseurs & Modèles** s’ouvre par défaut sur **Fournisseurs**, sauf si le lien demande
un autre onglet autorisé. L’onglet **Modèles utilisés** conserve la configuration des profils et
le configurateur de clients externes ; le bloc explicatif déroulant sur l’accès API par profil
a été retiré, sans supprimer l’API ni les configurations de clients.

Tous les champs de clés fournisseur restent masqués, sans action de révélation. Une clé
enregistrée est représentée par l’indicateur fixe `**********`, jamais par sa valeur.
Le libellé reste visible en petit à l’intérieur de chaque champ pour identifier la clé.
Un champ vide conserve le secret ; une nouvelle saisie le remplace ; le bouton de suppression
le retire après confirmation. Une clé obligatoire supprimée désactive le fournisseur, tandis
qu’une clé facultative supprimée conserve son état. Ces règles couvrent les connexions du
catalogue, les connexions personnalisées et la clé de gestion OpenRouter.

Pour les appels Chat/Responses sans budget explicite, Galaris demande la capacité de sortie publiée
du modèle, dans la place estimée restante du contexte. Le catalogue models.dev peut compléter les
métadonnées ; la découverte est conservée cinq minutes. Les modèles déjà configurés en bénéficient.
Un budget explicite reste prioritaire ; sans capacité connue, le défaut fournisseur s’applique.
La compaction et les historiques Responses distants n’utilisent pas ce calcul local. Une sortie
tronquée par la limite physique ne valide pas le travail.

Le proxy Responses complète les arguments d’une fonction lorsque le fournisseur n’envoie leur
fin que dans un événement terminal d’arguments ou de fonction. Il conserve le préfixe déjà reçu
et les appels distincts ; une contradiction provoque un échec avant l’exécution de l’outil.
Voir les [contrats du proxy](../../../back/tests/test_llm_call_trace.py).

### Actualisation nocturne des tarifs des modèles

Les modèles configurés peuvent actualiser leurs tarifs d’entrée, de sortie et de lecture du cache
chaque nuit vers **3 h dans le fuseau de l’installation**, avec rattrapage après une interruption.
Les tarifs du fournisseur sont prioritaires ; models.dev complète les champs manquants pour le
même fournisseur et l’identifiant exact du modèle. Chaque tarif importé conserve sa source et sa
date. Une valeur absente ou invalide préserve le tarif courant ; un zéro explicite reste nul.
Un échec conserve les tarifs et dates précédents, avec un nouvel essai après 30 minutes.

Dans l’éditeur du modèle, désactiver **Actualiser les tarifs chaque nuit** permet de conserver
des prix manuels ou négociés. Les appels historiques gardent leurs tarifs et coûts enregistrés.
La fraîcheur dépend des informations publiées par les sources.

Sources : [configuration des modèles](../user/navigation.md),
[actualisation des tarifs](../../../back/app/llm/pricing_sync.py),
[garanties tarifaires](../../../back/app/llm/tests/test_pricing_sync.py).

### Configuration initiale facultative OpenRouter

Une **installation neuve** reçoit un fournisseur OpenRouter sans clé API, neuf modèles et un
profil **Défaut** prérempli. Cette proposition ne fait aucun appel réseau et ne fournit aucun
compte, secret ou tarif propre à une installation. Il faut configurer l’accès au fournisseur ou
remplacer les affectations avant de pouvoir utiliser les ressources concernées.

| Ressource livrée dans la configuration | Affectation initiale |
|---|---|
| DeepSeek V4.1 Flash 1017 | Les quatre niveaux texte et la vision |
| GPT 5.4 Nano | Documents |
| Whisper large v3 | Transcription |
| MiniMax Hailuo 3 Max | Génération vidéo |
| Google Lyria 3 Clip Preview | Génération musicale |
| TypeSafe Jev 1.13 | Décision |
| Qwen3 Embedding 4B | Embeddings |
| Google Nano Banana Pro / Gemini 3 Pro Image | Génération d’images |
| NVIDIA Nemotron 3 Nano Omni (free) | Compréhension audio et vidéo |

Les niveaux texte ont respectivement les efforts `none`, `low`, `medium` et `high`. Le repli
des décisions vers le texte est autorisé initialement. Ce tableau décrit les références
enregistrées par Galaris, sans garantir leur disponibilité commerciale distante.

La proposition appartient ensuite à l’administrateur : modifications, renommages et suppressions
sont conservés. **Les bases existantes ne sont pas préremplies.** Pour supprimer le dernier profil,
il faut d’abord en créer un remplaçant, éventuellement vide. Les prix peuvent être actualisés
avec le mécanisme habituel du fournisseur.

### Profils et choix des modèles

Créer plusieurs profils permet de changer une politique de modèles sans reconfigurer chaque agent.
Un profil peut devenir le **profil courant**, être sélectionné explicitement par un agent ou être
choisi dans les préférences d’un humain.

Les modèles texte sont répartis en quatre niveaux communs :

| Niveau | Usages courants affectés par le code |
|---|---|
| **Ultra low** | Mécanismes Dream utilisant un modèle |
| **Low** | Dispatcher et conversations courtes |
| **Standard** | Exécution standard |
| **High** | Exécution high, Planner et Lab |

Chaque niveau peut aussi porter un **effort de raisonnement**. Ce réglage du fournisseur est distinct
de la complexité `standard` ou `high` du travail. Les usages spécialisés disposent de leurs propres
sélections : vision, documents, audio, vidéo, génération sonore, musicale et vidéo, images,
transcription et embeddings. La voix se choisit sur l’agent ou l’utilisateur.

Le profil comporte également une sélection **Décision**, facultative et réservée aux ressources
annonçant cette capacité, avec sa politique de repli. Les niveaux texte du tableau restent les
modèles génératifs utilisés en l’absence de spécialisation ou lorsque le traitement doit rédiger.

**Un profil explicitement sélectionné est exclusif.** S’il manque une ressource, Galaris ne la prend
pas silencieusement dans un autre profil. Sans sélection particulière, l’agent ou l’humain suit le
profil courant. L’interface permet de créer, modifier, supprimer et activer les profils.

Les appels texte passent par **Pydantic AI**, ses profils SDK et les contraintes de l’endpoint
pour adapter raisonnement, plafonds de tokens et échantillonnage. Un routeur ne reçoit pas un
profil deviné à partir du préfixe d’un modèle ou emprunté arbitrairement à un autre fournisseur.
Les extensions inconnues sont transmises au fournisseur. Un refus explicite de paramètre avant
génération peut autoriser le retrait du réglage optionnel concerné, puis un nouvel essai borné.
Cette négociation ne retire ni messages, ni outils, ni budget, ni format de sortie ; un timeout,
un quota ou un flux partiel ne déclenche pas ce retrait. Les incompatibilités fonctionnelles
restent des erreurs explicites. L’activité conserve l’effort demandé même si sa valeur est
traduite. La [matrice des paramètres](../dev/provider-parameters.md) décrit les contrats vérifiés
par des transports simulés, sans appel facturable aux services externes.

<a id="fallback-profiles"></a>

### Profil secondaire et capacité des fournisseurs

Avec `LLM_PROFILE_EDIT`, choisissez ou effacez le **Profil de secours par défaut** dans
**Configurer → Fournisseurs & modèles → Modèles utilisés**. Le **Profil principal** définit
le profil courant de l’instance. Le **Profil affiché** sélectionne les affectations de modèles
à consulter ou à modifier. Les trois sélections sont indépendantes.

Le **Profil secondaire (secours)** d’un agent est prioritaire pour tous ses usages. Les agents
sans secondaire héritent du profil de secours de l’instance. Après une défaillance admissible
du fournisseur, une inférence texte ou structurée peut essayer une fois le modèle du même usage
dans le profil de secours retenu. Un usage vide ou un modèle identique laisse l’appel sans
secours. En cas de refus d’accès à l’abonnement ChatGPT, la bascule exige un modèle hors
abonnement chez un fournisseur API actif. Les travaux Mail automatiques et leurs travaux délégués
suivent cette règle lorsqu’elles devraient utiliser un abonnement personnel ChatGPT.
Le détail du travail indique si un modèle de secours admissible était disponible.

Le harnais interne peut basculer pendant un flux et conserve ce choix jusqu’à la fin du run,
avec les résultats d’outils déjà acquis. Les journaux enregistrent
les appels, les coûts et le motif de bascule. Les candidats explicites du Lab restent fixes ;
un flux brut de passerelle déjà publié ne change pas de fournisseur. Les refus de contenu,
annulations, autorisations et budgets ne sont pas contournés par ce secours.

La concurrence des appels est réglable **par fournisseur**, partagée entre ses modèles.
L’ordonnanceur distingue voix en direct, conversation texte et traitements de fond, réserve
de la capacité aux dialogues et fait progresser les demandes anciennes. À priorité égale,
il répartit la capacité entre propriétaires de travail et conserve leur ordre interne.
Les fournisseurs ont des files indépendantes ; annuler une attente libère sa réservation.
Réduire une limite laisse finir les appels engagés ; zéro signifie sans limite applicative.
Cette admission locale ne remplace ni les quotas ni les limites du service distant.

La transcription en direct reçoit la priorité voix dès l’arrivée du son ; la transcription de
fichiers et les travaux lancées depuis une conversation restent du travail de fond. Chaque travail
possède son propre contexte de rotation. Les autres demandes conservent leur tour, run, Process,
source, agent ou demandeur selon le cas : des utilisateurs partageant un profil ne deviennent pas
un propriétaire unique. Cette attribution ne change ni la priorité ni les droits.

Sources : [API de configuration des profils](../../../back/app/llm/profile_router.py),
[sélection du modèle de secours](../../../back/app/llm/llm_service.py),
[tests du secours](../../../back/tests/test_profile_fallback.py),
[profils d’agent](../../../back/app/agent/schemas.py),
[ordonnanceur fournisseur](../../../back/app/llm/provider_scheduler.py),
[garanties d’admission](../../../back/app/llm/tests/test_provider_scheduler.py).

### Contrats des décisions

Le modèle Décision traite des questions à choix fermés et ses réponses sont validées avant
application. L’adaptateur disponible passe par OpenRouter ; une ressource limitée aux décisions
n’est pas utilisable comme modèle de chat. Sans sélection Décision, les parcours texte existants
restent utilisables, y compris avec un unique modèle local.

| Parcours | Rôle de Décision | Rôle conservé pour le texte ou les règles |
|---|---|---|
| Dispatcher travail et admission des pairs IA | Choisir parmi les routes, efforts et autres choix autorisés | Droits, politique du harnais et choix déterministe sans appel si une seule route/effort reste possible |
| Sujets des activités et messages | Réutiliser un sujet, détecter une continuité ou demander un nouveau dossier | Rédiger le titre, la description et les mots-clés d’un nouveau sujet ; appliquer la politique de création |
| Extraction Memory par Dream | Ignorer une source sans fait durable, rattacher des faits déjà couverts ou demander l’extraction | Rédiger et valider les connaissances nouvelles ou incomplètement couvertes |
| Acquisition Memory | Confirmer l’équivalence complète avec un candidat proche | Recherche, droits, conservation des faits et rattachement idempotent de provenance |
| Monitoring Goal | Choisir `CONTINUE` ou `STOP` sur les preuves du cycle | Conserver le résultat de la Work ; aucune génération de suivi, revue ou substitution par un modèle texte |

Planner et apprentissage restent génératifs. Sans modèle Décision, les Goals poursuivent
leur planning sans clôture automatique. Les règles déterministes de
maintenance et de transition n’ajoutent pas d’appel de décision.

La politique **repli texte en cas d’échec** peut autoriser un seul appel au modèle du **même
profil** : niveau low pour le dispatcher, ultra low pour Dream. Elle peut être désactivée.
Un profil personnel sans spécialisation n’emprunte pas celle du profil global. Les refus
d’authentification, d’autorisation ou de paiement, l’annulation, l’arrêt et la perte de lease ne
deviennent pas un contournement par un autre modèle. Une confiance faible ne déclenche pas à elle
seule un repli ; les probabilités absentes ne sont jamais inventées.

La requête durable fige les choix, modèles et paramètres. La trace distingue l’appel spécialisé
du repli éventuel, conserve leurs coûts et précise l’origine de la réponse et la raison du repli.
Une reprise refuse une configuration de modèle ou de connexion devenue incompatible. Il n’y a
pas de délai supplémentaire propre à Décision imposé par défaut ; le plafond commun de durée
d’un appel LLM, les échéances explicites et les limites du workflow s’appliquent. Le gain de
qualité, de coût ou de rapidité se mesure dans le Lab : une décision
suivie d’une rédaction peut ajouter un appel.

Sources : [décisions par profil](../../../back/app/llm/profile_decisions.py),
[inférence spécialisée](../../../back/app/llm/decision_service.py),
[garanties des workflows](../../../back/tests/test_decision_workflows.py),
[configuration initiale](../../../back/app/llm/initial_configuration.py).

### Fournisseurs présents dans le dépôt

| Intégration | Rôle dans Galaris |
|---|---|
| **OpenAI API** | Modèles et services IA exposés par le bridge, dont texte, médias et temps réel selon la ressource. |
| **OpenAI Codex par authentification d’appareil** | Connexion personnelle distincte de la clé API ; règles d’autorité liées au propriétaire humain. |
| **Anthropic API** | Accès aux modèles Anthropic via le contrat de fournisseur. |
| **Google Gemini** | Modèles multimodaux et services déclarés, dont génération d’images, embeddings et voix selon ressource. |
| **Google Cloud TTS** | Catalogue et synthèse vocale dédiés. |
| **OpenRouter** | Accès multi-modèles, découverte et services multimodaux enregistrés. |
| **Mammouth AI** | Texte, vision, embeddings, images et compréhension audio/vidéo intégrés au catalogue. |
| **DeepSeek** | Modèles texte et adaptation de protocole selon le modèle. |
| **Fireworks** | Modèles texte, vision, images et embeddings déclarés. |
| **Groq** | Inférence texte/vision et transcription déclarées. |
| **Mistral** | Texte, vision et embeddings déclarés. |
| **Hugging Face** | Chat et vision, embeddings, transcription, synthèse vocale et images selon les modèles servis et les routes intégrées. |
| **Together, Cerebras, xAI, NVIDIA, Cohere, Perplexity** | Bridges dédiés pour découverte, adaptation des modèles et capacités propres à chacun. |
| **ElevenLabs** | Synthèse, transcription, génération musicale et bruitages selon le service sélectionné. |
| **SunoAPI.org** | Service tiers de génération musicale et sonore ; compte distinct d’un abonnement Suno. |
| **BytePlus LAS** | Génération vidéo, notamment via Seedance. |
| **Azure Speech** | Synthèse vocale avec configuration régionale. |
| **Ollama** | Modèles locaux, découverte et gestion des modèles. |
| **models.dev** | Métadonnées de modèles ; ce n’est pas un moteur d’exécution. |

Les intégrations sont détaillées dans les [bridges fournisseurs](../architecture/flows/llm-provider-bridges.md).
Les capacités commerciales, quotas et modèles disponibles restent ceux du compte externe configuré.

Pour Hugging Face, ouvrir **Modèles → Fournisseurs**, sélectionner la connexion existante,
puis la catégorie Embeddings, Transcription, Synthèse vocale ou Images. Ajouter un modèle
du catalogue et l'affecter à l'usage correspondant dans un profil. Le jeton doit autoriser
Inference Providers. Les catalogues suivent les modèles actifs des routes intégrées :
HF Inference et DeepInfra pour les embeddings/transcriptions, DeepInfra pour la voix MP3,
HF Inference pour les images. La voix temps réel, la musique, la vidéo et l'édition
d'images ne sont pas proposées par ce bridge. Une liste vide signifie qu'aucun modèle
actif n'est disponible sur les routes intégrées pour cette catégorie.

### Utiliser Galaris comme passerelle de modèles

Galaris expose des façades compatibles avec **Chat Completions**, **Responses** et **Messages
Anthropic**, avec découverte de modèles et comptage de tokens sur la façade Anthropic. Des clients
externes, dont Claude Code, peuvent ainsi utiliser les modèles configurés tout en conservant la
traçabilité Galaris.

Les codes de modèles explicites sont prioritaires. Des alias de familles ou de niveaux peuvent se
résoudre vers les quatre niveaux du profil : Haiku vers ultra low ; Sonnet/Luna vers low ;
Opus/Terra vers standard ; Fable/Sol vers high. Ce sont des correspondances Galaris, pas une
équivalence universelle entre les produits portant ces noms.

Les abonnements personnels conservent leur propriétaire. Le contrôle suit l’utilisateur à l’origine
du travail et ses délégations ; une identité technique ne permet pas d’emprunter l’abonnement
personnel d’un autre utilisateur. Le suivi distingue coût d’inférence, coût facturé ou estimé,
usage sous abonnement et éventuelles données manquantes.

L’utilisation de la connexion personnelle ChatGPT exige une confirmation explicite enregistrée
dans la configuration du fournisseur. Sa révocation bloque les appels, même si l’authentification
est encore connectée ; un changement de propriétaire exige une nouvelle confirmation.

### Limites de l’abonnement ChatGPT

Le catalogue du compte propose aussi une ressource **Fast** distincte lorsque le fournisseur
annonce ce mode pour le modèle. La variante conserve les capacités et la fenêtre de contexte
du modèle standard et peut être choisie séparément dans les profils. Elle utilise le même
modèle avec le niveau de service prioritaire et une consommation d’abonnement plus élevée ;
aucune variante n’est inventée pour un modèle qui ne l’annonce pas.
Voir les [garanties des variantes Fast](../../../back/bridge/openai/tests/test_fast_models.py).

La configuration du fournisseur connecté par authentification d’appareil affiche les fenêtres
d’utilisation renvoyées par le compte ChatGPT : **pourcentage consommé**, durée de la fenêtre et
date de réinitialisation lorsqu’elles sont disponibles. L’heure de vérification et une action
d’actualisation permettent de distinguer la donnée consultée d’un suivi permanent.

Ces limites portent sur **l’ensemble du compte**, y compris ses usages hors de Galaris. Leur
consultation ne lance pas d’inférence. Elle exige les droits d’administration du fournisseur,
un titulaire valide et une authentification utilisable. Une erreur ou une fenêtre absente est
signalée comme indisponible, sans fabriquer un quota de remplacement. Cette vue ne constitue
ni un budget par agent ni une mesure de la facture des modèles API.
Le solde des crédits supplémentaires du compte apparaît en crédits à côté des fenêtres,
sans jauge de solde. Zéro reste visible ; une valeur absente ou un accès illimité n’est pas
converti en zéro. Le rafraîchissement relit ce solde avec les fenêtres.

Sources : [lecture des quotas](../../../back/bridge/openai/codex_quota.py),
[contrôles et erreurs](../../../back/bridge/openai/tests/test_quota.py).

Le panneau **Consommation et crédits** est commun aux fournisseurs qui déclarent un lecteur :
ChatGPT, ElevenLabs, Mammouth AI, OpenRouter, DeepSeek et SunoAPI.org. Il affiche les montants
connus dans leur unité et précise la portée compte/clé. Les soldes sans plafond n’ont pas de
jauge ; les zéros et dépassements restent visibles. Mammouth expose les crédits API séparément
des quotas de son application ; OpenRouter nécessite une clé d’administration pour les crédits
globaux et expose sinon le montant restant pour la clé. OpenRouter affiche seulement ce
montant, sans jauge ni pourcentage calculé sur les achats cumulés. Les données sont lues à l’ouverture,
sur demande et **toutes les cinq minutes tant que le panneau reste ouvert**, sans inférence.
Fireworks n’affiche aucun panneau de solde ou de consommation, car le solde ne peut pas
être lu avec la clé API ; son plafond mensuel ne remplace jamais l’argent disponible.

Sources : [contrats communs](../../../back/app/llm/provider_facade.py),
[tests fournisseurs](../../../back/app/llm/tests/test_provider_quotas.py),
[interactions](../../../front/browser-tests/provider-quota.spec.mjs).

### API publiques fondées sur les profils

Chaque profil possède un **Code API stable**, généré à sa création et conservé lors d’un renommage.
Les profils existants reçoivent ce code à la synchronisation de la base. Le client choisit un
usage du profil plutôt qu’un fournisseur concret ; une nouvelle affectation s’applique aux appels
suivants, sans rediriger un appel déjà admis.

| Sélecteur de modèle | Usage |
|---|---|
| `<profil>/text/ultra-low`, `<profil>/text/low` | Niveaux texte ultra low et low |
| `<profil>/text/standard`, `<profil>/text/high` | Niveaux texte standard et high |
| `<profil>/text/default` | Alias du niveau standard |
| `<profil>/embedding/default` | Modèle vectoriel du profil |
| `<profil>/decision/default` | Modèle de décision du profil |

Les URL communes sont `/api/profile/openai` et `/api/profile/anthropic`. Leurs catalogues
`/models` et `/v1/models` présentent les affectations disponibles de **tous les profils**, y compris
ceux qui ne sont pas courants ; `/api/profile/models` inclut aussi les usages spécialisés.
L’authentification utilise un **jeton API utilisateur** avec le droit d’accès à l’API LLM,
transmis en Bearer dans les deux protocoles.

- **Texte :** Chat Completions, Responses et compaction selon le support du fournisseur ; Messages
  et comptage de tokens côté Anthropic. Réponses ordinaires et flux restent disponibles.
- **Embeddings :** `/api/profile/openai/embeddings` accepte un texte ou de 1 à 2 048 textes non
  vides, conserve leur ordre et restitue l’usage disponible. Les formats sont `float` ou `base64` ;
  les dimensions dépendent du fournisseur. Les entrées déjà tokenisées ne sont pas acceptées.
- **Décisions :** `/api/profile/decisions` accepte les questions et critères fermés, puis renvoie
  les choix et leur origine spécialisée ou texte. Un échec récupérable peut utiliser le
  `text/standard` du même profil si la politique l’autorise ; la raison du repli est conservée.

Un usage absent, indisponible ou incompatible avec le protocole produit une erreur, sans emprunt
à un autre profil. Les messages et résultats d’outils fournis par un client utilisateur restent
du contenu : une URI de travail ou un nom de modèle dans ce contenu ne modifie ni le routage ni
la corrélation de l’appel. Les routes historiques `/api/llm/openai` et `/api/llm/anthropic` restent
disponibles pour les codes des modèles concrets.

### Préparer un client externe depuis l’interface

Depuis les usages LLM ou la page des jetons utilisateur, le configurateur **Claude Code / Codex**
propose les profils et niveaux texte actuellement disponibles. Il génère le contenu à copier
pour `.claude/settings.json` ou `~/.codex/config.toml`, avec l’URL de l’instance et le sélecteur
choisi. Le placement du secret est présenté séparément : configuration locale Claude Code ou
variable `GALARIS_API_TOKEN` pour Codex. Aucun secret existant n’est inséré dans le modèle de fichier.

La configuration Codex utilise Responses ; celle de Claude Code utilise Messages et affecte les
alias de familles aux niveaux du profil. Dans le fichier Claude généré, un niveau non configuré
reprend explicitement le modèle choisi ; cela ne crée aucun repli implicite côté serveur.
L’utilisateur fusionne ces extraits avec sa configuration locale. Le configurateur permet de
réessayer un chargement échoué et signale l’absence de modèles disponibles.

Sources : [API par profil](../user/profile-api.md), [guide Codex](../user/codex.md),
[guide Claude Code](../user/claude-code.md),
[garanties des passerelles](../../../back/tests/test_profile_gateway.py),
[configurations client](../../../front/browser-tests/client-config.spec.mjs).

### Inférences durables : lancer, suivre et contrôler une requête

Les requêtes texte, structurées et de protocole peuvent être enregistrées comme **inférences
durables** avant leur exécution autonome. Chaque inférence conserve la requête figée, l’autorité
du demandeur, ses corrélations, ses tentatives, les appels physiques au fournisseur et leurs
résultats. Les contrats de sorties structurées ont une clé versionnée, un schéma et un contexte
de validation ; un contrat inconnu ou incompatible est refusé.

| Action | Comportement observable |
|---|---|
| Créer | Admettre et persister la requête avant le travail du worker ; réutiliser une identité d’admission exige la même requête et la même autorité. |
| Préparer puis démarrer | Enregistrer la requête, l’autorité et la configuration sans appel fournisseur ; démarrer ensuite cette même identité. Modifier la requête exige une nouvelle inférence. |
| Lire | Retrouver requête, état, tentatives, résultat et coûts sans relancer le modèle. |
| S’abonner | Relire les messages persistés et suivre la tentative jusqu’à son unique résultat terminal ; reprendre depuis un curseur après déconnexion. |
| Mettre en pause | Interrompre la tentative, y compris si le fournisseur ne produit aucun fragment. |
| Arrêter | Demander l’arrêt en conservant les messages et résultats déjà enregistrés. |
| Reprendre | Créer une nouvelle tentative d’une inférence suspendue ou interrompue, à partir de la requête figée. |
| Rejouer | Créer une autre inférence liée à l’originale, sans réécrire l’histoire de celle-ci. |

L’API authentifiée `/api/llm/openai/inferences` expose création, lecture, commandes et flux SSE.
Elle vérifie le demandeur ou son périmètre de gestion. Les commandes possèdent des identifiants
idempotents. Les réponses Chat/Responses exposent `X-Galaris-Inference-Id` pour retrouver
l’inférence associée.

Fermer l’abonnement d’une inférence autonome ne l’annule pas. Les adaptateurs synchrones et HTTP
ordinaires conservent leur propre contrat d’annulation lors de l’abandon de l’appel. Une perte
de lease ferme les appels abandonnés et rejette les écritures tardives, sans relancer implicitement
le fournisseur. Les résultats des anciennes tentatives restent immuables et leurs traces sont
préservées pour la relecture.

La préparation des traces volumineuses ne conserve plus le verrou de finalisation des appels :
le journal peut continuer à enregistrer la progression et renouveler le lease pendant cette
préparation. Cette garantie de concurrence est couverte par les
[tests du cycle d’inférence](../../../back/tests/test_inference_lifecycle.py).

La reprise soumet de nouveau la requête et peut être facturée : elle ne reprend pas le calcul
interne du fournisseur token par token. Cette couche n’exécute pas d’effets d’outils ; les générations
Multimedia conservent leur cycle de vie propre.

`POST /api/llm/openai/inferences?prepared=true` prépare une inférence ; la commande `start` la
met en file. Les lectures exposent sa révision et son échéance. Les commandes peuvent fournir
`expected_revision` : une révision périmée est refusée, tandis qu’une répétition du même identifiant
de commande retrouve son reçu. Une échéance globale optionnelle, `deadline_seconds`, court dès
l’admission et inclut préparation, file, pauses et reprises ; reprendre ne la repousse pas.
Son expiration conserve les sorties partielles et les coûts, et arrête le transport local sans
prouver l’arrêt physique du fournisseur. Un rejeu explicite crée une autre inférence et peut
entraîner une nouvelle facturation.

Sources : [contrats d’inférence](../../../back/app/llm/contracts.py),
[façade](../../../back/app/llm/facade.py),
[contrôles durables](../../../project/decisions/0170-execution-scope-and-durable-controls.md),
[décision sur le cycle de vie durable](../../../project/decisions/0097-durable-inference-lifecycle.md).

### Appeler un agent depuis un client compatible et utiliser Janus

Une seconde façade compatible expose les **agents eux-mêmes comme modèles**, avec leur code,
leurs droits et leur exécution adossée à un travail. Le client peut transmettre un historique et
recevoir une réponse JSON ou un flux SSE. Les appels issus d’un Process peuvent être corrélés au
workflow. Cette façade est distincte du proxy qui appelle seulement un modèle LLM.

**Janus** est la porte d’entrée de ce parcours : il présente les agents accessibles, accepte une
sélection par `@code` ou `#code`, puis transmet l’échange à l’agent choisi. On peut changer d’agent,
utiliser `/reset` ou `/restart` pour revenir à la sélection et configurer des alias du modèle Janus.
Le routage peut retrouver la sélection dans l’historique quand le client ne conserve pas
l’identifiant de conversation. Le guide des préférences fournit l’URL et l’authentification par
token personnel.

Sources : [API des agents et Janus](../../../back/app/agent/openai_router.py),
[routage Janus](../../../back/app/agent/janus.py), [catalogue et API](../../../back/app/llm/provider_router.py),
[profils](../../../back/app/llm/profile_schemas.py), [affectation des usages](../../../back/app/llm/model_usages.py),
[politique d’abonnement](../../../back/app/llm/subscription_policy.py), [Claude Code](../user/claude-code.md).

<a id="harnais"></a>
## 6. Harnais et environnements d’exécution

Le harnais est remplaçable sans déplacer les responsabilités de Galaris : identité, admission,
droits, travaux, mémoire et résultat durable restent sous le contrôle de la plateforme.

| Harnais | Fonctionnement et possibilités |
|---|---|
| **Interne Pydantic AI** | Boucle d’exécution native, outils chargés à la demande, modèles résolus par Galaris, streaming, annulation, historique et checkpoints d’effets. Aucun conteneur de harnais à provisionner. |
| **Hermès** | Runtime autonome isolé par agent, modèles servis par la passerelle Galaris dans le mode géré actuel, configuration et fichiers dédiés, compétences projetées, mémoire commune et console. |
| **Claude Agent** | SDK embarqué dans le backend. Le choix dans la fiche Agent s’applique aux travaux et aux échanges directs `@deep`. |
| **Codex** | Runtime Codex géré par son bridge, relié aux contrats de modèles et d’outils Galaris ; exécution et télémétrie normalisées. |
| **DeepSeek Harness** | Instance DSH par agent avec adaptation de son protocole vers l’exécution commune ; streaming des messages/outils et résultat terminal. |
| **Serveur distant compatible Chat Completions** | Entrée configurable du catalogue : URL, modèle, authentification et test de découverte. Les capacités restent celles exposées par ce serveur. |

### Catalogue et cycle de vie

- Consulter le catalogue commun et les providers de harnais ; ajouter les configurations distantes
  prises en charge, les modifier, les tester, les activer ou les retirer.
- Sélectionner une entrée réutilisable pour un agent ; chaque agent conserve son affectation et
  son instance propres. Revenir au harnais interne est possible.
- Consulter disponibilité, état, erreurs, actions autorisées et logs.
- Créer/recréer, démarrer, arrêter, mettre à jour ou rafraîchir un runtime selon les capacités du
  provider et son état. Les opérations longues se poursuivent en arrière-plan.
- Voir les travaux qui bloquent un changement de harnais ; les travaux suspendues peuvent faire
  l’objet d’une terminaison explicite avant changement.
- Projeter les paramètres, les compétences, l’endpoint MCP et les tokens système nécessaires ; la
  configuration distingue les défauts du provider et les personnalisations d’agent.
- Administrer les fichiers de configuration et de runtime lorsque le provider les expose.

La sélection d’un harnais conteneurisé n’installe pas automatiquement son environnement. Une
recréation ou un remplacement peut supprimer l’ancien conteneur et ses données. Le parcours
l’indique et les travaux non terminées empêchent une transition concurrente.

Les conteneurs gérés passent par le **Harness Manager**, qui applique les définitions Compose,
contrôle les actions autorisées et fournit diagnostics et fichiers. Les tokens système tournants
évitent de distribuer les credentials des connexions métier aux runtimes qui passent par Galaris.

Les préférences distinguent harnais interne, harnais managés et serveurs externes. Le raccordement
au manager se configure dans l’interface : URL du service, adresse de retour vers Galaris et clé
partagée chiffrée. Le diagnostic vérifie la connexion et compare les versions. L’administrateur
peut préparer et télécharger son fichier de configuration ou une archive d’installation complète.
Ces exports préparent l’installation du service hôte sans exécuter de commande distante.

Le manager dispose de sa propre mise à jour authentifiée : contrôle de version et d’intégrité,
conservation de sa configuration et des instances, sauvegarde du code et tentative de restauration
en cas d’échec. Cette opération ne reconstruit pas les conteneurs des agents et refuse une rétrogradation.

Les runtimes externes sont épinglés dans leurs images. DeepSeek Harness utilise explicitement
le protocole **Chat Completions** pour communiquer avec la passerelle Galaris. Voir le
[guide DeepSeek Harness](../components/deepseek-harness.md).

DeepSeek Harness peut continuer la même session après une erreur transitoire du fournisseur,
avec attente interruptible et nombre d’essais borné. Les outils terminés ne sont pas rejoués ;
une sortie partielle n’est pas déclarée réussie et un outil d’issue inconnue interdit le rejeu.
Une fermeture du transport MCP du harnais interne conserve aussi le lot engagé : les lectures
et effets idempotents reprennent avec leur identité, tandis qu’un effet non idempotent non
acquitté attend réconciliation avant une nouvelle décision du modèle.

<a id="harness-multitasking"></a>
### Multitâche avec un harnais managé

Un même agent peut exécuter plusieurs travaux simultanément avec une instance qualifiée de
**Codex** ou **DeepSeek Harness**. Le scheduler attribue ses créneaux disponibles.
Dans **Administrer → Préférences → Harnais**, le réglage **Nombre maximal de travaux simultanées**
permet de plafonner le nombre par agent pour ce harnais. Un champ vide utilise la capacité
disponible du scheduler. Hermès, les serveurs distants génériques et les anciennes instances
sans corrélation vérifiée admettent un travail à la fois.

Dans **Superviser → Activité → Activité LLM**, chaque appel de ces instances est rattaché à son travail
et à sa tentative. Galaris vérifie le justificatif présenté par le harnais avant d’admettre l’inférence.
Il refuse un contexte manquant, expiré ou contradictoire. Une relance ultérieure laisse les
appels déjà admis rattachés à leur tentative initiale. L’arrêt d’un travail révoque son propre
contexte. Les fichiers d’un checkout partagé restent communs aux travaux qui y travaillent.

Pour activer le multitâche sur une ancienne instance, attendez la fin des travaux de l’agent,
préservez les fichiers locaux à conserver et choisissez **Mettre à jour** dans sa supervision.
Cette action recrée l’instance et efface ses données locales. Galaris vérifie la capacité du
runtime au provisionnement. [Guide de maintenance](../components/harness-manager.md#enable-multitasking)
· [Décision d’architecture](../../../project/decisions/0304-runtime-llm-call-attribution.md)

### Capacités effectives et choix d’exécution

Le descripteur commun distingue les capacités implémentées, configurées, vérifiées pour la cible
et réellement effectives. L’ensemble effectif est leur intersection ; activer une option ne crée
pas une capacité absente du runtime.

| Harnais sélectionné | EXEC standard | EXEC high | PLAN high |
|---|---|---|---|
| Interne | Oui | Oui | Oui |
| Hermès géré | Oui | Oui | Non |
| Codex géré | Oui | Oui | Non |
| Claude Agent embarqué | Oui | Oui | Oui |
| DeepSeek Harness géré | Oui | Oui | Non |
| Serveur compatible générique, dont un runtime externe avec sa propre API | Oui | Non | Non |

Le mode high exige que l’exécution utilise la sélection de modèle et le journal d’appels LLM de
Galaris. Les runtimes gérés imposent actuellement cette passerelle ; ils n’annoncent pas
un mode utilisant leur propre abonnement indépendant. La capacité native d’un SDK à choisir son
raisonnement ne suffit pas à déclarer high dans Galaris. Un round Chat ou vocal admis conserve son moteur jusqu’à son terme. [Routage par harnais](../components/claude-agent.md)

### Lecture documentaire commune et analyse reprenable

Les passerelles Chat/Responses, les pièces jointes des agents et les analyses Dream partagent
un préparateur documentaire : PDF, formats Office, textes, HTML, Markdown, EPUB et images selon
les convertisseurs disponibles. Il fournit texte, pages rendues et OCR éventuel avec des limites
explicites. Les tableurs conservent cellules, formules et informations de feuilles ; les formules
ne sont pas recalculées. Les macros Office sont désactivées. Une source impossible à convertir
produit une erreur explicite, sans faux contenu de remplacement.

Les anciens classeurs **XLS** bénéficient aussi d’une extraction structurée : caches de valeurs
originaux, formules et jetons disponibles, formats, fusions, feuilles, lignes et colonnes cachées.
Les diagnostics signalent les limites de lecture ; l’original n’est ni modifié ni recalculé.

Les passerelles proposent les modes automatique, direct ou préparé. Le repli vers la préparation
concerne les refus documentaires et les réponses structurées signalant une lecture incomplète ;
un flux commencé ou un appel d’outil ne se rejoue pas automatiquement. Les lots préparés restent
bornés et une consolidation réunit leurs résultats. La couverture fournie ne certifie pas que
le modèle a compris correctement chaque page.

Les chiffres, tableaux et citations importants demandent toujours des références de page vérifiées
dans la source. Les emails EML et archives ne sont pas analysés récursivement : fournir séparément
les pièces jointes à examiner. Un format pris en charge ne qualifie pas toutes ses mises en page
ni tous ses résultats OCR ; voir les [limites de qualification](../dev/document-qualification.md).

Pour une grande source, `document_analyze` ouvre une analyse privée dans **app.llm** et renvoie
son identifiant ; `document_analysis_get` relit progression, réponse et couverture,
et `document_analysis_cancel` demande l’arrêt. Les lots terminés utilisent leurs inférences
durables existantes ; un lot facturable interrompu n’est pas rejoué automatiquement. Chaque
lecture revalide l’accès et la version de la source. Le modèle documentaire du profil est utilisé,
avec repli vers son modèle texte standard s’il manque ; `model_slot="text"` choisit ce dernier.
Le modèle vision du même profil peut compléter un modèle texte dépourvu d’entrée image.
Ces analyses ne créent pas de définition ni d’exécution de processus métier.

Les lots et leur consolidation utilisent la capacité de sortie publiée du modèle plutôt qu’un
plafond fixe de 1 600 tokens. Une réponse vide produit un diagnostic conservé avec sa couverture,
sans fausse preuve d’artefact ni nouvelle soumission facturable automatique.

<a id="document-rag"></a>
### Recherche de passages dans les grandes sources

En mode automatique, une estimation locale compare le coût d’entrée du document à la capacité
du modèle, après réservation de la conversation, des outils et de la réponse. Plusieurs documents
se partagent le budget restant ; une capacité inconnue utilise un repli prudent de 32 000 tokens.
Un document qui tient peut être transmis intégralement. Sinon, le **RAG documentaire** fournit
une sélection bornée de passages issus du texte extrait, avec pages physiques et positions en
caractères. Aucun LLM ne décide du routage. Les modes explicites direct et préparé restent disponibles.

La recherche combine mots et embeddings si le modèle vectoriel est disponible ; une panne ou
son absence produit un repli lexical signalé. Les pages sans texte extractible et les limites
restent visibles. Des passages retrouvés ne prouvent ni une lecture exhaustive ni la compréhension
des figures ; l’absence de résultat ne prouve pas l’absence d’un fait. `document_analyze` reste
le parcours d’analyse complète, avec sa couverture et ses propres limites.

L’agent peut approfondir avec `file_search` sur l’URI exacte d’un PDF, fichier Office ou texte,
y compris une pièce jointe documentaire. `mode="semantic"` renvoie des passages citables ;
`mode="text"` recherche par mots sans appel d’embeddings. Le résultat d’un fichier est borné et
sans pagination : une question plus précise permet de poursuivre. Les droits et la version
sont revérifiés à chaque recherche. Cette opération ne crée aucun souvenir personnel.

Les fichiers immuables gérés réutilisent leur préparation et leur index sous les droits de la
source. Le retrait d’une référence purge l’index dérivé ; une autre référence encore autorisée
peut le reconstruire. La suppression de la source empêche une indexation tardive de le recréer
et nettoie aussi les préparations temporaires en cours. Les sources distantes sans identité
immuable sont relues ; leurs index et ceux des fichiers incorporés à la passerelle restent
limités à la requête. Cet index est distinct du catalogue privé de fichiers et de Memory.

Sources : [formats, budgets et qualification](../dev/document-qualification.md),
[parcours de recherche](../user/files.md),
[routage et limites RAG](../../../project/decisions/0261-capacity-routed-source-owned-document-rag.md),
[recherche autorisée et cycle de vie](../../../back/app/file_share/tests/test_document_rag.py),
[contrats XLS](../../../back/tests/test_legacy_spreadsheets.py),
[contrats MCP](../../../back/app/llm/mcp.py),
[reprise, couverture et annulation](../../../back/tests/test_document_analysis.py).

### Pièces jointes comprises directement par le modèle

Le harnais interne peut transmettre directement au modèle les **images, audios, vidéos et PDF**
des messages courants et de l’historique retenu. Un agent peut ainsi examiner un média reçu sans
appeler systématiquement un outil d’analyse séparé. Le chat et les travaux qui utilisent ce harnais
partagent ce comportement ; les médias conservent leur message d’origine et leur URI canonique.

La prise en charge dépend à la fois du modèle sélectionné, du fournisseur et des formats que son
transport sait transmettre. Les entrées audio/vidéo natives utilisent le même modèle via le
protocole compatible ; la vidéo native exige un adaptateur fournisseur déclaré, notamment celui
d’OpenRouter. Cette capacité ne s’étend pas automatiquement à tous les harnais externes ni aux
formats simplement annoncés par un fournisseur.

Les ressources sont relues sous les droits de l’agent, dans un budget total d’octets, avec priorité
aux messages courants puis à l’historique récent. Une même URI n’est matérialisée qu’une fois dans
la préparation ; les temporaires sont nettoyés et une reprise réutilise les médias conservés dans
son checkpoint. Un refus, un format incompatible ou une taille excessive est signalé au modèle.
Les outils du service Multimédia restent disponibles pour les analyses dédiées, la conservation
des descriptions/transcriptions et les replis. Une URI citée dans du texte ne déclenche pas à elle
seule le téléchargement d’un média.

Sources : [flux des médias](../architecture/flows/media-resources.md),
[capacités natives effectives](../../../back/app/llm/native_media.py),
[tests du parcours multimodal](../../../back/app/harness/tests/test_native_media.py).

### Politique, annulation et acceptation du résultat

- Un formulaire commun configure les politiques de tous les providers, y compris le harnais
  interne : capacités gouvernables, durée d’exécution, inactivité, fermeture et volumes.
- Les mises à jour de politique sont protégées par une révision ; elles exigent les droits de
  paramètres et de gestion globale. Les limites plus strictes du runtime restent applicables.
- Un résultat terminal est retenu jusqu’à la fermeture normale du stream et son nettoyage.
  Une absence ou duplication de résultat, un événement postérieur, une exception ou un blocage
  de fermeture provoque un échec avant de publier un succès contradictoire.
- Le budget cumulé du stream compte les messages et le résultat émis. Les sauvegardes de
  progression et checkpoints sont bornées individuellement, sans recompter tout leur historique
  à chaque sauvegarde. Un refus précise la surface, le volume et le plafond concernés.
- L’annulation distingue demande, confirmation et issue inconnue, ainsi que portée locale et
  distante. L’acceptation de la demande ne prouve pas l’arrêt distant ; le transport générique
  ne déclare pas un protocole d’annulation qu’il ne possède pas.
- Chaque driver interprète ses propres checkpoints. Une reprise est sûre, à réconcilier ou
  interdite ; une identité incompatible, une enveloppe invalide ou l’absence de preuve requise
  empêche un redémarrage automatique. Une modification de la consigne conserve les preuves d’effets.

Sources complémentaires : [contrat commun de harnais](../../../project/decisions/0100-harness-capability-and-recovery-contract.md),
[choix du dispatcher](../../../project/decisions/0102-harness-dispatch-choices.md).

Sources : [contrats](../../../back/app/harnesses/contracts.py), [API](../../../back/app/harnesses/router.py),
[manager](../components/harness-manager.md), [Hermès](../components/hermes.md),
[Claude Agent](../components/claude-agent.md), [Codex](../../../back/bridge/codex/),
[DeepSeek Harness](../components/deepseek-harness.md).

<a id="chat"></a>
## 7. Conversations et chat natif

<a id="deep-conversations"></a>
### Conversations Deep

Dans une conversation privée du Chat, envoyez `@deep` seul pour basculer le mode.
Commencez un message par `@deep` suivi d’un espace et de votre demande pour activer
Deep et transmettre cette demande directement au harnais.
L’en-tête affiche **Deep** uniquement lorsque les prochains messages partent
directement vers le harnais de l’agent.
Le salon conserve ce choix entre les onglets et les réouvertures.
Chaque salon conserve sa propre session Deep. Le harnais reprend son historique
natif lorsqu’il est disponible. Les harnais qui reçoivent un historique de secours
y retrouvent seulement les échanges Deep.
Le harnais reçoit le texte saisi ou dicté, avec le préfixe d’activation éventuel
retiré. Les instructions du profil de l’agent et le contexte Console sont fournis
séparément du texte saisi. La prise en charge des pièces jointes dépend du harnais.

Le texte apparaît au fil de sa réception dans la bulle habituelle de l’agent, avec
son avatar. Chaque réponse porte un badge **Deep** juste après **Détails**, même
après la désactivation du mode. La barre réunit l’état, l’arrêt et l’activité du harnais.
Repliée, elle affiche les actions récentes sur une ligne. Le symbole **…** indique
des actions plus anciennes. La barre s’ouvre quand une activité ou une autorisation
est à consulter. Le message cité et le motif d’échec disponible apparaissent dans
la bulle, sous la barre.
Le panneau **Activité Deep** retrouve les envois en cours,
les échecs et les autorisations. Après reconnexion, le Chat reprend au dernier
événement enregistré. Une exécution dont l’issue est inconnue est marquée interrompue.

**Activité LLM** identifie les appels facturés ou enregistrés par Galaris et permet de
filtrer par conversation Deep ou d’ouvrir le salon. Un serveur externe qui appelle
son propre fournisseur peut transmettre ses événements au Chat sans créer d’appel
LLM dans Galaris. Les outils et les approbations conservent leurs droits habituels.

### Échanger au quotidien

Les fichiers locaux et **PJ internes** partagent la même zone de pièces jointes du brouillon,
avec retrait avant l’envoi, même sans texte. Les ressources internes conservent leur URI source
et les droits correspondants, sans copie implicite ni remplacement par une URL de page.
Le modèle reçoit directement les médias compatibles ; sinon les spécialistes configurés apportent
description ou transcription, avec indication des analyses indisponibles et couvertures incomplètes.
Sur téléphone/tablette, Retour ajoute une ligne et le bouton d’envoi conserve le focus et le clavier ;
sur ordinateur, Entrée envoie et Maj+Entrée ajoute une ligne, même dans un panneau étroit.

L’accueil privilégie les conversations récentes. Les réponses enregistrées aux demandes de choix
affichent leur phrase d’introduction dans la langue courante de l’interface, y compris après
réouverture ; le titre et le choix conservent la langue de la demande d’origine.

L’accueil du Chat affiche d’abord toutes les conversations accessibles correspondant aux filtres,
y compris anciennes ou sans message, puis les agents avec qui commencer un échange.
Les cartes montrent non-lus, dernier message et aperçu selon la préférence de confidentialité.
Les deux listes sont paginées, avec 50 éléments par défaut et les choix 10/20/50/100/500.
Recherche, archives, conversations externes et vue d’un agent restent accessibles selon les droits.
Créer une conversation présélectionne l’agent ; un nom déjà utilisé, archives comprises, reçoit
un suffixe **(2)**, **(3)**, etc., revérifié à l’enregistrement.

Les rubriques Conversations, Documents, Travaux et Processus s’ouvrent lorsque des éléments
apparaissent et respectent ensuite le repli manuel. Les filtres de conversation peuvent être
masqués sans être réinitialisés. Les travaux liées aux messages et leurs enfants sont complétés
par les travaux en cours ou en attente de l’agent, même dans une conversation vide ; les travaux
extérieurs terminés ou en pause humaine ne sont pas ajoutés. Un document peut être créé depuis
l’en-tête de sa rubrique repliée. La sélection des conversations et documents reste lisible en
thème sombre.

La lecture de l’annuaire par `agent_list` et `agent_get` est disponible en conversation selon
les autorisations : identifier un collègue ne le contacte pas et ne crée pas de travail.

Les cartes de travaux, contacts, objectifs, sujets et conversations ouvrent leur modale métier
habituelle, y compris lorsqu’elles proviennent d’une PJ interne, avec les droits de lecture et d’édition courants.

Le chargement initial du Chat diffère les inspecteurs d’exécution jusqu’à leur ouverture et lit
les métadonnées de politique conversationnelle séparément de la configuration complète des
connexions. L’espacement des messages s’adapte à la largeur disponible de la conversation,
y compris dans un panneau étroit sur ordinateur.

La position de lecture dans l’historique reste stable lorsque du contenu tardif agrandit
un message partiellement visible, pendant le chargement de messages plus anciens et le streaming.

Le chat natif sert aux conversations **entre un humain et un agent**. L’utilisateur peut :

- choisir un agent autorisé et créer plusieurs conversations nommées ;
- démarrer une conversation depuis l’action de création visible même lorsque la liste est vide ;
- rechercher et parcourir ses conversations, changer leur libellé et afficher ou masquer
  l’aperçu du dernier message ;
- archiver ou désarchiver une conversation, la rendre silencieuse et suivre les non-lus ;
- écrire un message, répondre à un message précis et utiliser le sélecteur d’émojis,
  qui conserve les émojis fréquents ;
- joindre des fichiers, envoyer une note vocale ou utiliser la dictée pour composer du texte ;
- choisir un effort de raisonnement pour le message et demander explicitement un travail ;
- lire la réponse au fil de sa production et consulter les étapes d’activité autorisées ;
- répondre aux demandes de choix ou d’approbation par des boutons localisés ; la réponse retenue
  reste dans l’historique avec son auteur et l’option choisie, et une interaction résolue ne peut
  plus être validée une seconde fois ;
- écouter les messages avec une synthèse vocale disponible ;
- consulter les aperçus de liens et les pièces jointes dans leurs lecteurs ;
- affecter un sujet à une conversation ou corriger celui d’un message, avec l’option
  d’étendre la correction aux messages suivants du même sujet ;
- retrouver les travaux, documents et processus liés à cette conversation dans des panneaux dédiés,
  et créer un document de travail depuis la conversation.

L’écran Discussion peut aussi afficher les conversations externes liées aux identités de
l’utilisateur, avec une option pour les masquer. Le mode de supervision « Voir les conversations
de » permet de consulter le périmètre d’un agent autorisé avec le privilège dédié ; les actions
restent soumises aux droits et au caractère éventuellement non modifiable de la conversation.
La disposition permet de redimensionner les colonnes et de retrouver le dernier message.

Le panneau latéral organise **Conversations, Documents, Code source, Travaux et Processus**. Une rubrique
s’ouvre lorsqu’elle reçoit des éléments et se replie lorsqu’elle devient vide ; un repli manuel
est conservé lors des actualisations ordinaires. Les actions de création de conversation et
de document restent accessibles dans les en-têtes, même repliés, selon les droits. Les filtres
de conversations — Moi/agents, recherche, externes et archives — sont masqués au départ et
peuvent être affichés ou masqués sans perdre leurs valeurs.

Le panneau Travaux réunit les travaux liés aux messages affichés et leurs travaux délégués, ainsi que
les travaux en cours, en file ou en attente automatique de l’agent, même créées ailleurs ou avant
les messages visibles. Il fonctionne aussi dans une conversation vide. Les travaux extérieurs
terminés, supprimés ou en pause manuelle ne sont pas ajoutés. La liste s’actualise en direct,
ouvre les détails autorisés et conserve un indicateur d’état sur un travail repliée.
Le document affiché est repéré dans la liste ; les aperçus restent visibles et les icônes de
cette liste sont consultables sans modification depuis le Chat.

Un échec d’envoi conserve texte et pièces jointes pour une nouvelle tentative explicite. Si
le serveur a admis le message mais que sa réponse réseau est perdue, le reçu canonique permet
de le retrouver sans seconde admission. Un reçu tardif n’efface ni un nouveau brouillon ni
celui d’une autre conversation. Le compositeur redevient disponible après admission même si
l’actualisation de l’historique échoue ; les erreurs de lecture restent signalées.

Le brouillon privé conserve texte et pièces jointes entre navigation et rechargement.
Le texte est enregistré localement dès la saisie, les fichiers dans IndexedDB ; une sauvegarde
serveur intervient toutes les deux secondes et les PJ commencent leur téléversement à la
sélection. **Poster** utilise le contenu local et les fichiers disponibles sans attendre cette
sauvegarde. Une coupure ou un conflit de synchronisation se résout en arrière-plan ; le
brouillon local non vide reste prioritaire. Compte, session de connexion et conversation
isolent les brouillons. L’admission du message efface seulement la version envoyée, en
préservant les saisies plus récentes. Il n’existe aucun historique de brouillon ; effacer les
données du navigateur perd les modifications qui n’ont pas atteint le serveur.

Les marqueurs de lecture sont persistés côté serveur. Les **notifications Web Push**, lorsqu’elles
sont configurées et autorisées par le navigateur, avertissent des nouveaux messages. La consultation
d’un message ou du salon peut retirer une notification encore en attente. La mise en sourdine et
les droits courants continuent de s’appliquer.
L’installation génère et conserve ses clés de notification ; le contact et le délai d’envoi
sont réglables dans les préférences du Chat.

### Travailler sur un document pendant la conversation

Les sélecteurs de conversations et d’agents ne proposent que les agents qui peuvent déjà lire
le document, par droits personnels, d’équipe ou globaux. Le choix ne partage rien ; une ancienne
conversation n’est rouverte que si ces droits restent valides.

Après création autorisée d’un document, un travail peut poursuivre le travail sur cette même
ressource grâce au reçu de création conservé, y compris après reprise. Une écriture Sur demande
exige son propre accord : refuser la création ne crée rien, refuser une modification conserve
le contenu déjà créé. Fermer et rouvrir Chat ne perd pas l’attente.

La bibliothèque Documents propose aussi son propre panneau **Conversation**, redimensionnable
au clavier et à la souris sur ordinateur, en dialogue sur mobile. L'utilisateur peut choisir
un fil existant ou en créer un. La dernière conversation est mémorisée par document et par
utilisateur ; le panneau reste fermé au chargement et ne relit le fil qu'à son ouverture.
La pagination et la recherche conservent le fil et le brouillon. Sauvegarde avant envoi,
sélection, curseur, notifications et droits suivent les mêmes règles que Discussion.

La recherche documentaire, les documents liés et les aperçus de messages ouvrent le composant
documentaire complet dans le chat. À partir de 1024 pixels CSS, il apparaît à côté ou au-dessous
de la discussion, avec séparateurs manipulables à la souris, au toucher et au clavier. Le mode
côte à côte conserve une largeur documentaire exploitable et bascule vers l’empilement si
l’espace manque. La barre latérale reste disponible. Sur mobile, le document s’ouvre en dialogue.

Pour les aperçus documentaires des messages, **Mes préférences** permet de choisir l’ouverture
en panneau intégré, proposée par défaut sur desktop, ou en dialogue. Une action dédiée permet
aussi d’ouvrir ponctuellement le dialogue ; le mobile conserve cette présentation.

Le même éditeur applique les mêmes droits et sauvegardes que la bibliothèque. Avant d’envoyer
un message, le chat attend l’enregistrement des modifications et ajoute au contexte l’URI du
document effectivement chargé et affiché, sans modifier le texte envoyé. Si la sauvegarde
échoue, les brouillons restent disponibles. Fermer le document ou perdre son accès retire
cette indication des envois suivants. Seul le dernier message entrant fournit ce contexte
d’affichage ; une ancienne référence ne devient pas une sélection courante implicite.

Dans l’espace documentaire intégré sur desktop, le message transmet aussi la dernière sélection,
la dernière position du curseur et un extrait du texte actuellement visible. Ces repères concernent
le rendu éditable du Document HTML, avec la révision observée. L’utilisateur
peut sélectionner un passage puis écrire « reformule ce passage » : le focus dans le champ de chat
ne fait pas perdre la sélection du document.

Pour une carte mentale, le contexte peut indiquer le document ouvert et sa révision affichée.
La sélection d’un nœud ou d’un groupe de nœuds reste dans l’éditeur. Une demande sur une branche
peut indiquer son titre ou son chemin pour que l’agent retrouve son identifiant avant d’écrire.

Le contexte est borné : jusqu’à 4 000 caractères sélectionnés, 6 000 caractères visibles et
160 caractères de chaque côté du curseur, avec indication des extraits tronqués. Les positions
portent sur le texte affiché en unités UTF-16, pas sur des offsets dans le HTML enregistré.
Un changement de document ou de contenu invalide les anciens repères ; fermer le document cesse
leur transmission. Les applications intégrées ne sont pas inspectées. Il s’agit de données de
contexte fournies par le client, sans droit supplémentaire : l’agent doit vérifier le contenu et
la révision courante avant toute modification.

Le Service Documents expose `document_show` pour demander l’ouverture d’un document dans le salon
texte interne de l’agent. Il accepte une URI `document://`, un UUID ou une URL Galaris documentaire.
L’exécution revérifie accès, contexte et fraîcheur du round. Le client ignore les demandes d’un
autre salon et sauvegarde le brouillon courant avant de changer de document. Cette fonction ne
partage rien, ne constitue pas un reçu de lecture et n’est pas exposée aux travaux, à la voix ou aux
canaux externes. Changement de disposition, réouverture et reconnexion préservent les données
autorisées ; une réponse tardive ne remplace pas le nouveau document sélectionné.

### Commandes humaines et continuité des réponses

Dans une discussion native modifiable, l’utilisateur peut **mettre en pause**, **reprendre**,
**arrêter**, **relancer** ou demander **Répondre maintenant** pour la réponse conversationnelle.
La pause conserve le checkpoint ; Stop retire le texte provisoire et la réponse de ce round,
en conservant le message humain. Relancer crée un nouveau round lié à celui arrêté.
Répondre maintenant poursuit avec les informations disponibles, sans nouveaux outils ni
chargement de compétences. Un outil engagé termine avant l’arrêt ; ses effets restent acquis.
Les commandes vérifient la tentative observée, les droits du salon et `CHAT_SEND`.
Elles restent distinctes des commandes des travaux, Process et appels vocaux.

Pause et arrêt persistent après fermeture ou reconnexion. Un nouveau message pendant une pause
remplace le round en attente en réagrégeant les entrées non consommées. Une reprise automatique
de worker ne lève pas une pause humaine. Les rounds texte reprennent après redémarrage depuis
leurs checkpoints et reçus, sans consommer les essais réservés aux erreurs. Une action non
idempotente ou une livraison sans reçu certain exige réconciliation avant répétition.

Le contexte rassemble les **travaux actifs de l’agent**, y compris d’autres discussions : travaux,
processus internes et externes, questions, autorisations et dépendances connues. Le dispatcher
de conversation peut rattacher un message à une attente ou proposer un Process adapté avec le
modèle Décision ; l’exécuteur réalise l’action sous les contrôles habituels. Sans décision
concluante, il recherche lui-même la bonne attente. Une demande de suivi ne répond pas à une
question ; une réponse ambiguë appelle une précision. Les échanges internes entre collègues
passent par des travaux, avec les droits de contact, sans boucle de réponses conversationnelles.

Sources : [parcours de conversation](../user/README.md),
[transitions et reprise](../architecture/state-machines.md),
[travaux actifs](../user/work.md).

### Admission et exécution du tour

Plusieurs messages rapprochés peuvent être regroupés dans un round cohérent. L’agent reçoit
l’échange récent, les fichiers dans leur position chronologique, le contexte de l’interlocuteur,
les travaux liés, les interactions en attente et la mémoire pertinente.

Un message humain entre directement dans l’exécuteur conversationnel `EXEC standard`, sans
inférence de dispatcher préalable, quel que soit le canal texte. Pour un message émis par une
autre IA, le dispatcher garde son choix `EXEC`/`END` et ses limites de boucle.

Il peut répondre directement, utiliser les outils autorisés en conversation ou confier un travail
substantiel à un travail/à un Process. La politique administrable `ai.conversation-action-policy`
porte ce choix pour le texte, la voix par tours et la voix temps réel. Une fonction absente
du dialogue ou un inventaire incomplet ne prouvent pas une impossibilité en Work : celle-ci
peut explorer les moyens disponibles. Les refus vérifiés, ACL et accords en attente restent
applicables ; les choix humains indécidés exigent une clarification. La projection des Services
exclus du dialogue reste locale, sans découverte distante ni ajout d’outils au round.

À l’admission d’un travail, le serveur conserve **la demande
source et ses pièces jointes**, puis leur associe un complément de contexte produit par le modèle.
Ce complément résout les références, reprend les contraintes antérieures utiles et précise le
périmètre ; il ne remplace pas la demande originale par une synthèse potentiellement incomplète.
L’agent retrouve ainsi aussi bien l’instruction exacte que les éléments nécessaires pour comprendre
un « fais-le » hors de la conversation.

Une nouvelle instruction peut **amender le travail actuelle ou un travail en attente** lorsque le
livrable principal et les critères de réussite restent les mêmes. Le serveur contrôle la définition
observée et sa révision. Une simple progression technique peut être tolérée si cette définition
est inchangée ; une modification de fond ou une incompatibilité renvoie un conflit sans créer de
travail supplémentaire. La création d’un travail indépendant reste une décision explicite.

Une demande indépendante laisse les travaux précédents en cours ou en attente. Un amendement
refusé ne provoque pas leur remplacement silencieux. La possibilité de modifier un travail tient
compte de son état et de la reprise réellement prise en charge par son harnais ; un changement
concurrent ne doit pas créer un second travail ou arrêter un travail sans rapport.

Une consigne reçue pendant l’attente de collègues peut rester dans une file durable liée à
le travail. Elle est appliquée avant la reprise de la synthèse, avec son audit et les contributions
déjà acquises. Plusieurs consignes conservent leur ordre et leur identité ; une reprise ou
deux retours concurrents ne doivent pas les appliquer deux fois. Les pauses humaines et les
limites de reprise du harnais restent prioritaires.

Un **remplacement explicite** relie une nouveau travail à celle qu’elle remplace et demande l’arrêt
de cette dernière. Le successeur reste suspendu jusqu’à la libération de l’exécution précédente
et à une preuve d’arrêt ; une demande d’annulation acceptée ou une expiration de lease ne suffit
pas. Le remplacement coordonne désormais l’arbre des descendants et ses runs Process : chaque
exécution doit être arrêtée et les leases libérés. Un processus terminé logiquement mais dont
l’exécution distante peut continuer bloque encore le successeur. Une modification de l’arbre,
un nouveau run ou un propriétaire externe inconnu provoque un conflit ; les Goals et attentes
non prises en charge sont refusés. Les pauses humaines et les travaux indépendants sont conservés.

La conversation permet aussi de demander l’état réel d’un travail, de la mettre en pause, reprendre,
réessayer ou arrêter, et d’interpréter une réponse humaine à une interaction en attente. Un
changement de sujet ou de livrable peut devenir un travail distinct.

Une demande similaire ne doit pas relancer systématiquement un travail échouée. Les consignes
demandent d'examiner l'erreur et les effets précédents : une relance explicite ou une cause
corrigée peut justifier le retry ; sinon, privilégier une nouveau travail avec le contexte de
l'échec et les corrections utiles.

Les directives déterministes du chat permettent de demander les modes pris en charge : travail,
exécution directe, planification, standard, high, effort et approbation. Le catalogue servi à la
conversation indique les modes accessibles.

Les directives `@work`, `@plan` ou `@effort` déclenchent l’admission durable avant l’exécution
conversationnelle ; la confirmation suit la création du travail. Dans le chat natif, les contrôles
sont conservés dans les métadonnées plutôt que dans le message visible. Les autres demandes
laissent l’exécuteur choisir les outils et l’admission d’un travail de fond.

Les avis du Planner conservent leur formatage HTML dans la conversation, avec les contrôles
habituels de rendu des messages.

Une réponse réussie n’est pas rejugée pour absence d’action, d’admission ou nouveauté de formulation.
L’absence d’outil ou une phrase répétée ne déclenche donc pas une nouvelle exécution. Une erreur
réelle rejoint le scheduler et son budget de reprise, avec les protections contre les effets
dupliqués. Une tentative conversationnelle dispose de quinze minutes ; un échec terminal produit
une réponse de secours avec catégorie et détail disponibles, après masquage des secrets.

### Fraîcheur et retour des travaux de fond

Un round vérifie s’il a été dépassé par de nouveaux messages avant de produire un effet. Les rounds
d’un même salon sont sérialisés. Les réponses obsolètes peuvent être remplacées sans rejouer les
effets déjà commencés. Les tentatives, livraisons et réponses de secours sont persistées.

Le scheduler réclame le round prêt directement : une actualisation concurrente du salon ne
retarde pas son démarrage jusqu’au prochain rattrapage. Le Chat affiche déjà l’attente `FROZEN`
avant les premiers événements d’exécution ; un successeur reste en file pendant le traitement
de son prédécesseur.

L’arrivée d’un nouveau message peut interrompre la génération ou la préparation d’un travail
devenue obsolète. Un outil déjà commencé termine son opération ; le brouillon interrompu reste
traçable sans devenir une réponse durable. Les rattrapages du chat conservent la conversation et
le point de vue courants, même si une requête d’un ancien salon répond tardivement.

La libération normale d’un lease ne transforme pas une réussite en erreur. Une tentative réussie
après reprise détermine l’état du round ; les erreurs antérieures restent dans son historique.
Après persistance de `SUCCEEDED`, les incidents LLM et outils corrélés à ce round sont marqués
comme récupérés. Une attente d’accord, une interruption ou une livraison incertaine ne suffit pas.

Quand le travail ou le Process se termine, une notification peut revenir dans la conversation. Si la
Travail a déjà livré son résultat avec une preuve de transport, le système évite un second envoi du
même résultat. Une livraison à l’issue inconnue est distinguée d’un échec certain ; un opérateur
peut résoudre explicitement les cas prévus sans relancer aveuglément les effets.

Sources complémentaires : [contexte documentaire](../../../back/app/messenger/document_focus.py),
[contexte et sauvegardes testés](../../../front/browser-tests/chat-document-workspace.spec.mjs),
[panneaux et reprises](../../../front/browser-tests/chat-recovery.spec.mjs),
[projection des travaux](../../../back/app/conversation/tests/test_service.py).

Sources : [contrats Chat](../../../back/app/chat/schemas.py), [API Chat](../../../back/app/chat/router.py),
[contrats Conversation](../../../back/app/conversation/contracts.py),
[admission et commandes](../../../back/app/conversation/mcp.py),
[états et remplacement](../architecture/state-machines.md), [flux](../architecture/flows/messaging.md).

<a id="messageries"></a>
## 8. Messageries externes et contacts

### Une messagerie canonique, plusieurs transports

`Messenger` conserve la forme commune des utilisateurs, salons, messages, médias et livraisons.
Les bridges adaptent les protocoles externes ; plusieurs canaux peuvent cohabiter.

| Canal | Capacités intégrées et particularités |
|---|---|
| **Chat Galaris** | Conversations personnelles humain–agent, fichiers, non-lus, push et appels WebRTC selon les droits. |
| **Nextcloud Talk** | Messages, historique, non-lus, réactions, salons, membres, recherche d’utilisateurs et fichiers ; appels via l’intégration voix. |
| **Matrix** | Messages, historique, recherche d’utilisateurs, fichiers et notes vocales ; synchronisation homeserver et intégration des appels. |
| **OneBot v11** | Messages, historique et recherche d’utilisateurs via un adaptateur et son WebSocket inverse. Les capacités de fichiers et de voix ne sont pas annoncées comme équivalentes aux autres bridges. |
| **Telegram** | Bot, réception par polling, messages, fichiers, notes vocales et historique journalisé ; gestion des albums et reprises de réception. |
| **WhatsApp Business** | API Cloud, webhooks authentifiés, messages, fichiers, notes vocales et historique journalisé ; modèles de messages pour les cas imposés par la fenêtre de service. |
| **Mail** | Réception IMAP et actions SMTP/IMAP, avec admission directe en travail et validation humaine optionnelle ; décrit dans la section Courrier. |

Les capacités d’un bridge ne sont pas toutes des boutons ou fonctions MCP universels. Le contrat
commun et le catalogue effectif déterminent les opérations utilisables sur chaque connexion.

Une installation neuve active seulement le **Chat interne**. Les messageries externes
s’activent explicitement dans **Préférences → Messagerie** ; les canaux déjà configurés sont
conservés à la mise à jour. **OneBot 11** et **WhatsApp** sont signalés comme expérimentaux.
Les guides Telegram et Matrix peuvent préparer leur Service lorsqu’aucun Service n’utilise déjà
le bridge, puis orientent vers la configuration des comptes de chaque agent.

### Préparer l’accès réseau

**Préférences → Messagerie** et l’onglet **Messagerie** d’un Service affichent les prérequis de chaque
bridge. Telegram par polling, Matrix et Nextcloud Talk n’exigent pas d’URL publique Galaris pour
les messages. WhatsApp exige un webhook HTTPS public ; une adresse locale, privée ou sans HTTPS
déclenche un avertissement. OneBot exige une adresse joignable depuis l’adaptateur, éventuellement
par LAN ou VPN. Ces indications utilisent l’adresse du navigateur et ne bloquent pas la sauvegarde ;
les appels et médias conservent leurs prérequis propres.

Source : [tests des passerelles depuis une instance locale](../bridges/telegram-whatsapp.md).

**Tester la réception** ne vérifie que les connexions actives du bridge affiché ; sans connexion,
aucun test n’est lancé. Telegram accepte une connexion avec le seul token du bot, sous réserve
des restrictions historiques conservées. Matrix réutilise sa session d’appareil et signale
explicitement les salons chiffrés qu’il ne peut pas lire. OneBot conserve un historique journalisé,
mais ne garantit pas de récupérer les événements perdus avant leur admission ou pendant une
déconnexion ; un envoi au résultat incertain n’est pas automatiquement répété.

### Routage, recherche et envoi

- Lister les salons accessibles, retrouver leur identifiant canonique et celui du provider.
- Lire l’historique par pages ; les pièces jointes restent attachées au message qui les a reçues.
- Rechercher des interlocuteurs sur les canaux actifs et utiliser une cible résolue.
- Envoyer un message à un salon ou à un utilisateur, un fichier canonique ou une note audio générée.
- Conserver le canal explicitement choisi, sinon celui du travail ou de la conversation.
  Sans route fixée, utiliser le dernier message entrant du destinataire exactement identifié,
  puis le Chat interne ou la plus ancienne connexion disponible. Un canal explicitement choisi
  ou fixé devenu indisponible échoue sans repli. La route est figée par appel avant autorisation ;
  une note vocale exige aussi une room récente sur le canal retenu.
- Lorsqu’un destinataire est un autre agent, appliquer les règles de dialogue et de coordination
  afin d’éviter les échanges automatiques sans fin.
- Conserver l’historique observé même lorsqu’une plateforme ne permet pas de relire arbitrairement
  tout son historique distant.
- Tester la configuration des messageries et consulter les bridges/canaux disponibles.

Les événements entrants sont authentifiés, normalisés et dédupliqués dans le périmètre de leur
connexion. Le journal durable permet de reprendre après une interruption. Une identité externe
doit être reliée à une identité Galaris vérifiée pour les accès qui l’exigent ; le nom affiché seul
ne donne pas une autorisation.

Un message humain externe sans droit de contact reconnu reste dans un **round en pause**,
visible dans l’activité avec son identité et les informations disponibles. Le manager reçoit
une demande persistante, également accessible dans **Permissions** : l’accord reprend le round,
le refus le clôt sans réponse. La décision concerne cette personne sur cette connexion et reste
révocable ; aucun compte Galaris ni partage de ressource n’est créé. Mail conserve son consentement
distinct. L’attribution transmise au modèle relit le contact canonique courant plutôt qu’un ancien
nom distant ; elle ne change pas l’identité authentifiée ni ses permissions.

### Répertoire et contacts multicanaux

La plateforme conserve un répertoire des utilisateurs et salons observés. Les réglages de profil
permettent de rattacher les identités de messagerie prises en charge au compte humain.

La page **Contacts** permet de rechercher les contacts d’un agent, consulter leurs identités et leurs
liens de mémoire, fusionner des identités appartenant à la même personne ou oublier un contact.
La fusion réaffecte les références et la portée conversationnelle ; l’oubli supprime les souvenirs
associés selon le contrat et nettoie les références de contact. Les contacts restent isolés entre
les périmètres des agents ; deux noms identiques ne constituent pas une preuve d’identité.

Le carnet d’adresses permet aussi de créer un contact avec un e-mail, un téléphone ou une adresse
postale sans message préalable, de modifier son nom et ses coordonnées et de les rechercher.
Plusieurs téléphones et adresses peuvent porter libellé et pays ; le pays proposé provient
d’un pays explicite dans **Préférences → Localisation**, sans déduction depuis la langue ou le fuseau.
Les nouvelles observations préservent les coordonnées saisies ; une fusion réunit les coordonnées
distinctes et une scission les conserve sur la fiche d’origine. Une identité peut être détachée
d’un contact fusionné pour retrouver une fiche indépendante. L’oubli d’un contact exige les
droits Contacts et Mémoire puisqu’il efface aussi les souvenirs associés.

L’option Memory **Enregistrer les coordonnées détectées** enrichit le carnet en arrière-plan à
partir des messages humains ou IA. Une coordonnée déjà connue ne déclenche pas d’inférence ; une
nouvelle coordonnée utilise le contexte, le modèle Décision et le texte ultra-léger pour identifier
son propriétaire. Une attribution incertaine ne crée pas de fiche. Dream peut rapprocher les
doublons après confirmation d’identité, avec le seuil de similarité commun (92 % par défaut).

Les agents disposent de `contact_list`, `contact_get`, `contact_create` et `contact_update`,
uniquement pour **leur propre carnet**, même avec une délégation d’administration plus large.
Lecture et recherche sont actives par défaut ; création et modification sont Sur demande.
Un e-mail enregistré devient connu de la politique Mail entrante par défaut. Les fiches sont
aussi accessibles sous `galaris://contact/` dans Fichiers et par File Sharing : chaque lecture,
y compris depuis Memory ou une ancienne révision, reconstruit le JSON courant sans copie dans
les souvenirs. Les modifications génériques de nom/téléphones/adresses exigent le `expected_etag`
lu au préalable ; identités et métadonnées restent protégées. Une liste omise est conservée,
une liste fournie remplace l’ancienne et une liste vide l’efface.

`messenger_search_users` découvre aussi tous les autres agents et les utilisateurs actifs de
Galaris sans échange préalable, par nom, e-mail, code/poste d’agent ou adresse `agent:<ID>` /
`user:<ID>`, avec plusieurs termes dans un ordre quelconque. Cette recherche ne crée ni fiche
privée ni droit d’envoi. Les cartes Contact dans les documents relisent les coordonnées selon
les droits du lecteur ; partager le document ne partage pas le carnet.

La **Communication inter-agents** se règle par connexion de messagerie : `none` interdit
les échanges, `team` les limite aux équipes communes actives et `all` ouvre le dialogue aux
autres agents autorisés. Ce contrôle vaut pour les envois et réceptions ; une délégation
interne vérifie les deux connexions avant admission. Il ne change pas les droits de dialogue
avec les humains et ne partage pas les ressources citées.

Sources : [interface Messenger](../../../back/app/messenger/interface.py),
[fonctions Messenger](../../../back/app/messenger/mcp.py), [bridges](../architecture/flows/messaging.md),
[Telegram/WhatsApp](../bridges/telegram-whatsapp.md), [contacts](../../../back/app/contact/router.py).

<a id="voix"></a>
## 9. Voix et appels en direct

Galaris distingue trois usages : **dicter un texte**, **échanger des notes vocales** et **tenir un
appel audio en direct**. Ils peuvent utiliser des ressources différentes.

### Deux modes de conversation vocale

| Mode | Comment il fonctionne | Prérequis |
|---|---|---|
| **STT → agent → TTS** | Le son est transcrit, le contrôleur agentique traite le tour, puis une voix lit la réponse. | Transcription et voix de synthèse configurées, avec le modèle de conversation. |
| **Speech-to-speech natif** | Une session du fournisseur traite directement l’audio et restitue de l’audio. | Modèle temps réel et voix native compatibles. |

Le chat natif peut établir un appel WebRTC. Matrix et Nextcloud Talk disposent de leurs transports
vocaux. La configuration prévoit les ressources de signalisation et de traversée réseau nécessaires
selon l’installation, dont TURN. Une option d’auto-réponse existe pour les
parcours externes pris en charge.

### Actions et continuité

En mode transcription → agent → synthèse, l’écoute continue pendant une transcription lente.
La détection locale de parole filtre les bruits en préservant les débuts de mots et les pauses
naturelles. Le Chat affiche une bulle **Écoute en cours** dès la détection ; les modèles de transcription
temps réel compatibles actualisent son texte pendant la parole. Les modèles par lots publient le
texte lorsqu’il est prêt. Le message final remplace la bulle ; une transcription vide ne crée
ni message ni réponse d’agent.

Une parole détectée met la lecture en pause. Une transcription vide reprend à la position
interrompue ; un texte final non vide abandonne l’ancienne lecture et déclenche la nouvelle
réponse. Des fragments tardifs ne réactivent pas une prise de parole terminée. Le mode
speech-to-speech natif conserve son propre comportement d’interruption.

Sur Android, y compris dans la PWA installée, les appels utilisent les boutons physiques de volume
système. La sortie Web Audio s’ouvre après l’activation du microphone et conserve la réduction
d’écho. Le réglage de volume interne est retiré ; les anciennes préférences locales sont ignorées.
**Activer l’audio** débloque une lecture interdite par le navigateur. Le routage sonore effectif
et les profils Bluetooth restent gérés par Android et le navigateur.

Le raccrochage par l’agent exige l’autorisation `voice_call_stop` sur Chat.
Les règles explicites **Demander** ou **Bloqué** restent prioritaires. Services → Autorisations permet
de modifier la règle de la connexion Chat ; **Toujours autoriser cette fonction** dans une demande
mémorise l’accord pour cette connexion.

La voix temps réel accepte une interruption pendant un appel d’outil lent : elle coupe la
restitution en cours et ne reprend pas l’ancienne phrase quand le résultat arrive. Les effets
déjà acquis restent enregistrés. Les moteurs distinguent arrêt demandé et libération physique
du transport ; un worker ancien ne peut plus publier après révocation de son autorité audio.

Les gestionnaires habilités peuvent **Raccrocher de force** depuis un tour vocal : session,
leases, checkpoints et autorisations en attente sont révoqués, en conservant messages et travaux
métier. Un arrêt non encore confirmé reste visible. La suppression d’un tour attend le nettoyage
audio ; une demande durable, suivie dans l’interface, reprend après erreur ou redémarrage avant
de retirer le tour. Une fermeture de transport en échec n’est pas déclarée acquittée.

- Démarrer, suivre et terminer un appel ; consulter la disponibilité de la voix avant son lancement.
- Parler à l’agent, recevoir du texte/de l’audio et interrompre une réponse lorsque le transport
  et le moteur prennent en charge cette interaction.
- Utiliser le contexte de conversation, le contact, les documents récents et les outils autorisés.
- Lancer un travail durable pendant l’échange vocal, au lieu d’immobiliser l’appel jusqu’à la fin.
- Suspendre le travail Dream lorsque l’activité vocale exige la priorité.
- Arrêter l’audio quand l’autorisation d’appel est retirée.

Le suivi des appels conserve l’agent, le canal, l’interlocuteur, la durée, les tours, les
interruptions et les erreurs. Le détail d’un tour expose la transcription lorsqu’elle existe,
l’objectif effectif, la réponse, les appels LLM et les temps de premier texte/premier audio.
Un tour peut recevoir une correction de sujet et être exporté vers le Lab. Le Lab vocal évalue la
réponse à une **transcription**, pas la qualité acoustique du STT/TTS.

Le transport navigateur contrôle l’autorisation avant l’appel, puis périodiquement dans une
boucle indépendante des trames audio : une requête de droits ne bloque pas chaque paquet sonore.
Un refus, un échec ou un délai dépassé ferme l’appel et vide l’audio en attente, même sans parole.
Raccrocher arrête la capture, le transport et cette surveillance.

Les candidats ICE sont envoyés en lots ordonnés de 50 au maximum, y compris ceux arrivés pendant
un envoi en cours. Les candidats tardifs de relais sont conservés. Une erreur de signalisation
est affichée mais ne coupe pas automatiquement une route WebRTC qui fonctionne encore.
Le début de parole conservé avant confirmation est borné par la durée du son PCM et non par
le nombre de trames : changer leur taille ne fait pas perdre les premiers mots.

Sources : [voix](../../../back/app/voice/), [appels natifs](../../../back/app/chat/router.py),
[parcours vocal](../user/README.md),
[flux voix](../architecture/flows/messaging.md).

<a id="taches"></a>
## 10. Travaux, planification et collaboration

### Créer et cadrer un travail

Un travail peut provenir de l’interface, d’une conversation, d’un courrier entrant, d’un agent,
d’un Goal ou d’un calendrier.
Elle porte un libellé, une consigne autonome en HTML, un agent, une origine et des
références de contexte. On peut demander le choix automatique du mode ou forcer les options admises :
exécution directe, planification, complexité standard/high et effort de raisonnement.

Le **Dispatcher** choisit la route et l’effort dans la politique autorisée par le harnais. La
complexité représente le travail cognitif : un long transfert de fichier n’impose pas à lui seul
le modèle high. L’identité et le modèle sont résolus avant l’exécution.

Les couples admis sont `EXEC standard`, éventuellement `EXEC high` et `PLAN high`.
Les contraintes explicites et les décisions héritées d’un parent réduisent
cette liste. Un seul choix produit une décision déterministe sans appeler ni résoudre un modèle
dispatcher ; plusieurs choix autorisent une inférence limitée à cette liste. Un résultat invalide
ou un modèle absent revient au premier choix permis, avec motif conservé. Aucune combinaison
compatible produit une erreur explicite ; `PLAN standard` n’est pas un repli implicite.

La **capsule de contexte** fige les informations antérieures utiles : conversation, travaux récentes,
ressources et mémoire, avec leur provenance et les éventuelles troncatures. L’agent reçoit aussi son
rôle, ses compétences autorisées et le catalogue d’outils effectif.

Pour un travail admise depuis une conversation, la demande source reste distincte du complément
de contexte. Les messages et fichiers déclencheurs sont conservés même si ce complément omet une
contrainte ou une ressource. Le cadrage ne réécrit pas la demande initiale et ne s’appuie pas sur
des événements survenus après l’entrée qu’il doit traiter.

Les objectifs de travail rédigés par un modèle sont validés comme HTML éditorial pendant les essais
de sortie structurée. Une sortie invalide peut ainsi être corrigée avant l’admission du travail,
sans attendre un échec lors de son enregistrement.

### Adapter la méthode à la mission

Le Dispatcher choisit aussi l’organisation du travail, dans sa même décision de routage :
**directe**, **suivie par jalons** ou **à clarifier**. Une action simple reste directe. Une mission
longue ou complexe peut conserver une méthode, jusqu’à vingt jalons avec critères d’acceptation,
observations et URI de ressources, ainsi qu’une prochaine action. Ce suivi ne fragmente pas un
livrable cohérent en travaux artificielles ; les sorties indépendantes restent coordonnées par le
Planner, qui transmet l’organisation aux feuilles.

`work_get` restitue le suivi et sa révision ; `work_update` enregistre les jalons du travail
courante, uniquement pour son exécuteur et pendant une phase active non suspendue. Une mise à jour ordinaire identifie le jalon et les champs à changer. La réponse confirme le plan enregistré et signale les changements omis. Pour une correction ou un remplacement avec contrôle de version, `expected_revision` correspond à `work_plan_revision` dans `work_get` (0 initialement). Modifier un jalon déjà terminé exige une
raison explicite. Le progrès déclaré ne remplace ni la vérification des ressources ni le résultat
terminal du travail.

Si l’intention, le périmètre ou la profondeur attendue est ambigu, une question durable suspend
le travail. La réponse relance le routage avec cette précision. Une question impossible à livrer
ou expirée sans réponse produit une erreur sans démarrer l’exécution ; une inconnue technique
que l’agent peut inspecter ne nécessite pas à elle seule une question humaine.

Sources : [organisation adaptative](../../../project/decisions/0171-adaptive-task-organization.md),
[contrat des jalons](../../../back/app/agent/work_contracts.py),
[persistance et concurrence](../../../back/app/work/tests/test_work_tracking.py).

### Conserver le périmètre demandé

Une autorisation de travail sur un dossier suit ses membres actuellement accessibles, y compris
les documents créés dans ce dossier. Elle ne couvre ni les documents étrangers ni d’autres effets ;
les ACL et les autorisations d’outils restent contrôlées à chaque mutation.

Les nouveaux travaux conservent un périmètre sourcé : demande originale, exigences, références
exactes autorisées, amendements et réponses de clarification. Les enfants héritent du périmètre
parent ; le texte d’une étape, un profil ou un souvenir ne crée pas une autorisation supplémentaire.
Le plan doit déclarer les exigences couvertes et ses cibles : une exigence omise ou une cible
sans source est refusée. Une clarification peut rester sur le même travail.

Les fonctions qui déclarent leurs effets enregistrent une décision avant l’action et revérifient
le périmètre après l’autorisation native. Lire une ressource n’autorise pas sa modification ;
une ressource créée et vérifiée pour ce travail peut être actualisée. Une révision périmée,
un travail arrêté ou une cible divergente empêche l’effet. Les fonctions sans description d’effet
conservent leurs contrôles existants et signalent cette limite. Les ACL métier restent applicables.
L’activité restitue un résumé du périmètre et les décisions ; les anciennes travaux sans périmètre
conservent leur parcours. Le suivi d’un Goal ne crée pas de nouvelles autorisations.

Sources : [portée et provenance](../../../project/decisions/0170-execution-scope-and-durable-controls.md),
[garanties des effets](../../../back/app/work/tests/test_execution_scope.py).

### Planifier et déléguer

Le Planner peut produire un plan ou demander un cadrage. Un plan comporte des étapes, des
livrables, des critères de succès et des dépendances ; sa profondeur et ses feuilles sont bornées
par les réglages, sans plafond distinct du nombre total de nœuds. Le plafond par défaut est de
**200 feuilles** et trois niveaux. Les étapes deviennent de **vraies travaux**, consultables dans
l’arborescence, et leurs résultats alimentent la synthèse du parent.

Le Dispatcher privilégie PLAN pour des livrables indépendamment vérifiables et reprenables,
même séquentiels et partageant un suivi. Les phases d’un même document ou d’un travail étroitement
couplé restent en exécution directe ; la difficulté seule ne justifie pas un plan.
Chaque feuille conserve une unité de travail complète. Pour plusieurs cibles indépendantes,
la procédure complète se répète par cible plutôt que de créer une feuille par phase transversale.
Les politiques d’effets et de concurrence sont fixées par le serveur, sans être choisies par le modèle.

Les **collections progressives** découvrent un inventaire dans un Dataset JSON, vérifient sa
complétude et les droits, puis figent sa révision. Un travail par élément substantiel est créée
par vagues bornées par le plafond de feuilles. Une collection accepte jusqu’à **1 000 éléments**
et un inventaire de **2 000 000 caractères** ; la profondeur inclut les éléments. Un petit lot
mécanique connu d’au plus cinq éléments peut rester une feuille. Un inventaire incomplet ou un
plan excessif échoue explicitement, sans concentrer silencieusement le travail dans une feuille.
L’ordre reste séquentiel, la progression inclut les éléments connus encore non matérialisés,
et **Réessayer** conserve les succès et l’inventaire figé pour reprendre les éléments en erreur.

Sources : [contrats du planner](../../../back/app/agent/planner_contracts.py),
[parcours de collections et reprise](../../../back/app/agent/tests/test_planner_collections.py).

Le harnais interne autorise la planification. La politique Hermès utilise une exécution autonome
directe.

Un agent peut déléguer à un collègue autorisé, conserver le lien parent/enfant et attendre une réponse.
Les attentes de collaboration ont une corrélation, une échéance et des limites de tours. Le parent
peut être suspendu puis repris lorsque les contributions attendues sont revenues. Les pauses
humaines restent prioritaires sur une nouvelle délégation.

Un échec de tentative encore soumis à la décision de retry du scheduler ne clôt pas prématurément
le plan ou l’attente d’un collègue. La synthèse conserve les diagnostics des étapes échouées,
même lorsque les résultats réussis sont longs.

Une **action de clôture explicitement demandée**, comme enregistrer un bilan même en cas d’échec,
peut s’exécuter après une étape en erreur ou bloquée. Les autres étapes dépendantes sont écartées ;
la clôture reçoit les diagnostics. Un bilan réussi ne transforme pas le plan en succès : le parent
reste en erreur et expose la cause, le résultat partiel et la décision attendue. Un retry manuel
préserve les réussites, reprend le travail inachevé et réarme la clôture pour actualiser le bilan.

Sources : [clôture après échec](../../../project/decisions/0172-requested-closing-actions-after-failure.md),
[reprise et bilans](../../../back/app/agent/tests/test_planner_service.py).

### Clarification et approbation

Un travail peut demander une précision ou une autorisation et attendre la réponse de l’humain
concerné. Une réponse libre peut résoudre une interaction en attente dans la conversation. Une
approbation ne se déduit pas d’une réponse ambiguë.

Les accords portent sur la fonction d'une connexion ou le type exact d'action d'un harnais,
avec contrôle unitaire avant effet ; il n'existe plus de mode global d'auto-approbation.
Déléguer ne transfère pas les consentements d'un autre agent. Les harnais, dont Claude Agent embarqué, consultent l'autorisation Galaris et refusent l'opération lorsqu'un
accord valide manque ; ils ne fabriquent pas d'approbation humaine.

Une demande d’autorisation d’action reste ouverte jusqu’à sa résolution. Dans le Chat, ouvrez la carte pour vérifier l’action, ses arguments et le compte concerné. Un document reconnu s’ouvre sous réserve de vos droits de lecture. Vous pouvez répondre dans le Chat ou depuis **Superviser → Permissions**. Le compteur des réponses attendues tient compte des autorisations et des questions ouvertes, en excluant les discussions archivées. [Répondre dans le Chat](../user/README.md)

### Suivre et commander l’exécution

Si l’exécution se termine normalement avec un jalon obligatoire bloqué, le travail affiche **Terminée · objectif non atteint**. Consultez le bilan partiel puis choisissez **Réessayer** pour reprendre le travail bloqué en conservant les étapes réussies. Un ajout facultatif indisponible peut être omis. Une attente ouverte garde le travail en attente. Un travail terminé ne
peut plus être amendée : une extension du périmètre exige une nouvelle demande explicite.
Les exports de snapshots conservent l’ensemble des preuves, y compris les longues sorties d’outils.

L’écran **Activité** permet de :

- rechercher les travaux, filtrer par agent, état et période, et consulter les totaux correspondants ;
- distinguer les travaux créées, en routage, en exécution, planifiées, réussies ou en erreur ;
- voir les états opérationnels en attente, en cours, en pause, en attente d’un collègue ou terminés ;
- ouvrir l’objectif, les résultats du Dispatcher et du Planner, le résultat d’exécution et
  l’arborescence des travaux délégués ;
- inspecter les messages publics de progression, les appels d’outils, leurs arguments/résultats,
  les ressources, les tentatives, les erreurs et les coûts ;
- mettre en pause ou reprendre un travail et ses descendants non terminés ;
- annuler, terminer de force une exécution bloquée, relancer ou réessayer depuis la reprise admise ;
- modifier les champs autorisés avec contrôle de révision ; le statut ne se modifie pas comme du texte ;
- supprimer logiquement un travail, la restaurer via le contrat prévu ou nettoyer définitivement les
  travaux terminées avec le droit correspondant ;
- copier la référence canonique `galaris://work/<uuid>`, consulter/exporter ses données et l’envoyer au Lab.

La fiche et le panneau des travaux du chat retrouvent l’activité à l’ouverture et à la reconnexion :
pause demandée ou effective, attente, dernière tentative et prochaine reprise. La demande initiale
des nouveaux travaux, leur provenance, les ressources et les reçus conservés sont consultables.
`work_get` fournit également cette activité pour les travaux actives et terminées.

Un aperçu borné des derniers messages de progression survit à la fermeture de la vue. Les harnais
intégrés utilisent leurs messages natifs ; un harnais personnalisé peut utiliser les appels LLM
corrélés, avec une limite de chargement signalée. Les deux sources ne sont pas additionnées et un
événement tardif ne remplace pas le résultat terminal. Les anciennes travaux conservent les preuves
qu’elles possèdent ; leur demande initiale n’est pas reconstruite rétroactivement.

Les vues de travaux affichent les blocs de texte et de réflexion une fois terminés, tout en
actualisant les états et résultats d’outils pendant l’exécution. Les réponses conversationnelles
restent diffusées au fil de leur génération.

Après deux minutes sans réflexion, texte, arguments ou résultat d’outil reçus, le suivi signale
le silence sans interrompre le travail. Les pauses, attentes déclarées et pertes de connexion
sont distinguées. Pour le harnais interne, **Interrompre l’appel et reprendre** ferme la génération
et reprend le même travail avec ses résultats et son budget ; un outil engagé ou un effet incertain
empêche cette interruption. Une boucle de raisonnement répétitif peut recevoir deux récupérations
guidées au maximum, sans répéter les écritures réussies ; une boucle persistante laisse un diagnostic.
Réessayer un plan reprend la première étape inachevée, y compris dans ses groupes imbriqués.

La terminaison forcée libère les leases et les dépendances prévues, notamment un cycle de Goal
bloqué. La suppression d’un travail actif invalide son exécution afin qu’un worker tardif ne puisse
pas le faire réapparaître.

**Terminer de force** rend le travail terminale et révoque son lease même si sa révision a changé.
L’arrêt est committé avant la clôture du cycle Goal et les notifications, dont les échecs bornés
ne remettent pas l’arrêt en cause. Répéter la commande peut reprendre la clôture d’un cycle ouvert.
Un réessai ordinaire conserve le checkpoint opaque du driver et réconcilie son exécution existante ;
une autorité expirée ou révoquée reste refusée. Les refus de portée portent un diagnostic distinct,
non réessayable par simple changement d’arguments : la modification d’une cible exige un amendement
explicite. Un document de suivi déjà autorisé peut être résolu depuis le contexte d’une continuation,
avec sa provenance, sans autoriser les autres documents cités.

### Durabilité, reprise et livraison

Les admissions et événements enregistrés réveillent les schedulers et lecteurs après validation
en base. Pause et arrêt des inférences internes restent traités pendant le silence du fournisseur.
Rouvrir un suivi relit le journal ; fermer la vue ne stoppe pas la génération. Le contrôle d’absence
de progrès du harnais interne tient également compte des arguments d’outil en cours de génération,
sans les présenter comme un outil exécuté ni comme un résultat acquis.

Les phases, tentatives et leases sont stockées dans PostgreSQL. Un heartbeat renouvelle la propriété
d’une exécution ; une reprise récupère un travail abandonné selon son état. Les erreurs transitoires
suivent des délais et plafonds de retry distincts des erreurs terminales.

Le harnais interne conserve des **checkpoints d’effets** avant et après les appels MCP. Un effet
terminé peut restituer son résultat enregistré ; un effet non idempotent commencé sans résultat
certain bloque la reprise automatique pour éviter une double action. La reprise de l’historique
textuel ne suffit pas à rendre cet effet rejouable.

Une **erreur d’outil observée** est rendue au modèle comme résultat structuré : erreur, issue
`rejected` ou `unknown` et indications pour poursuivre. L’agent peut corriger sa demande,
vérifier l’effet, changer d’approche ou s’arrêter. Ce résultat ne consomme pas le budget de
correction des schémas et sa répétition ne termine pas à elle seule le run ; les budgets globaux
restent en vigueur. Les traces et incidents le présentent comme une erreur, jamais comme
un succès ou la promesse d’un retry automatique.

Un checkpoint distingue l’erreur déjà rapportée d’une interruption sans résultat enregistré.
La reprise restitue la réponse ou l’erreur conservée sans refaire l’appel. Une issue inconnue
ne prouve ni succès ni absence d’effet ; une mutation potentiellement non idempotente doit être
vérifiée avant répétition. Les reçus d’une console compatible peuvent réconcilier l’opération
réelle. Les retries manuels préservent le journal ; une tentative remplacée ou expirée ne peut
plus écrire ses checkpoints.

Le **Working Set** enregistre les ressources utiles au travail : entrées, fichiers produits et
livrables finaux. Il conserve des URI canoniques et des preuves d’outils, sans inventer un stockage
local absent. Quand un fichier final existe mais que son envoi a échoué, une commande de
**reprise de livraison** peut appeler directement le transport autorisé, sans régénérer le fichier
ni relancer le modèle.

Les uploads Messenger réussis enregistrent aussi un reçu de livraison : la notification finale
ne renvoie pas automatiquement la même image ou pièce jointe, même si l’outil spécialisé n’a
pas alimenté le Working Set. Un nouvel envoi explicitement demandé reste possible. Le reçu
porte la ressource, le message, la connexion et le salon observés ; il ne rend pas atomiques
le réseau et la base. Un texte de commande Git ou shell ne constitue pas une preuve de livraison.

La validation finale d’un plan rapproche l’artefact actif, son travail productrice, l’URI source et
la destination enregistrée de son reçu natif. Le reçu d’un autre fichier, d’une autre destination
ou d’une autre travail ne suffit pas ; un artefact périmé ou en échec ne prouve pas un résultat disponible.
Une mise à jour sur place doit viser l’URI complète demandée. La récupération d’une exécution
échouée par une réponse modèle vide exige elle aussi cette correspondance ; une réussite directe
déjà déclarée par le driver conserve son contrat de résultat terminal.

Source : [correspondance des preuves](../../../back/app/agent/delivery_evidence.py).

### Temps observés et coûts conservés

Les détails de travail et de conversation distinguent l’attente, la préparation et la première
sortie observable, avec le temps dans les appels et entre les appels avant cette sortie.
Ils utilisent les mesures effectivement disponibles : une donnée absente reste absente. Le début d’un appel
d’outil peut constituer la première sortie ; il ne prouve pas la réussite du travail.

Les mesures distinguent préparation, admission, première prise en charge, traitement sous lease,
attente, pause et backoff. Les intervalles suivent les transitions persistées ; ils ne se fondent
pas seulement sur une date d’audit correspondant au début d’une transaction longue. À l’ouverture
d’une ancienne travail, les appels LLM conservés peuvent restituer ses périodes de traitement sans
inventer un instant historique manquant.

Les coûts utilisent les appels réellement persistés par la passerelle, y compris préparation,
planification et dispatcher lorsque sa sortie est invalide. Les finalisations répétées ne
recomptent pas un appel. Les usages sous abonnement conservent un coût facturé nul selon leur
contrat ; une estimation de repli reste distinguée d’une facture connue.

Le détail d’un travail charge **Bilan des coûts** à la demande pour le travail et ses
descendantes autorisées, par usage. Chaque appel physique compte une seule fois, y compris les
échecs et nouvelles tentatives ; les totaux parents et enfants ne s’additionnent pas. Montants
déclarés, estimés, partiels et inconnus restent distincts : **—** signifie preuve absente, pas
gratuité. Facturation d’abonnement et valeur d’inférence restent séparées. Les nouvelles preuves
de facturation survivent à la suppression des traces détaillées ; l’historique déjà supprimé et
les opérations non tracées ne se reconstruisent pas. Actualiser relit les preuves ; changer de
travail efface le rapport précédent. Un statut de travail réussi ne suffit pas à calculer un coût
par réussite métier.

Source : [inspection des coûts d’un travail](../user/work.md).

### Budgets et capacité

Des limites optionnelles portent sur les tokens, le coût et le temps d’un arbre de travaux, avec
possibilité de partager la consommation entre les cycles d’un Goal. La vue budget indique la
consommation enregistrée, les réservations de phases et le restant estimé. Des réglages bornent
également les requêtes au modèle, les appels d’outils, la concurrence globale/par utilisateur et
l’équité du scheduler.

Ces limites contrôlent l’admission de nouvelles phases. Elles ne sont pas un plafond contractuel
sur la facture fournisseur : une phase en cours peut dépasser sa réservation.

Sources : [contrat travail](../../../back/app/work/schemas.py), [commandes](../../../back/app/work/router.py),
[contrats agentiques](../../../back/app/agent/contracts.py), [flux](../architecture/flows/agent-execution.md),
[machines d’état](../architecture/state-machines.md), [tests métier](../../../back/app/work/tests/).

<a id="objectifs"></a>
## 11. Objectifs durables

Un Goal confie une finalité à un agent avec un **référent humain** joignable par Messenger. Il peut
servir à une veille, un suivi de dossier, une amélioration continue ou un travail qui doit progresser
par passages successifs.

### Paramétrer et organiser les objectifs

- Créer un titre et une description riche ; choisir l’agent responsable et le référent humain.
- Définir une fréquence entre cycles, des dates fixes récurrentes dans un fuseau choisi,
  **ou** un objectif parent comme déclencheur relationnel. Ces modes sont exclusifs et
  la hiérarchie ne peut pas contenir de cycle.
- Consulter l’arbre des objectifs et les liens parent/enfant.
- Définir des fenêtres hebdomadaires de travail, avec jours et horaires ; la fenêtre d’un Goal
  restreint la fenêtre globale. Les objectifs déclenchés par un parent suivent leur mode propre.
- Mettre le Goal en pause, le reprendre, le terminer ou demander un cycle immédiatement.
- Suspendre les nouveaux cycles de l’onglet **Objectifs** ou **Auto-apprentissage**, ou définir
  une plage horaire commune aux deux groupes.
- Modifier description, suivi et réglages avec contrôle de révision. L’affectation de l’agent
  ne peut plus être changée comme une simple préférence après le début des cycles.
  Le rattachement ou le retrait d’une projection Memory dérivée conserve la révision d’édition ;
  une modification concurrente du Goal provoque toujours un conflit de révision.
- Supprimer un Goal lorsque son état le permet ; une exécution inachevée doit être traitée auparavant.

Les fréquences acceptent aussi semaines, mois et années. Les catégories sont privées à leur
créateur et ne modifient aucun droit. Les sous-objectifs héritent du classement de leur racine
pour le filtre et le tri, tout en conservant leur catégorie propre en cas de détachement.
La couche Objectifs de l'[Agenda](../user/calendar.md) relie chaque passage échu à son cycle
et à sa Work ; les modifications de planning conservent le passé.

### Travail, jugement et suivi

Les critères de fin portent sur le résultat attendu : un rapport créé, un message envoyé ou
un travail réussie ne prouvent pas à eux seuls que l'objectif est atteint. Un cycle peut
utilement attendre une décision précise du référent ; il ne doit pas produire du contenu
uniquement pour poursuivre l'activité. Une décision déjà enregistrée se relit à sa source.
Un refus d'accès reste une limite, sans devenir une demande d'élargissement des droits.
Le résultat de la Work conserve les preuves et devient le contexte du cycle suivant ;
les livraisons réellement demandées restent des actions distinctes à effectuer.

Un cycle crée un travail ordinaire, qui passe par l’orchestration commune. À sa fin, le mécanisme de
monitoring transmet le résultat, les observations et le suivi existant au LLM décisionnel
du profil pour un seul choix `CONTINUE`/`STOP`, sans modèle texte, synthèse ni revue.
Sans ce modèle ou en cas de panne, les cycles continuent selon leur planning. Un blocage
ne provoque pas de pause ; les contrôles humains et les attentes de réponse sont préservés.
Les décisions, les erreurs et les coûts restent consultables.

Les anciens payloads de suivi génératif restent lisibles dans les historiques et jeux du Lab.

La nouvelle Work reçoit la description d’origine, le résultat du cycle précédent et la
référence `document://` du suivi, à lire par pages selon les besoins ; son objectif n’incorpore
pas une copie complète de ce document. La référence ne confère aucun droit supplémentaire.
Une modification du Goal, du suivi ou du travail invalide une décision devenue périmée ;
un retour tardif du modèle ne peut annuler une pause ou une clôture humaine.

La description est une **colonne HTML du Goal**, sans document ni historique de texte.
Le suivi reste son unique document associé, avec l'éditeur et les révisions documentaires.
Les agents lisent les deux contenus via `galaris://goal/<uuid>` ; le suivi conserve aussi
son URI `document://`. `goal_update_suivi` conserve le contrôle de révision.

Dans **Préférences → Instructions**, les personnes habilitées peuvent personnaliser le prompt
de décision, puis revenir au défaut. Les prochains jugements utilisent ces consignes pour
choisir `CONTINUE` ou `STOP` ; aucune synthèse du document de suivi n'est générée.

La fiche affiche les cycles récents et paginés, leur travail, leur état, leur verdict, les appels et
les coûts. Reprendre un Goal terminé peut ouvrir de nouveaux cycles tout en conservant son histoire.
Le runner attend lorsque l’agent est déjà occupé et respecte les pauses et horaires applicables.

La demande « Exécuter un cycle maintenant » reste persistée jusqu’à la création de son travail.
Elle contourne les fenêtres horaires et attend si son groupe est en pause. Une panne du modèle
de monitoring conserve le diagnostic et les coûts, enregistre `CONTINUE` et laisse le travail
suivant admissible. La Work et le résultat du cycle précédent restent conservés.

La page Objectifs peut lire la disponibilité de l’ordonnancement sans droit d’édition des réglages,
en distinguant la pause du groupe et la période hors horaires, avec la prochaine activation lorsqu’elle
est connue. Les changements en direct actualisent cet état. L’éditeur d’horaires conserve le
brouillon et permet de sélectionner des jours ou heures entiers.

### Classement personnel du suivi

Le suivi est le seul document associé au Goal. Il est créé non classé : présent dans la liste,
absent de l’arborescence, y compris à la racine. Chaque utilisateur peut le classer ou le retirer
de son classement librement. Aucun dossier Objectifs ni rangement automatique de livrables
n’est imposé. Les anciens dossiers deviennent des dossiers ordinaires, sans renommage ou
recréation automatique.

### Solliciter le référent

L’agent peut poser une question au référent via `goal_ask_referrer`. La question est corrélée à
l’attente ; les rappels sont espacés de 24 heures et leur nombre est configurable, avec un rappel
par défaut. En l’absence de réponse au terme prévu, le Goal se met en pause. Une réponse peut
reprendre le travail selon l’état courant. Une simple information de progression utilise un envoi
Messenger sans ouvrir cette attente.

Sources : [schémas Goal](../../../back/app/goal/schemas.py), [API](../../../back/app/goal/router.py),
[outils](../../../back/app/goal/mcp.py), [tests](../../../back/app/goal/tests/).

<a id="memoire"></a>
## 12. Mémoire et recherche de connaissances

Quand une conversation change de sujet, le rappel recherche des preuves pertinentes pour la nouvelle question. Une date de validité, un nom ou le titre précis d’un document peut départager des sources proches. Une recherche peut ne proposer aucune référence. Les résultats provenant des documents et fichiers partagés restent soumis aux droits courants sur la source. [Sélection et contrôle des sources](../architecture/flows/memory.md)

### Ce qui est conservé

La mémoire durable se distingue de l’historique immédiat d’une conversation. Une entrée peut porter
un savoir, un événement, un contexte social, une information centrale ou un élément de travail.
Un souvenir acquis par un agent représente **un fait atomique structuré** : sujet référencé,
propriété en `snake_case` et valeur scalaire ou référence, avec unité et négation facultatives.
Le serveur construit sa vue HTML et conserve mots-clés, nature, métadonnées, propriétaire et dates.
Les notes humaines et souvenirs historiques restent lisibles. Chaque souvenir reste privé à son agent.
Un document possède son titre, son contenu complet, ses droits de partage et sa synthèse HTML
facultative courante, tous détenus par `app.document`. Le résumé et les mots-clés n’ont pas
d’historique propre ; restaurer une version du contenu les préserve. Il existe sans
souvenir personnel ni nœud Memory ; le graphe peut en conserver une référence reconstructible
dont chaque lecture revérifie les droits de la source. Modifier le document ne
réécrit pas immédiatement cette synthèse ; Dream peut actualiser une description automatique
selon les seuils de taille et de changement cumulé, en préservant un résumé manuel.
Le document et sa synthèse partagent une seule liste de mots-clés, modifiable depuis les deux
fiches sous les droits du document. Cette seule modification ne crée pas de révision de contenu.
Les mises à jour distantes préservent les brouillons ; un conflit conserve les saisies.
Une reconnexion ou une actualisation des accès relit le détail ouvert après avoir masqué
ses données. Un accès confirmé restaure le détail et son brouillon ; un refus ferme la fiche.
La synthèse suit la durée de vie du document : elle ne peut pas être oubliée ou fusionnée
indépendamment. Supprimer le document supprime aussi sa synthèse et les versions du contenu.
La migration conserve les URI, versions et destinataires des documents existants. Les anciens
souvenirs partagés deviennent des documents ; les anciens titres privés rejoignent leur contenu.
Une sauvegarde SQL vérifiée précède le transfert et reste conservée avec les ressources référencées ;
elle ne remplace pas la sauvegarde des fichiers. Voir la
[décision d’indépendance](../../../project/decisions/0223-memory-document-independence.md) et les
[garanties de conservation](../../../back/app/document/tests/test_independence_upgrade.py).

La recherche utilise le contenu courant complet des documents et leur synthèse, ainsi que les
souvenirs autonomes. Elle renvoie un seul résultat par couple document/synthèse et applique les
droits actuels du document aux deux contenus.
La recherche documentaire directe reste disponible sans l’index Memory facultatif. Un agent
peut acquérir séparément un souvenir personnel concernant un document autorisé ; ce souvenir
ne devient ni son résumé partagé ni la source de ses droits.
Les souvenirs proposent des extraits et les cartes documentaires peuvent afficher une miniature
de la révision enregistrée. Les modifications ne demandent pas de motif libre ;
la traçabilité conserve le contenu des versions, les dates, les auteurs, les travaux et les sources.

La nature distingue **souvenir**, **document**, **pièce jointe**, **dossier**, **fichier**
et **répertoire**.
Les anciennes catégories cognitives `semantic`, `episodic`, `social`, `core` et `working`
ne sont plus des types éditables ni des filtres : le classement repose sur le contenu,
la nature du nœud et sa provenance. Leur retrait n’efface pas les connaissances historiques.
Un document n’est pas simplement un autre nom pour une connaissance extraite automatiquement.

Les connaissances sont reliées à leurs **sources**, à leurs révisions et à des relations avec
d’autres nœuds. Les projections métier permettent aussi de retrouver agents, contacts, sujets,
objectifs, cycles et processus depuis la mémoire, tout en conservant leur source d’autorité.

- Créer explicitement une mémoire avec `memory_remember` ou les surfaces d’édition autorisées.
- Produire une synthèse attribuée de conversation avec `memory_summarize` lorsque cet échange
  mérite d’être conservé : faits, décisions, engagements et questions ouvertes.
- Consulter et modifier une mémoire éditable, son contenu et ses mots-clés.
- Parcourir l’historique, les sources et les relations ; créer des liens manuels avec une cible accessible.
- Utiliser un formulaire commun pour consulter, créer ou modifier une mémoire ; saisir les
  mots-clés sous forme de valeurs individuelles et enregistrer sans fermer la fiche.
- Lire le contenu d’une ancienne version depuis l’onglet Historique, puis revenir à la mémoire
  courante sans perdre le brouillon. La lecture de l’historique reste accessible sans droit
  d’édition ; un chargement échoué peut être relancé et une réponse tardive ne remplace pas la
  version sélectionnée.
- Partager un document avec un humain, un agent ou une équipe, en lecture ou écriture ;
  sa synthèse hérite de ces droits. Les souvenirs autonomes ne se partagent pas.
- Oublier explicitement une mémoire propriétaire : l’effacement porte aussi sur les révisions et
  ressources couvertes, sous réserve des protections des objets gérés par un domaine.

Les acquisitions automatiques commencent privées. Une projection gérée par un autre domaine peut
être en lecture seule ou protégée ; modifier sa copie n’est pas une manière de modifier l’objet
métier d’origine.

L’écriture immédiate par `memory_remember` est destinée aux faits rares et importants dont la
conservation ne doit pas attendre Dream. L’extraction ordinaire appartient au travail de fond ;
la présence de l’outil n’invite pas l’agent à mémoriser chaque échange ou chaque action.

Une déduplication par contenu respecte aussi les dates de validité : un même fait confirmé sur
une nouvelle période ne réutilise pas silencieusement un souvenir expiré. Celui-ci conserve ses
dates et sa provenance et reste exclu du rappel tant qu’il est invalide.

`memory_summarize` utilise le modèle de l’agent, au maximum 200 messages et les 32 000 derniers
caractères. Il extrait plusieurs faits atomiques attribués selon l’acquisition Memory habituelle ; les souvenirs
existants de la salle ne sont pas remplacés en bloc. Un historique vide ou une erreur de modèle
ne stocke pas un faux résumé ni une copie brute de secours. L’ancien argument inopérant
de remplacement global n’est plus proposé : le contrat d’acquisition conserve les souvenirs existants.

`memory_remember`, l’extraction Dream et la capture après travail utilisent ces mêmes faits.
Un atome identique dans la même portée réutilise le souvenir sans appel modèle ; une propriété
complémentaire produit un autre atome. Les paragraphes libres ne sont plus acceptés par les outils
de mémorisation agentique. Auteur, date et citation restent dans la provenance. Les coordonnées
personnelles sont gérées dans Contacts : une proposition mêlant coordonnées et préférence est
refusée et doit être séparée. Les représentations directes de ressources priment sur leurs copies
lorsqu’une équivalence complète est prouvée ; un simple lien ne protège pas un souvenir de l’oubli.
Une correction explicite avec cible et révision conserve les deux affirmations et leur lien de
contradiction, sans effacer ni déclarer automatiquement fausse la précédente.

Sources : [faits atomiques](../../../back/app/memory/tests/test_atomic_facts.py),
[contrat et priorité des sources](../../../project/decisions/0257-atomic-memory-facts-and-source-priority.md).

Si le profil effectif dispose d’un modèle Décision, la similarité vectorielle ne suffit plus
à convertir une acquisition en simple rattachement : le choix spécialisé doit confirmer
l’équivalence complète avec le souvenir candidat. Une information nouvelle, une contradiction
ou une couverture partielle reste distincte. La révision du candidat est revérifiée après
l’attente du modèle ; un changement concurrent préserve la nouvelle connaissance. Le rattachement
ajoute une provenance sans réécrire ni supprimer le souvenir existant. Sans spécialisation,
le parcours de dédoublonnage existant reste utilisé.

Sources : [acquisition Memory](../../../back/app/memory/acquisition_service.py),
[équivalence et concurrence](../../../back/tests/test_decision_workflows.py).

Les écritures mémoire refusent les credentials détectés dans le contenu ou les métadonnées,
avec un diagnostic qui demande leur retrait sans les recopier. Le mot « secret » dans une phrase
ordinaire ne suffit pas à bloquer le texte ; les affectations de secrets, tokens et clés restent
contrôlées. L’extraction automatique masque les éléments détectés ou écarte un contenu non récupérable.
Voir les [garanties de filtrage](../../../back/app/memory/tests/test_safety.py).

### Temporalité partielle et rappels à venir

Un souvenir peut recevoir une **temporalité facultative** : année, mois, jour du mois, jour de
semaine, heure et minute, interprétés dans le fuseau global de Galaris (`TZ`). Aucun fuseau
n'est stocké par souvenir. Les composantes renseignées se combinent ; les autres restent
libres. Jour 27 et mois 9 correspondent à chaque 27 septembre ; une date sans heure couvre la
journée. Le formulaire explique l’interprétation et permet de retirer l’ancrage sans perdre le
contenu. Création, révisions, `memory_remember` et extraction Dream conservent cette information ;
des ancrages différents ne sont pas fusionnés. Les anciennes données ne sont pas datées par inférence.

Le rappel automatique donne priorité aux correspondances présentes ou prochaines, indépendamment
de la similarité textuelle, du sujet et du type, dans les droits, la portée d’interlocuteur et le
budget commun. L’anticipation vaut **24 heures par défaut**, réglable de 0 à 744 heures. Un souvenir
daté hors fenêtre est exclu du rappel automatique ordinaire. `memory_upcoming` consulte les pages
supplémentaires, jusqu’à 500 résultats par page. Cet ancrage concerne les rappels voulus à une date,
pas toute date historique citée dans un texte. Il reste distinct de la validité et ne déclenche
ni notification, ni travail, ni expiration.

Sources : [contrat temporel](../../../back/app/memory/temporal.py),
[cas temporels et droits](../../../back/app/memory/tests/test_temporal.py),
[outils Memory](../../../back/app/memory/mcp.py).

### Recherche hybride et rappel contextuel

La similarité propose des souvenirs candidats ; elle ne prouve ni leur équivalence ni leur
suffisance pour répondre. Sans décision affirmative de doublon, l'acquisition conserve le
nouveau fait. Une propriété complémentaire devient un fait distinct ; les anciennes preuves,
les mots-clés, les sources et la temporalité restent conservés.
Une contradiction conserve les deux affirmations et leurs sources ; un conflit de révision
ne provoque pas d'écrasement silencieux.

Les instructions d'agents, délégations et cycles Goal restent attribués à l'IA. Ils ne peuvent
pas créer à eux seuls une préférence ou un fait personnel humain. Les preuves d'outils restent
distinctes du récit final, et plusieurs extractions d'une même origine ne deviennent pas des
corroborations indépendantes. Les contre-affirmations accessibles sont signalées sans désigner
automatiquement une vérité. Le rappel conserve une place pour les souvenirs ordinaires lorsque
les échéances rempliraient le budget ; les autres correspondances restent dans `memory_upcoming`.

Une demande dépendant d’une préférence, d’une décision ou d’une reprise de projet invite l’agent
à rechercher les preuves absentes avant de répondre. Un calendrier saturé réserve jusqu’à la moitié
des places aux faits ordinaires. Les URI `document://` et `memory://` présentes dans une phrase
restent des ancres exactes, même après un long préambule. « Mon email » cible le correspondant
identifié ; les recherches simples de coordonnées utilisent une lecture exacte sans embeddings.
Un « oui » ou « merci » isolé ne remplace pas le sujet humain d’une relance ; un changement
explicite de sujet est respecté. Les fiches Contacts du même agent sont recherchables, avec leurs
coordonnées courantes, sans ouvrir le carnet d’un autre agent.

La recherche combine :

1. la correspondance lexicale dans le titre, les mots-clés et le contenu courant ;
2. la similarité sémantique calculée avec les embeddings ;
3. le sujet courant ou un sujet pertinent présélectionné ;
4. les relations confirmées, la provenance, la fraîcheur et les autres pondérations configurées ;
5. une sélection diversifiée et bornée pour limiter les résultats redondants.

Les candidats sont filtrés par **droits et validité avant le classement**. La voie du sujet et la voie
globale autorisée sont fusionnées, afin qu’une mauvaise affectation thématique ne masque pas une
connaissance pertinente. Le rappel restitue les meilleurs candidats disponibles jusqu’à la limite
demandée, sans seuil d’admission lexical ou vectoriel. Les termes de la question, leur rareté,
les titres exacts et les identifiants orientent le classement ; le contexte reste secondaire.
L’agent évalue l’utilité des résultats : leur présence ne prouve pas que le corpus contient la
réponse. Le rappel peut être vide faute de candidats autorisés et valides.
Une admission finale revérifie contenu, révision, droits et chemins de relations confirmées.
Un résultat corrigé, révoqué ou oublié pendant la recherche est écarté, même en repli lexical
ou à la reprise d’un contexte figé ; une ancienne occurrence n’emprunte pas l’autorisation
d’une autre occurrence du même nœud.
Les pages qui se recouvrent sont contrôlées occurrence par occurrence : chaque extrait et chemin
doit correspondre à son propre instantané. Les occurrences valides répétées gardent leur ordre ;
un lien supprimé ou redevenu suggéré n’est plus une preuve de chemin confirmé.
Voir les [garanties d’admission du rappel](../../../back/app/memory/tests/test_recall_admission.py).

Les documents sont recherchables par leur contenu complet, y compris les passages éloignés du
début. Chaque document contribue un résultat avec au plus trois passages, leurs références et
leur révision, dans le budget d’items et de caractères. Des documents proches qui apportent des
informations complémentaires restent distincts ; les doublons de titre et de contenu sont limités.

L’indexation conserve les sections, listes, tableaux et blocs de code autant que leur taille le
permet. Les contenus préexistants, modifiés ou en attente sont réconciliés en arrière-plan.
Un changement de modèle d’embeddings exige une reconstruction ; un index incomplet ou d’un
autre modèle n’est pas utilisé comme s’il était à jour. Les droits et la révision sont revérifiés
avant restitution, y compris lors d’une reprise de travail.

Si le modèle d’embeddings ou l’index est indisponible, le repli lexical est annoncé avec sa raison.
La recherche bornée ne promet pas une pagination exhaustive. Dans la liste d’administration,
la recherche textuelle utilise aussi le rappel hybride, avec une sélection de 500 souvenirs
sans date au maximum et une indication de troncature ; sans texte, la liste parcourt tous les
souvenirs sans date répondant aux filtres. Les correspondances temporelles s’ajoutent séparément.

Avant certains runs, un **contexte mémoire automatique** est construit sans appel à un modèle
génératif. L’agent peut approfondir avec `file_search` sur `memory://`. La recherche et l’injection
utilisent le rappel canonique, complété pour le contexte automatique par la priorité temporelle.

Les documents manipulés avec le même agent restent candidats au rappel au-delà des derniers
messages. Les références inaccessibles, d’un autre agent ou sans correspondance utile sont écartées ;
la capsule conserve la provenance et la révision du document retrouvé.

### Structure documentaire et mémoire des pièces jointes

Un document existe indépendamment de Memory ; le graphe peut conserver une référence facultative
soumise aux droits documentaires. Chaque pièce jointe possède **un seul
compagnon Memory**, avec URI, type MIME, taille et texte acquis ; le texte n’est pas le binaire.
Les synchronisations préservent les descriptions et leurs révisions. Toutes les catégories de
pièces jointes admises sont représentées. L’analyse de leur contenu est distincte de cette
projection : quatre options Dream, désactivées par défaut, peuvent remplir les compagnons encore
vides pendant les périodes disponibles (voir [Dream](#dream)).
Chaque dossier personnel conserve aussi sa propre identité, indépendante de son nom et de son chemin.

La structure forme des relations déterministes :

| Relation | Sens |
|---|---|
| `references` | Document vers un autre document explicitement référencé. |
| `has_attachment` | Document vers ses pièces jointes actives. |
| `uses_attachment` | Document vers une pièce jointe incorporée ou liée dans son contenu. |
| `in_folder` | Document vers chacun de ses dossiers personnels directs. |
| `parent_of` | Dossier parent vers sous-dossier. |

Les liens HTML, références riches et médias utilisant les URI documentaires ou URL locales
valides produisent ces relations. Une simple chaîne ressemblant à une URI, une URL externe,
une référence invalide ou une cible absente ne crée pas un document fictif. Les anciens chemins
libres ne créent pas une nouvelle arborescence. Aucune inférence ni aucun embedding n’est
nécessaire à cette projection ; elle conserve les relations manuelles et celles d’autres domaines.

Les écritures documentaires et de classement actualisent la structure dans leur transaction,
avant le succès de l’API. DbAdmin initialise les documents existants ; Dream fournit une
réparation déterministe depuis les sources courantes, sans promettre un délai réel maximal.
Un rejeu n’ajoute pas de doublon, n’augmente pas les poids et ne réactive pas une référence retirée.

Le rappel part de résultats lexicaux ou vectoriels autorisés, puis peut suivre jusqu’à quatre
liens, avec au plus 500 liens visibles par niveau et le budget de candidats existant. Les pièces
jointes et documents voisins doivent eux aussi porter des termes pertinents pour être restitués.
Les références sont directionnelles ; les liens de contenance se parcourent dans les deux sens.
Le poids diminue avec la profondeur et les résultats détaillés expliquent le chemin suivi.
Chaque extrémité est filtrée avant les limites : un objet interdit ne peut pas servir de pont.

### Droits et durée de vie de la structure

Les dossiers restent personnels dans la bibliothèque. Un agent voit dans Memory les dossiers
directement rattachés à ses documents lisibles et leurs ancêtres. Il peut voir plusieurs
classements personnels du même document sans duplication de celui-ci. Cette visibilité ne donne
accès ni aux documents interdits, ni aux branches sœurs, ni à une administration du dossier.
Un dossier vide ou sans descendant lisible est absent ; retirer le dernier accès justifiant
un chemin masque ce chemin. Aucun partage indépendant de dossier n’est créé.

Retirer une pièce jointe du document la masque dans la recherche courante, mais conserve son
identité et son texte pour les anciennes révisions. Oublier définitivement le document efface
aussi descriptions et versions de ses pièces jointes. Supprimer un dossier retire les liens de
classement sans supprimer les documents.

Les invalidations de droits ne transportent ni contenu ni identifiant devenu inaccessible.
Mémoire, graphe et éditeur réactualisent leurs données ; une réponse engagée avant la révocation
ne peut pas repeupler une vue invalidée. Une reconnexion revalide les accès sans retirer ceux qui
restent accordés par ailleurs.

Sources : [structure documentaire](../../../project/decisions/0106-document-structure-memory.md),
[tests de structure et de droits](../../../back/app/memory/tests/test_document_structure.py).

### Portée des interlocuteurs

Un souvenir extrait d’une conversation est lié au contact exact et au sujet observé. Le contexte
fourni à une nouvelle conversation tient compte de cet interlocuteur. Deux personnes rapportant le
même fait peuvent produire deux souvenirs distincts ; la similarité ne suffit pas à mélanger leurs
périmètres. La fusion de contacts est une opération explicite.

### Explorer et entretenir

La page Mémoire propose recherche, filtres et **graphe interactif 3D** Three.js : natures de nœuds,
relations, développement progressif, recentrage et plein écran. Le rendu 2D a été retiré ; si WebGL
est indisponible, un message permet de réessayer la 3D. Les pages s’affichent progressivement,
sans plafond global de nœuds ni filtre de période. Tous les répertoires connus sont chargés dès
l’ouverture, avec les racines File Share, sujets et contacts. Leurs fichiers se chargent à
l’approche par pages de 500 au maximum ; les cartes denses regroupent les répertoires de chaque partage.
Leur profondeur suit l’espacement local, sans étages rigides.
Un lien est masqué si une extrémité passe derrière la caméra. La dernière activité module
les deux tailles de base éloignée/proche et l’opacité ; les éléments anciens restent visibles.
Seuls les marqueurs visibles sont dessinés, avec un budget de titres évitant les collisions.
La 3D partage ses buffers GPU, prépare le placement dans un worker et ne tourne pas au repos.
Les cellules denses se replient en groupes d'affichage explorables, avec relations agrégées
par type, direction et statut ; les identités et liens canoniques sont conservés.
Les aperçus autorisés grandissent tardivement jusqu’à leur taille native. Chaque utilisateur
conserve positions, caméra, filtres et branches ouvertes par agent et contexte. Un état enregistré
incompatible est reconstruit automatiquement sans changer les données Memory. Les erreurs réseau
permettent de réessayer ; une sauvegarde reprise ne restaure pas un ancien cadrage.

Les éléments masqués par filtre, repli ou cadrage agrandissent leurs représentants visibles,
jusqu’à quatre fois leur diamètre normal. Leur poids remonte les parents masqués et inclut les
enfants connus non chargés ; leur retour retire ce poids sans déplacement. Le compteur inclut aussi
les éléments sans représentant. Les titres de ces représentants restent toujours visibles.
Les racines utilisent le libellé du Service enregistré en Memory, ou son schéma à défaut ; les anciens
titres « . » et « / » sont corrigés à la synchronisation, en préservant les titres personnalisés.

Toutes les cinq minutes lorsque l’onglet est visible, l’actualisation applique les ajouts,
changements et suppressions en arrière-plan, y compris dans les dossiers chargés. Elle conserve
caméra, positions, filtres et branches, aussi après reconnexion. Une panne temporaire laisse
la carte utilisable ; les changements de session ou de droits retirent les données protégées.

**Réinitialiser le positionnement** recalcule le placement du contexte courant et recadre la vue,
en conservant les filtres ; les positions sont enregistrées pour la réouverture. Translation,
rotation, zoom et dépliage des branches conservent une navigation cohérente après changement d’échelle.

Les branches d’au moins huit feuilles exclusives se replient en groupes avec compteur.
Le zoom ou un clic les déplie ; le dézoom les replie sans masquer les nœuds partagés.
Les positions et le cadrage sont conservés lors du zoom et de la fermeture d’un détail.
Le chargement spatial côté client et les sous-groupes sont disponibles ; la carte régionale
précalculée côté serveur reste prévue.

La recherche est réunie dans **Liste**, à côté de **Graphe** ; l’ancien onglet Recherche est retiré.
Le filtre temporel obligatoire est prérempli avec l’instant courant dans le fuseau global `TZ`. **Appliquer**
teste cet instant sans anticipation : les souvenirs sans date suivent les filtres texte/sujet/
interlocuteur, et les souvenirs datés correspondants s’ajoutent indépendamment de ces filtres.
L’union est triée et paginée sans doublons, avec priorité temporelle par défaut. La limite du rappel
textuel ne tronque pas les correspondances temporelles. La simulation utilise les droits et la
validité actuels ; elle ne reconstitue pas un état historique.

La liste affiche un tableau sur desktop et des cartes sur mobile, avec filtres et pagination
accessibles sans défilement horizontal. Le titre ouvre directement le détail autorisé ; les
actions disponibles tiennent compte de la nature de l’objet et des droits.

Une mémoire de pièce jointe conserve sa description textuelle et propose séparément un **aperçu
du fichier original**, depuis la liste, la recherche, le graphe ou son détail. La visionneuse
permet le plein écran. Les lectures utilisent le périmètre de l’agent sélectionné ; une erreur
peut être réessayée, et un changement d’agent ferme l’aperçu et écarte les réponses tardives.
Les dossiers restent des collections : ils n’ouvrent pas un éditeur de souvenir ou un aperçu de
fichier ; l’inspecteur du graphe permet de naviguer vers leurs contenus et relations.

Les résultats distinguent visuellement la nature document/souvenir. Les
relations portent des libellés français ou anglais, y compris les suggestions de rattachement,
de fusion et de scission. Les panneaux de mémoire des conversations donnent accès au contenu
et à sa provenance sans afficher un résumé séparé.
Documents, fichiers indexés et pièces jointes affichent leurs miniatures dans la liste.
La fiche sépare **Mémoire**, **Liens et relations** et **Historique** et conserve le brouillon
entre les onglets. Depuis une synthèse, **Ouvrir le document** ouvre son éditeur tout en
conservant la fiche mémoire. Les URL associées relient aussi les fichiers et contenus concernés ;
une association ne crée pas un droit de lecture supplémentaire.

Les actions Dream proposées dans la fiche peuvent décrire un fichier, régénérer une miniature,
analyser un document, vérifier les souvenirs ou synchroniser les liens compatibles.
Elles exigent propriété et droit d’édition et s’exécutent immédiatement, même si Dream
automatique est désactivé ou en attente. Enregistrer le brouillon précède leur lancement.
Les notes personnelles et l’historique sont conservés ; une modification concurrente prévaut
sur l’analyse et un échec de miniature conserve l’image précédente.

L’administration peut consulter les métriques, prévisualiser la rétention et les doublons, examiner
les constats de doublon/contradiction/vieillissement, appliquer une action ou écarter une suggestion.
Les politiques peuvent être désactivées, manuelles ou automatiques. Le vieillissement marque une
mémoire comme ancienne ; il ne l’efface pas à lui seul de la recherche.

Une réconciliation répare les liens structurels, de façon ciblée après certaines modifications,
périodiquement pendant l’inactivité ou sur lancement manuel. La prévisualisation de la rétention
est une estimation sans suppression. L’oubli explicite permet de supprimer une connaissance.

Sources : [API Memory](../../../back/app/memory/router.py), [schémas](../../../back/app/memory/schemas.py),
[parcours de consultation et d’aperçu](../../../front/browser-tests/memory.spec.mjs),
[navigation 3D et actualisation](../../../front/browser-tests/memory-3d.spec.mjs),
[partage](../../../back/app/document/item_sharing.py), [rappel et maintenance](../architecture/flows/memory.md),
[garanties de recherche documentaire](../../../back/app/memory/tests/test_document_retrieval.py).

<a id="documents"></a>
## 13. Documents, cartes mentales, Datasets et applications

Un document peut servir de texte de travail, de support multimédia ou de **page applicative**.
Une même page HTML peut réunir une explication éditable, un formulaire, un calculateur et un
graphique. Ses données durables peuvent vivre dans des documents **Données**, aussi appelés
**Datasets**, partagés avec d’autres pages. `app.document` possède les formats **Texte**,
**Données** et **Carte mentale**, avec des métadonnées, classements et révisions communs.
`app.document.text` fournit le HTML, `app.document.data` les Données JSON et
`app.document.mindmap` les cartes structurées. `app.dataset` reste un relais de compatibilité.
Les droits de chaque document restent indépendants.

| Ressource | Contenu et usages | Éditeur |
|---|---|---|
| **Texte** | HTML enrichi, médias, formulaires, CSS et JavaScript ; rapports, simulateurs et petites applications. | Tiptap et interface Quasar, sans vue Source dans les documents. |
| **Données** | JSON : tableau de réponses, paramètres de simulation, référentiel ou résultats structurés. | CodeEditor avec coloration syntaxique JSON. |
| **Carte mentale** | Arborescence de nœuds avec titres, notes, contenus riches, cases à cocher et références. | Éditeur graphique dans la bibliothèque Documents. |

### Formats extensibles et stockage commun

Le **format de document** est identifié par `document_format` et sa version. Les formats
intégrés sont **Texte** (`text`), **Données** (`data`) et **Carte mentale** (`mindmap`). Un registre public permet
à un module de contribuer un codec textuel ou binaire, son éditeur et ses capacités sans
créer une autre bibliothèque. Un contenu structuré en JSON n’est pas automatiquement un
document Data. Les formats d’exemple des tests ne sont pas des fonctionnalités livrées.

Tous les formats conservent identité, propriétaires, ACL, classement, révisions et contrôle
des conflits. Les contenus textuels résident dans PostgreSQL ; les contenus binaires retiennent
des fichiers immuables `core.storage`, y compris pour les versions historiques. Éditeur,
aperçu, intégration, miniature, PDF, import et export natif déclarent séparément leur prise
en charge native, leur repli ou leur indisponibilité. La déclaration d’une capacité ne vaut
pas qualification de son rendu ni certification d’un plugin.

`GET /api/documents/formats` et `file_schemes` exposent le catalogue. La création et le filtre
utilisent les commandes ordinaires de Documents ; aucun bouton autonome « Formats de document »
n’est proposé. Le téléchargement de source, courant ou historique, reste soumis aux ACL,
même lorsque le format n’est plus installé. Un code ou une version inconnus ne deviennent
jamais implicitement du HTML. Les intégrations imbriquées bornent profondeur et cycles,
sans transmettre les droits du document hôte aux ressources citées.

Les anciens codes `html` et `form` convergent vers `text` ; les identités, contenus, versions,
droits et URI restent conservés. Les anciens champs `document_type` et la route
`/documents/types` sont retirés. Le registre prépare les contributions. Les versions des formats suivent leur contrat de compatibilité.

Sources : [contrat des formats et qualification](../dev/document-formats.md),
[cycle de vie et permissions](../../../back/app/document/tests/test_formats.py),
[migration des formats](../../../back/app/document/tests/test_format_migration.py).

### Insérer des données et les présenter en graphique

Dans un document Texte ou le contenu riche d’un nœud de carte mentale, choisissez **Insertion → Insérer un graphique**. Saisissez les libellés et les valeurs, puis choisissez des barres, une courbe ou des secteurs. À la réouverture, sélectionnez le graphique pour modifier ses données. Un agent peut préparer le même graphique éditable avec `document_chart` puis l’insérer avec ses droits d’écriture. [Guide Documents](../user/documents.md)

Pour conserver les résultats tabulaires d’un service MCP, ouvrez le document Texte en écriture à côté du Chat sur ordinateur. Filtrez le tableau si le Service le permet, puis insérez les lignes affichées. Elles entrent dans l’historique du document. [Tableaux MCP](../user/documents.md#mcp-tables)

### Cartes mentales

#### Édition des nœuds et des branches

- Créer une branche sœur ou enfant, naviguer entre les nœuds, plier ou déplier les descendants et
  modifier le titre ou la note sur place. La saisie d’une lettre ou d’un chiffre sur un nœud texte
  sélectionné ouvre l’édition et ajoute le caractère au titre. L’aide clavier regroupe les raccourcis.
- Ajouter une icône, un lien ou une case à cocher à un nœud. Cliquer sur la case ou appuyer sur
  **Espace** hors édition alterne son état, qui est enregistré. Une nouvelle branche sœur sous
  un nœud à case reçoit une case vide. Un nouvel enfant commence sans case. En cours de saisie,
  **Espace** ajoute un caractère.
- Passer un nœud en texte enrichi pour utiliser la mise en forme, les listes, les tableaux et les
  insertions de l’éditeur Texte directement dans le nœud. La barre d’outils suit la sélection.
  Les réglages de page et de marges appartiennent au document Texte.
- Sélectionner une plage avec **Maj+flèches** ou **Maj+clic**, ou ajouter et retirer des nœuds avec
  **Ctrl/Cmd+clic**. **Tout sélectionner** inclut les branches repliées. Les opérations par lot
  couvrent la coupe, la copie, le collage dans la même carte, la suppression et les cases à cocher.
- Réordonner les branches ou changer leur parent en les déposant avant, après ou dans un nœud.
  Le déplacement conserve les identifiants, l’ordre et les descendants des branches. La copie
  crée des branches distinctes avec leurs descendants. Les opérations s’annulent et se rétablissent.

#### Ressources et presse-papiers

- Déposer un document depuis la liste ou l’arborescence pour créer un enfant qui référence
  le document. Les fichiers locaux déposés et les images web admissibles deviennent des
  pièces jointes de la carte avant leur insertion. Un lien web déposé crée une référence.
- Hors édition, coller du texte crée un enfant par ligne, lignes vides comprises. Une URL seule
  sur sa ligne devient un lien. La commande d’insertion d’un lien crée un enfant. Dans un nœud
  en cours d’édition, le collage s’effectue à la position de saisie.
- Sélectionner une référence pour afficher ses actions contextuelles. Un clic simple conserve son
  aperçu monté et la sélection suit le changement de mode. **Ctrl/Cmd+clic** ou **Ouvrir** suit la
  référence. Les dimensions d’un lecteur redimensionnable sont enregistrées pour cette occurrence.

#### Recherche, affichage et échanges

- Rechercher et remplacer dans les titres, notes et contenus riches, même dans les branches
  repliées. Le résultat révèle son nœud et le remplacement global est annulable en une fois.
  La mise en forme et les destinations des liens sont conservées.
- Déplacer et zoomer la vue à la souris ou au toucher, ajuster à toute la carte et rétablir le zoom
  à 100 %. Le plein écran conserve la barre d’outils et les boutons de navigation du document.
  Le zoom, le repli et le plein écran relèvent de l’affichage.
- Enregistrer un thème (**Solaire**, **Océan**, **Forêt** ou **Monochrome**) et une couleur de fond
  personnalisée. Les thèmes suivent le mode clair ou sombre. Le fond personnalisé garde sa couleur.
- Importer et exporter FreeMind/Freeplane (`.mm`), OPML, XMind avec `content.json` et le format Galaris
  (`.mindmap`). Les échanges structurés avec les autres applications conservent les branches,
  titres, notes en texte et liens portables. Le format natif conserve aussi le contenu riche,
  les cases et l’apparence de la carte.
- Exporter le diagramme entier en PNG, l’imprimer en A4 paysage ou télécharger un ZIP avec
  le diagramme HTML et les pièces jointes. Le rendu graphique inclut les branches repliées.
  Le PDF reprend l’arborescence textuelle et peut être partagé depuis le menu du système sur mobile.

#### Actions de l’agent

L’agent peut choisir ce format pour un résultat durable qui se prête à une arborescence, ou
réutiliser une carte pertinente. Le service Partage de fichiers peut exposer ces outils dans le Chat ou
dans un travail, selon les droits et les fonctions autorisées.

- `file_create` crée une carte privée au format `mindmap` à partir de sa source JSON.
- `file_read` lit la carte ou une sélection. Utiliser `/nodes` pour les identifiants,
  un identifiant pour le nœud JSON et `<id>/body_html` pour le contenu riche.
- `file_write` remplace le nœud ou son HTML à la révision attendue.
- `file_edit` avec `/nodes` applique un lot atomique de 1 à 50 ajouts, modifications,
  déplacements ou suppressions. Supprimer une branche emporte ses descendants.

La lecture est active par défaut. La création et la modification sont Sur demande par défaut et
suivent la politique effective de la connexion. Le partage est explicite. Le Chat interne peut
transmettre l’URI et la révision de la carte ouverte. Pour désigner un nœud, l’utilisateur peut
donner son titre ou son chemin. L’agent demande une précision si plusieurs branches correspondent.

[Guide utilisateur](../user/documents.md) · [Contrat technique](../dev/document-formats.md) ·
[Tests du format et du MCP](../../../back/app/document/tests/test_mindmap.py) ·
[Tests de l’éditeur](../../../front/browser-tests/mindmap.spec.mjs) ·
[Garanties et parcours intégré](../dev/functional-tests.md)

### Support canonique des contenus rédigés

Les agents utilisent un **document Galaris** pour les rapports, articles, analyses, plans, notes
et brouillons destinés à être conservés, révisés ou partagés. Ils recherchent le document pertinent,
le créent ou l’enrichissent, puis réutilisent son URI `document://` au cours de la recherche, de la rédaction,
de la revue, des délégations et des conversations. Les sources et liens vers les autres documents
restent dans ce contenu commun ; les messages servent à discuter et transmettre sa référence.
Pour une correction, l’agent relit les passages concernés et y intègre les changements avec
`file_edit`, en préservant faits utiles, sources, réserves et contributions. Il ajoute du contenu
distinct avec `file_append` et conserve la chronologie lorsqu’elle sert un journal ou un compte rendu.
Les versions antérieures restent dans l’historique ; l’état opérationnel appartient aux travaux ou Goals.

La création agentique utilise par exemple
`file_create(path="document://", name="Rapport", content="<p>Contenu HTML.</p>")`.
Le document est privé au départ : l’agent identifie le destinataire avec `document_sharing`, puis
accorde lecture ou édition avec `document_share` avant le passage de relais. Envoyer l’URI ou
demander l’ouverture avec `document_show` n’accorde aucun droit.

Une réponse courte reste dans le chat ; un fait durable concis peut devenir une mémoire.
Un travail ne nécessite pas à elle seule un document : exécuter une action, répondre à une question
ou mettre à jour une ressource métier n’impose pas de créer un compte rendu documentaire.
Les fichiers Markdown/HTML restent adaptés à un format explicitement demandé ou à du code à
livrer séparément. Une page interactive peut être créée directement comme document HTML Galaris.
Les artefacts techniques produits par les outils — transcription, résumé
technique, fichier binaire — conservent leur contrat ; leur synthèse rédigée privilégie un document.
Une panne temporaire n’autorise pas à remplacer silencieusement ce document par un fichier
concurrent. Cette politique ne convertit pas les anciens fichiers et ne modifie pas leurs droits.

### Bibliothèque documentaire

- Choisir Texte, Données ou Carte mentale, nommer le document et choisir son propriétaire humain ou agent dans le
  périmètre autorisé ; les contrats maintiennent un agent éditeur lorsque nécessaire.
- Rechercher dans les titres et contenus, filtrer les documents accessibles et parcourir les
  dossiers/sous-dossiers.
- Retrouver les Textes, Données et Cartes mentales dans **Connaissances → Documents** ; filtrer par type
  avant pagination, en conservant les autres critères de recherche.
- Déplacer un document dans un dossier et changer son propriétaire selon les règles d’accès.
- Retrouver les documents liés à une conversation ou à un Goal ; les documents métier protégés
  conservent leurs restrictions.
- Voir le propriétaire, le partage, la révision et les collaborateurs.
- Choisir des mots-clés existants ou en ajouter depuis les champs d’édition communs aux souvenirs
  et documents ; le contenu constitue la source des extraits et de la recherche.
- Copier une URI `document://<uuid>` pour qu’un agent ou un outil retrouve le même objet.
- Supprimer un document depuis l’éditeur ou la bibliothèque après confirmation, avec les droits
  requis sur son propriétaire humain ou agent. Les documents partagés par un autre propriétaire,
  protégés ou gérés par une source métier conservent leurs restrictions.

La bibliothèque rassemble l’union des accès humains et des agents administrés, sans afficher
plusieurs copies d’un document partagé entre agents. Le propriétaire affiché est celui du
document, et non un lecteur qui le rend accessible. La modification du propriétaire suit ses
droits propres ; le classement personnel ne nécessite qu’un accès en lecture.

Pour un document Texte, la suppression efface contenu, versions et index et retire ses références de fichiers.
Les octets restent protégés s’ils sont encore retenus par une autre ressource ou un propriétaire.
Dans le chat,
les références historiques conservent une carte portant le dernier titre et « Document supprimé »,
sans aperçu du contenu ni action d’ouverture ou de téléchargement. Cette carte ne rétablit aucun
accès à la ressource ; les anciennes suppressions sans titre conservé utilisent un libellé générique.

La bibliothèque partage l’espace de rédaction et la conversation contextuelle décrits dans
[le Chat](#chat) : l’utilisateur ouvre le panneau à sa demande, choisit un fil existant ou
en crée un, et peut envoyer un passage sélectionné après sauvegarde du document. La dernière
conversation reste propre au document et au compte ; aucun fil n’est chargé avant son ouverture.

### Dossiers personnels, navigation et ordre

La racine de l’arbre contient seulement les documents qui y sont placés explicitement.
La création générale laisse le document non classé ; **Créer un document à la racine** ou un
glisser-déposer vers celle-ci crée un placement personnel conservé après rechargement.
Déposer dans la liste des non-classés retire ce placement, sans toucher aux autres utilisateurs.

Chaque utilisateur possède son arbre de dossiers et sous-dossiers, séparé des Topics globaux.
Un document peut avoir plusieurs rattachements personnels dans le contrat ; le glisser-déposer
remplace atomiquement ceux de l’utilisateur par le dossier cible, sans toucher aux autres personnes.
Le champ de compatibilité `document_path` reste disponible pour ses producteurs ; le rangement
humain utilise exclusivement les dossiers personnels. Un document sans rattachement est non
classé. Le suivi d'un Goal suit ce même classement libre, sans rangement automatique.

- Créer un dossier racine, un sous-dossier ou un dossier frère depuis les actions de classement,
  puis renommer directement son nom sélectionné. L’annulation du renommage conserve le dossier
  créé et son nom initial ;
  un échec de création n’ajoute aucun dossier fictif.
- Un clic simple sur le dossier, y compris son icône, ouvre ou ferme sa branche. Le bouton
  Modifier donne accès au nom et à l’icône ; F2 permet aussi de renommer au clavier.
  Entrée ou perte du focus enregistre le nom, Échap annule le renommage.
- Déplacer un dossier dans un autre, sans cycle possible. Le serveur refuse une destination
  étrangère ou un ancrage devenu périmé avant toute mutation.
- Déposer au centre d’un dossier pour ranger, ou avant/après une ligne pour ordonner. Les
  sous-dossiers précèdent les documents ; chaque catégorie conserve son ordre personnel.
- Trier les enfants directs de A à Z ou de Z à A, sans tenir compte de la casse ni des accents.
  Le tri enregistre l’ordre courant ; les créations suivantes ne sont pas automatiquement triées.
- Déplier ou replier toute une branche et ses sous-dossiers. Les actions sont accessibles au
  clavier et restent visibles sur mobile ou sur un appareil sans survol.
- Revenir à la liste sans classement pour retirer ses rattachements. Réordonner la liste
  conserve le classement et réactive le tri manuel, sans perdre les lignes hors filtre ou page.
- Supprimer immédiatement un dossier vide. Pour une branche contenant dossiers ou documents,
  un bilan précède la confirmation ; la suppression confirmée recalcule son contenu et retire
  le classement personnel des documents concernés afin qu’ils redeviennent non classés.
  Les documents, leurs droits et les dossiers des autres utilisateurs restent intacts.

L’arbre est au-dessus de la liste filtrable, avec un séparateur redimensionnable à la souris
ou au clavier dont la hauteur est mémorisée par utilisateur. Une branche charge à l’ouverture
tous ses documents directs par lots serveur de 500, sans pagination visible ; les sous-dossiers
chargent leurs propres documents. L’arbre conserve son ordre indépendamment des filtres de liste.
Il affiche titres et icônes ; la liste conserve auteur et dates, avec compte et pagination au pied.
Les changements de contenu et de classement actualisent les branches concernées, en préservant
les documents déjà affichés et la pagination pendant le chargement. Les branches valides peuvent
être rouvertes depuis leur cache ; un changement de droits retire les données devenues inaccessibles.

Le filtre **Non classés**, activé par défaut, affiche les documents sans dossier de l’utilisateur
courant. Le désactiver montre tous les documents accessibles. Recherche, propriétaire réel,
classement, branche et bornes de création/modification s’appliquent avant pagination et comptage.
Les dates saisies sont interprétées dans le fuseau local ; une date de fin inclut la journée
entière. Une date de modification absente utilise la création. La liste propose 10, 20, 50, 100
ou 500 documents, avec 50 par défaut. Réinitialiser les filtres ou changer d’utilisateur réactive
Non classés.

Les erreurs de chargement sont explicites et réessayables ; les réponses d’une branche fermée
ou d’une ancienne session sont ignorées. Ouvrir un lien vers un document hors page n’ajoute pas
une fausse ligne aux résultats courants. La révocation d’accès masque le document et interdit
toute nouvelle mutation de classement, même si son ancienne association existe encore.

### Sous-documents et gestion en masse

La hiérarchie personnelle peut imbriquer des documents sur plusieurs niveaux, par création
d’un **sous-document** ou glisser-déposer. Elle préserve le contenu et les partages directs ;
les droits hérités des dossiers et documents parents suivent le classement courant. Un enfant
peut être sorti vers un dossier ou les non-classés ; supprimer le parent ou perdre son accès
conserve les enfants encore lisibles parmi les non-classés. Les cycles sont refusés.

**Afficher le dossier en liste** propose titres, miniatures, propriétaires et mots-clés, avec
inclusion facultative des sous-dossiers et sous-documents. Une liste analogue présente les
non-classés. La sélection, limitée à la page courante, permet suppression confirmée, changement
de propriétaire, ajout/retrait de mots-clés et ajout/modification/retrait de partages. Chaque
opération préserve les autres mots-clés et grants ; retirer un grant direct ne retire pas les
droits d’équipe ou publics. Les conflits n’écrasent pas les données récentes. Un bilan conserve
les échecs encore accessibles sélectionnés pour réessayer, sans répéter les réussites.

Les raccourcis de bibliothèque permettent de renommer (F2), créer un document ou sous-document
(F3), ouvrir (F4), créer un sous-dossier ou sous-document (F7) et demander une suppression (Suppr).
Ils ciblent la ligne survolée ou au focus, sont suspendus pendant la saisie et respectent les droits.
Les menus contextuels sont accessibles au clic droit, au bouton d’actions et au clavier.

Dans l’arbre et la liste de bibliothèque, Ctrl/Cmd+clic ajoute ou retire un document sans
l’ouvrir ; Maj+clic sélectionne un intervalle visible et Ctrl/Cmd+Maj+clic l’ajoute à la sélection.
Un glisser-déposer depuis un document sélectionné déplace le groupe dans son ordre, vers un
dossier, un document parent ou la racine ; avant/après une ligne, il conserve cette position.
Un enfant sélectionné avec son parent suit ce dernier sans être détaché. Le classement des
autres personnes ne change pas ; les droits hérités suivent la destination. Les échecs restent
sélectionnés pour réessayer. Recherche, filtre ou changement de page effacent la sélection.

Sources : [bibliothèque et actions groupées](../user/navigation.md),
[interactions de gestion en masse](../../../front/browser-tests/document-bulk.spec.mjs).

### Partager et citer un répertoire

Le **Partage automatique du répertoire** accorde lecture ou édition à des utilisateurs, agents,
groupes ou utilisateurs authentifiés. Il se propage aux sous-répertoires, documents et sous-documents,
y compris futurs, uniquement pour les documents que le propriétaire du classement peut repartager.
Les contributions des différents classements se cumulent avec les droits propres ; le plus permissif
gagne. Déplacer un document, supprimer un répertoire ou révoquer son partage retire seulement
cette contribution. Les mises à jour réappliquent ces règles de manière idempotente.

Chaque dossier possède une page `/documents/folders/<uuid>` et une URI stable
`document://folders/<uuid>/`, copiables et utilisables dans Chat ou un document comme référence
vivante. La page recherche et pagine les documents accessibles de la branche. Les agents découvrent
les dossiers par `file_list`, puis lisent leur arbre JSON avec `file_read`, par pages de 200 éléments
maximum et `next_offset`. L’accès à un document rend ses dossiers et ancêtres découvrables, sans
ouvrir ses voisins. Chaque lecture revérifie les droits ; joindre le dossier ne partage rien.

Sources : [partage des répertoires](../user/documents.md),
[garanties de portée, pagination et révocation](../../../back/app/document/tests/test_folder_resources.py).

### Importer ou copier un document

**Nouveau document depuis…** sélectionne un fichier accessible : JSON devient Données ; HTML,
Markdown et texte brut UTF-8 deviennent Texte. Les PDF et documents bureautiques convertibles
deviennent du texte éditable avec images et médias publiés comme assets du nouveau document ;
l’original est conservé en pièce jointe. Un téléversement non convertible peut être conservé
comme pièce jointe d’un document Texte. Les formats natifs enregistrés suivent leur codec.
L’import applique le quota de ressources configuré, sans plafond propre de 2 Mo. Un contenu
invalide, une conversion échouée ou un refus d’accès empêche la publication ; les médias non
publiés sont nettoyés. Le résultat est indépendant de la source : les imports textuels directs
ne conservent ni lien ni pièce jointe vers celle-ci.

Le même sélecteur peut copier un document Texte ou Données, y compris personnel. Le type et le
contenu sont conservés ; les images et pièces jointes d’un Texte reçoivent de nouvelles identités.
L’historique et les partages d’origine ne sont pas repris. Le titre, le propriétaire et le classement
du nouveau document sont choisis lors de la création.

Source : [garanties d’import et de copie](../../../back/app/document/tests/test_file_import.py).

### Résumé courant

**Voir le résumé** recharge le résumé partagé du document Texte ou Données, sans afficher les
mots-clés. Un éditeur peut le modifier et l’enregistrer ; **Revenir au document** sauvegarde aussi
le brouillon. Une erreur ou un conflit conserve la saisie. **Régénérer le résumé** demande confirmation
et remplace le résumé manuel ou automatique depuis le contenu enregistré, avec le modèle Dream,
même pour un document court. Contenu, versions et mots-clés restent conservés.

Au repos, Dream peut produire une description de la nature et de l’utilité du document au-delà
de **1 000 caractères utiles**, puis actualiser un résumé automatique après **au moins 100 caractères
modifiés cumulés**. L'historique regroupe les sauvegardes après cinq minutes sans changement du
contenu et Dream attend cette stabilisation. La seule mise en forme HTML ne compte pas ; les résumés manuels sont préservés.
Les seuils sont configurables pour Texte et Données. Résumés et mots-clés sont des métadonnées
courantes sans historique propre ; restaurer le contenu ne les remplace pas.

Source : [résumé courant et mots-clés](../user/documents.md).

### Personnaliser les icônes

Pendant l’édition du dossier, un clic sur son icône ouvre une palette avec recherche et collections :
le choix enregistre ensemble le nom saisi et l’icône. La palette propose des émojis Unicode dans la
langue active, dossiers Solaire ouverts ou fermés dans les 11 couleurs, polices Material Design
Icons et Font Awesome Free, ou images privées téléversées. Les catalogues sont chargés à la demande.
SVG, PNG, JPEG, GIF, WebP, AVIF, BMP et ICO sont pris en charge ; les autres formats reconnus,
comme TIFF, sont convertis en PNG. Les icônes n’ont pas de limite de taille de fichier propre.
Les SVG sont validés sans scripts, contenu externe ou feuilles de style et affichés comme images.

Les documents Texte et Données possèdent leur propre icône par utilisateur, avec émojis, icônes de police et images,
mais sans les pictogrammes réservés aux dossiers. Le choix se répercute dans bibliothèque,
éditeur, chat et aperçus, travaux, sujets et détails mémoire. Un lecteur peut personnaliser son
affichage sans modifier contenu, révision, dates ou droits. Le choix survit aux déplacements
et suppressions de dossiers ; le rétablissement de l’icône par défaut reste possible.

Une sauvegarde échouée conserve le choix confirmé et peut être réessayée. Les caches sont vidés
au changement de session ; une ancienne réponse ne remplace pas une icône nouvellement enregistrée.
Voir le [contrat de classement personnel](../../../project/decisions/0099-personal-document-classification.md).

### Édition riche

Les outils contextuels flottants suivent le texte ou l’objet sélectionné : lien, image,
tableau, formule ou carte de ressource. Ils proposent les actions applicables sans remplacer
le menu natif du navigateur, utilisable pour copier, coller et sélectionner sur mobile.

L’éditeur complet permet des équations **en ligne ou en bloc** avec MathLive : saisie visuelle,
clavier de symboles et source LaTeX synchronisée. Double-clic ou Entrée rouvre une formule ; le
menu contextuel propose modification, copie, suppression et insertion avant/après. L’annulation
préserve le contenu précédent et les formules restent rendues en lecture, impression et exports.
L’éditeur et les polices sont hébergés localement. Les champs `rich-text` utilisent une barre
simplifiée ; plein écran, pièces jointes et insertion d’équations restent dans l’éditeur complet.

Les documents HTML utilisent **Tiptap**, sans badge d’éditeur, et stockent un HTML sémantique encadré par un profil. Les
champs plus courts — mémoire, personnalité, fiche de poste, objectif de travail, description de
Goal et résumé — emploient un profil riche plus restreint. Le suivi documentaire d'un Goal
conserve l'éditeur complet des documents Texte.

L’éditeur permet :

- titres, paragraphes, styles de texte, taille, gras, italique, soulignement et surlignage ;
- barré, exposant, indice, retrait, caractères insécables et effacement du formatage direct ;
- listes, alignement, citations, blocs de code et liens ;
- tableaux, styles adaptés au thème, lignes/colonnes, en-têtes, fusion/séparation de cellules et largeurs ajustables ;
- recherche/remplacement, annulation/rétablissement et plein écran ; Source reste réservé aux champs `rich-text` hors documents ;
- encadrés Information, Attention, Question, Erreur, Stop, Interdit et À examiner ;
- recherche et insertion de **liens Galaris** vers des contenus accessibles ;
- affichage en page ou pleine largeur pour les documents, sans modifier le contenu enregistré.

Un lien interne ne partage jamais sa cible. Le libellé appartient au document et la référence
stable permet de conserver le lien si la cible est renommée.

Le mode page s’adapte à la largeur disponible, y compris en lecture seule et plein écran, en
préservant le contenu et la préférence manuelle. Sur mobile, les actions disponibles d’édition,
formatage, voix, liens, fichiers et partage restent accessibles en icônes compactes. **Autres outils**
regroupe les commandes supplémentaires, notamment recherche/remplacement et plein écran.
La barre principale et les menus contextuels partagent les icônes GNOME lorsqu’une icône adaptée existe.
Une variation de largeur conserve la saisie et la dictée. Les barres fixes suivent le
redimensionnement de leur panneau ; les dialogues et leur fond passent au-dessus des barres d’outils.

### Données : des documents JSON

Un Dataset possède son propre titre, son propriétaire, ses partages et son historique.
Il utilise une URI `data://` dans **Connaissances → Documents** et reste indépendant
des Documents HTML qui le consultent. Plusieurs documents peuvent donc partager
le même jeu de données sans dupliquer leurs réponses ou leurs paramètres.

Son contenu est du **JSON UTF-8 validé**. Il peut être un tableau, un objet ou une autre valeur JSON ;
une collection à alimenter par ajouts successifs utilise un tableau racine, généralement `[]`.
L’éditeur JSON conserve un brouillon incorrect sans remplacer les données enregistrées.
Les conflits de révision, la consultation des anciennes versions et la restauration conservent
les contrôles de droits et de version communs aux Documents.

Les agents créent par exemple un Dataset avec
`file_create(path="data://", name="Réponses", content="[]")`.
Ils utilisent ensuite les opérations de fichiers existantes pour lire ou modifier son contenu,
avec la révision attendue. La lecture pagine en caractères et l’édition porte sur les lignes JSON
réelles, sans conversion en HTML. Une copie JSON vers `data://` crée un Dataset ; une cible
existante valide le contenu reçu. Le choix `document_format="data"` sur
`document://` renvoie aussi `data://`. Seuls les anciens alias documentaires
vérifiés restent valides : remplacer le schéma d’une URI ne crée pas un alias.

Pour des données structurées réutilisées entre documents, calculs ou travaux, les agents peuvent
rechercher un Dataset pertinent avant d’en créer un et réutiliser son URI. Ils relisent les données
courantes et conservent unités, dates, sources et incertitudes. Cette politique reste un choix
adapté au besoin : une réponse autonome ou un fait isolé n’impose pas un Dataset. Une référence
ne rafraîchit pas automatiquement les textes existants ; les registres métier restent leur source
d’autorité et les droits de la conversation ou du travail continuent de s’appliquer.

`dataset_query` interroge une URI `data://` autorisée avec des pointeurs JSON : filtres combinés,
projection, tri, pagination et agrégats sur les lignes correspondantes, sans recopier le JSON complet.
La révision attendue protège les lectures successives. Les résultats distinguent valeurs absentes,
nulles et types incompatibles ; les agrégats numériques utilisent des chaînes décimales. Les unités,
dates et conversions ne sont pas déduites. La recherche JSON native propose aussi des passages
sémantiques lorsque le modèle vectoriel et l’index Dream sont disponibles, en signalant la couverture.

### Parcourir, transférer et supprimer un Dataset

Chaque utilisateur dispose des dossiers et sous-dossiers communs aux Documents, avec nom,
icône, ordre manuel et tri alphabétique. Le classement accepte les ressources déjà lisibles
sans modifier JSON, révisions, propriétaire, partage ou classement des autres comptes.
Les filtres combinent recherche, mots-clés, propriétaire humain ou agent, dates et éléments
non classés. La suppression confirmée d’une branche retire son classement et remet ses
Datasets dans les non classés, sans supprimer leurs données ; les cycles de dossiers sont refusés.

La bibliothèque Documents filtre par type Données et propriétaire, recherche et pagine les ressources
accessibles. La bibliothèque, le Chat et les cartes ouvrent le même éditeur documentaire,
avec JSON complet, historique, partage et propriétaire. Les anciens liens `/dataset/:id`
redirigent vers `/documents`. Fermer retrouve recherche et page ; un
brouillon non enregistré exige confirmation. L’indentation d’affichage ne modifie pas les valeurs.
Les lectures agentiques donnent révision, coordonnées de lignes et indicateurs de lignes coupées,
en conservant les offsets de pagination en caractères pour permettre une édition partielle sûre.

Le propriétaire ou administrateur habilité peut transférer le Dataset à lui-même, à un agent géré
ou, avec l’administration Dataset, à un autre utilisateur actif. Le transfert conserve brouillon,
historique et ancien propriétaire en écriture. Lecture seule et conflits empêchent la mutation.
**Utilisations** recense, sous droits et par catégorie, documents, processus/runs et traces d’outils
agents citant l’URI ; les références construites dynamiquement ou purgées peuvent manquer.
Une trace ne prouve pas un accès réussi. La suppression confirmée retire l’accès courant et conserve
l’historique ; elle ne supprime pas les données des runs Process, stockées dans leur propre domaine.

Un Document peut citer ou joindre une **référence vivante** vers un Dataset sans copier son JSON.
Le manifeste et File Sharing conservent `data://` ; ajout et retrait contrôlent les droits du
Document, et l’ajout exige la lecture du Dataset. Retirer le lien laisse les données intactes.
Les Données figurent dans la bibliothèque Documents et sa recherche. Leur interrogation JSON
native reste distincte du rappel Memory général ; aucun index Memory concurrent n'est créé.
Les anciens liens documentaires vérifiés ouvrent le document Données avec ses droits actuels.

Sources : [parcours Dataset](../user/datasets.md), [contrats et alias](../dev/datasets.md),
[propriété](../../../back/app/dataset/tests/test_ownership.py),
[classement personnel](../../../back/app/dataset/tests/test_library.py),
[utilisations et partage](../../../back/app/dataset/tests/test_management.py).

`app.document.data` fournit aussi le **codec de valeurs typées** commun : types primitifs, références Agent,
User, File, Document, Dataset et conteneurs récursifs, avec validation des entiers exacts, nulls,
doublons et limites. Le JSON libre d’un Dataset n’impose pas cette enveloppe ; le profil Process
v2 conserve sa liste historique de types, qui n’admet pas les références typées Dataset.

### Formulaires, simulateurs et applications dans la page

Les agents peuvent écrire **du HTML, du CSS et du JavaScript directement dans un document** :
champs de saisie, boutons, formulaires, calculs, résultats et visualisations. Un simulateur de crédit,
un questionnaire ou un tableau de suivi peuvent ainsi être produits dans la page qui les explique.
Les rendus peuvent utiliser canvas, SVG ou une scène 3D compatible avec le navigateur et les
contraintes d’isolation ; les bibliothèques et ressources nécessaires doivent être embarquées.
Ces possibilités sont facultatives : un document de texte conserve son fonctionnement habituel.

Le contenu enregistré s’affiche et son code s’exécute à l’ouverture dans un contexte isolé.
**La barre d’outils reste présente et le texte HTML reste éditable.** Les zones pilotées par
JavaScript sont utilisables sans devoir être entièrement modifiables au WYSIWYG ; leur code
reste conservé dans le HTML enregistré, sans vue **Source** dans l’éditeur de documents.
Aucun mode de lancement ou d’édition supplémentaire n’est nécessaire. Modifier le contenu arrête l’exécution concernée ; le rendu
reprend après une sauvegarde valide. Les anciens blocs applicatifs restent compatibles.

Les pages conservent une taille et un rôle compréhensibles. Une application plus étendue peut
s’organiser en plusieurs documents reliés entre eux et travaillant sur des Datasets communs :
page de saisie, page de simulation et page de consultation, par exemple. Il s’agit de pages qui
partagent des ressources ; aucun système général de synchronisation instantanée entre applications
n’est annoncé.

### Relier une application à ses Datasets

Le document déclare ses Datasets avec les attributs HTML `data-dataset`, `data-dataset-alias` et
`data-dataset-access`. Le code utilise un petit SDK, `galaris.datasets`, pour :

- **lire** le JSON courant et sa révision ;
- **ajouter** une valeur à un tableau JSON racine, par exemple une réponse à un formulaire ;
- **remplacer** le contenu JSON lorsque l’accès en écriture est accordé.

Chaque mutation fournit la révision attendue et alimente l’historique du Dataset. Si les données
ont changé entre lecture et écriture, l’opération est refusée : le formulaire peut conserver la
saisie, relire les données et proposer une nouvelle soumission. Une écriture n’est pas relancée
automatiquement. Jusqu’à dix liaisons Dataset sont déclarables par application.

Partager la page et partager ses données sont deux opérations distinctes. Un document consultable
en lecture peut contenir un formulaire alimentant un Dataset sur lequel son lecteur a un droit
d’écriture. Une URI ou une déclaration dans le HTML n’accorde aucun accès.

### Autorisations applicatives et protections

Le code utilise les **droits actuels du lecteur**, jamais ceux de l’agent auteur. Ces droits sont
complétés par un accord personnel côté serveur. L’icône et la modale de permissions ont été
retirées ; ces accords ne se gèrent plus depuis l’interface du document. Par défaut, l’accès
aux Datasets est refusé, y compris dans les documents existants. Les accords existants restent applicables.

Cet accord est conservé côté serveur, séparément du HTML, et concerne la **version précise du
contenu**. Une modification ou une restauration nécessite un nouvel accord ; un changement de
titre seul n’impose pas de renouvellement. L’accord ne se transmet ni à un autre lecteur ni à un autre
document, et le code généré ou les outils MCP ne peuvent pas se l’accorder. Sans accord, la page
reste affichée ; ses opérations sur les Datasets sont refusées. La révocation bloque les prochains
appels, sans annuler les écritures déjà enregistrées ni retirer des données déjà lues.

Le serveur vérifie aussi les droits de la page et du Dataset à chaque opération. L’accès
**lecture et écriture** autorise à la fois l’ajout et le remplacement complet, éventuellement dès
l’ouverture. Il faut donc examiner les sources et destinations autorisées ensemble : une application
ayant les deux accords peut transférer des données d’un Dataset vers un autre.

L’exécution est isolée du reste de Galaris : accès direct au DOM parent, aux cookies et au stockage
de l’application empêché, aucun jeton de session transmis, chargements réseau ordinaires et
soumissions natives de formulaires bloqués. Les constructeurs WebRTC sont désactivés dans ce
contexte ; les URL Blob exécutables sont refusées et seules certaines images, pistes audio et vidéos
passives peuvent utiliser ce mécanisme. Les aperçus génériques et l’historique n’exécutent pas le code.

Les écritures applicatives sont bornées côté serveur : JSON avec nombres finis, profondeur maximale
de 32, au plus 20 000 nœuds et 2 000 000 octets UTF-8 après sérialisation. Il s’agit d’une validation
structurelle, pas d’un schéma métier imposant les champs d’un formulaire. Chaque couple
utilisateur–Dataset partage un quota de **30 écritures et 4 000 000 octets résultants par fenêtre de
60 secondes**, entre tous ses documents, onglets et workers. Un rechargement ou un nouvel accord ne
réinitialise pas ce quota. Le code JavaScript peut encore consommer excessivement le CPU ou la
mémoire du navigateur ; ces protections ne constituent pas une garantie universelle contre tout
code malveillant.

### Fichiers, images et cartes

- Ajouter plusieurs pièces jointes par sélection, dépôt ou collage, avec progression et annulation.
- Insérer une pièce jointe au curseur, la retirer du corps sans nécessairement supprimer le fichier,
  ou gérer tous les fichiers dans la zone **Pièces jointes** sous le contenu, même lorsqu’ils sont
  déjà référencés par une image ou un lien dans le document.
  Cette zone permet l’ajout, le dépôt, l’aperçu, le téléchargement, l’insertion et la suppression ;
  l’insertion est proposée uniquement pour les fichiers absents du corps.
- Afficher les images dans le document avec légende, texte alternatif, redimensionnement
  proportionnel, habillage et déplacement.
- Lire les PDF, vidéos et sons insérés ; ouvrir les autres formats dans leur visionneuse.
- Transformer volontairement un lien web en carte avec titre, description et miniature, puis revenir
  au lien. YouTube peut présenter son lecteur dans le document.
- Coller du HTML ou du Markdown comme contenu directement éditable, avec import des images
  admissibles en pièces jointes du document.
- Joindre une page HTML interactive ou une scène 3D et l’ouvrir séparément, ou créer une application
  directement dans le corps du document HTML lorsque ce format convient au résultat.

Les images intégrées sont réservées aux documents ordinaires. Les mémoires, profils et contenus
Travail/Goal ne les acceptent pas ; le document de suivi garde cette restriction même dans la
bibliothèque. Une image distante n’est pas conservée comme dépendance éditoriale : le collage peut importer une
image HTTPS publique admissible dans les pièces jointes. Les SVG restent exclus des images
éditoriales intégrées. Les aperçus automatiques de liens exigent les URL publiques prises en charge.

Les images documentaires peuvent s’ouvrir en plein écran, sans barre de titre additionnelle.
Les pièces jointes Markdown ont un lecteur rendu ; code, JSON et texte utilisent une vue source
en lecture seule avec copie et téléchargement de l’original. Les HTML conservent leur aperçu
isolé et ne sont pas injectés comme code dans l’éditeur. Une erreur de lecture peut être réessayée ;
une réponse tardive d’un autre fichier est écartée.

### Liens métier, cartes et navigation documentaire

Le sélecteur **Objets Galaris** et **Copier la référence** fournissent une URI stable et un titre.
Les références couvrent notamment agents, documents, dossiers, contacts, travaux, Goals, sujets,
discussions, échanges texte, appels et tours vocaux, agenda, processus et exécutions.
Dans les documents Texte et les nœuds enrichis des cartes mentales, la barre contextuelle propose
les modes que la ressource sélectionnée prend en charge. Chaque occurrence conserve son propre mode.

- **Lien** affiche le titre et l’icône disponible. Les pages Web ordinaires s’insèrent par défaut
  en lien. Pour une page Web, le mode Carte dépend du service d’aperçu.
- **Carte** affiche un aperçu compact. Les cartes d’agent montrent l’avatar, le nom et le poste.
  Les agents, travaux, objectifs, discussions et documents Données proposent Lien et Carte.
  Pour les agents, les documents Texte et les processus, le sélecteur privilégie le lien dans un
  document Texte et la carte dans une carte mentale.
- **Intégré** affiche le lecteur dans le document hôte. Il est proposé pour les documents Texte et
  Carte mentale, les processus et leurs exécutions, ainsi que les images, médias et PDF pris en
  charge. Les images compatibles s’insèrent par défaut en Intégré. Les lecteurs de documents et
  de processus redimensionnables conservent leurs dimensions par occurrence et défilent lorsque
  leur contenu déborde.

La bordure et l’ombre dépendent du mode et du document hôte. En carte mentale, le nœud fournit
la bordure des cartes et des documents ou processus intégrés seuls. Les images s’affichent sans
bordure. Un même objet peut apparaître dans plusieurs nœuds avec des modes et tailles différents.
Les droits sur la cible sont vérifiés séparément. Une intégration récursive ou trop profonde
affiche un lien de repli.

Un lien documentaire s’ouvre dans son contexte courant : bibliothèque, panneau du Chat ou modale.
Chaque contexte possède son historique précédent/suivant ; **Ouvrir dans une modale** garde aussi
le document courant disponible. Les changements sont sauvegardés avant navigation ; un échec
conserve le brouillon ouvert. Glisser un document depuis la bibliothèque insère sa référence sans
le déplacer. Coller `document://`, `data://` ou une URL interne reconnue retrouve le titre autorisé.

L’édition expose menus contextuels pour texte, listes, liens, cartes, images,
tableaux, code et applications. Copier/couper/coller conserve la mise en forme selon le navigateur ;
insertion de paragraphes avant/après les blocs, styles, liens, légendes et suppression restent
propres à la sélection. Échap, clic extérieur et clavier ferment ou parcourent les menus.
Les blocs de code proposent langage, indentation, copie et numéros de ligne, activés par défaut
pour les nouveaux blocs. Les tableaux possèdent des galeries de styles adaptés au thème.
Les raccourcis de type Writer, l’aide clavier et les transformations de préfixes (`#`, listes,
citations) complètent les barres. Les menus d’édition sont absents en lecture seule. Dans un document
Texte ou une carte mentale en édition, **Ctrl/Cmd+clic** sur une référence documentaire ouvre sa
cible. Le clic simple sélectionne la référence.
L’aperçu d’une application est une copie statique de son rendu, sans réexécution des scripts.

Sources : [contenus riches](../user/rich-content.md), [références métier](../user/navigation.md),
[modes par type de ressource](../dev/document-references.md), [processus cités](../user/internal-processes.md).

### Importer par collage

Le collage d’un fragment ou d’une page HTML produit du contenu ordinaire que l’on peut modifier,
sauvegarder et rouvrir : titres, listes, tableaux, liens, code et styles éditoriaux pris en charge.
Les couleurs, fonds, polices et mises en forme compatibles sont conservés ; les scripts, contenus
actifs et chargements externes ne sont pas repris. Le collage n’importe donc pas une application
interactive comme une application exécutable ; un fichier HTML joint conserve son parcours distinct.

Le Markdown reconnu est converti en HTML éditable dans les documents et les champs riches :
titres, emphase, citations, listes, tableaux, liens et blocs de code. Les cases de travaux deviennent
des symboles cochés ou non cochés. Un HTML déjà mis en forme garde la priorité ; le texte ordinaire
n’est pas réinterprété. Dans le code en ligne, les blocs de code et le mode Source, le collage
reste littéral.

Les images PNG, JPEG, WebP et GIF peuvent être importées depuis une URL HTTPS publique admissible
ou des données embarquées. Elles deviennent des pièces jointes appartenant au document, soumises
à ses droits et quotas, et restent disponibles après réouverture. Les accès privés/locaux et les
formats non admis sont refusés ; une image inaccessible laisse son texte alternatif ou un libellé,
avec avertissement, sans perdre le texte du collage. Une même source est réutilisée pendant l’import.
Les limites comprennent 50 sources d’images distinctes, 10 Mo par image, 20 millions de caractères
avant extraction des images, puis 2 millions de caractères de balisage et 20 000 éléments HTML.

Le téléchargement affiche une opération annulable et préserve ce que l’utilisateur saisit pendant
l’attente. Le contenu inséré forme une seule étape d’annulation. Annuler, changer de document ou
passer en lecture seule écarte une réponse tardive ; aucun contenu préparé ne remplace alors le
nouveau document. La création d’un document ne lui attribue plus automatiquement les mots-clés
« document » et « working » : ils sont choisis explicitement.

Sources : [conversion HTML](../../../front/core/util/pasteDocumentHtml.ts),
[conversion Markdown](../../../front/core/util/pasteMarkdown.ts),
[parcours de collage](../../../front/browser-tests/markdown-paste.spec.mjs),
[images et persistance](../../../front/browser-tests/document-resources.spec.mjs),
[droits d’import](../../../back/app/document/tests/test_document_resources.py).

### Une miniature courante par document

Les cartes des documents HTML utilisent la première page imprimée entière, avec les styles et
images du snapshot documentaire. Un seul fichier **WebP sans perte**, d’au plus **320 × 320 pixels**
et aux proportions préservées, représente le document courant. Une nouvelle capture remplace
la précédente, sans historique de miniatures ni nouvelle révision documentaire. Une édition
invalide le pointeur et renouvelle les aperçus visibles. Les droits sont revérifiés à la lecture,
y compris pour un accès humain direct. Les aperçus hors écran attendent leur proximité avec la
zone visible et les réponses anciennes sont ignorées. Une indisponibilité de miniature ne bloque
pas l’ouverture du document. Les cartes restent concises, sans réintroduire un résumé indépendant.
Une capture terminée après une modification ne peut pas publier un aperçu ancien.
Voir la [décision 0163](../../../project/decisions/0163-single-document-thumbnail.md).

### Sauvegarde, versions et collaboration

Un document se sauvegarde automatiquement et conserve un brouillon dans l’onglet. En cas de
modifications concurrentes, la révision attendue détecte le conflit et préserve le brouillon pour
un choix explicite. Il s’agit d’une collaboration par sauvegardes et contrôle de versions ; une
fusion de frappes en temps réel n’est pas annoncée.

L’historique permet de consulter les versions, comparer leurs différences et restaurer un contenu.
La restauration crée une nouvelle révision et utilise les droits actuels ; elle ne restaure pas
les anciens partages. Les pièces jointes historiques restent liées aux versions selon leur
conservation. Les changements de métadonnées/partage ont leur propre contrôle de concurrence.

Après un conflit de version du partage, le formulaire peut recharger sa version de référence
et réessayer sans perdre les choix en cours ; les droits actuels restent revérifiés.

Un brouillon JSON invalide ne remplace jamais le contenu enregistré. Lors d’un retour navigateur
depuis le dialogue documentaire, la confirmation propose de rester et corriger, ou d’abandonner
explicitement le brouillon pour retrouver la dernière version sauvegardée. Annuler est l’action
au focus par défaut ; une fermeture sans confirmation conserve la saisie.

### Partager

Les ressources nouvelles sont privées. Le propriétaire ou le gestionnaire autorisé peut :

- donner un accès **public dans l’application**, en lecture ou en écriture ;
- sélectionner des équipes et leur droit, avec prise en compte de leurs membres actuels ;
- ajouter individuellement un humain ou un agent ;
- combiner les destinataires, modifier lecture/écriture et retirer un accès direct ;
- consulter les destinataires et droits actuels avant une modification.

« Public » ne signifie pas publication anonyme sur Internet. Un droit d’édition ne donne pas à lui
seul le droit de repartager. Retirer un accès direct n’annule pas les autres accès dont bénéficie
la même personne, par exemple via une équipe.

Les agents disposent de `document_share` et `document_sharing` pour découvrir les
identifiants des destinataires et modifier un partage propriétaire sans deviner ces identifiants.

### Partage commun des ressources

Documents, Datasets et définitions Process utilisent le **même mécanisme de partage**, chacun
avec sa configuration exclusive : partager une page ne partage ni ses données ni les processus
qu’elle cite. Les grants sont remplacés atomiquement sous contrôle de version ; appartenance aux
groupes et révocations sont vérifiées au moment de l’accès. Le propriétaire reste autorisé après
retrait des grants explicites ; un transfert conserve l’ancien propriétaire comme éditeur.
Le sélecteur de propriétaire commun présente Moi, utilisateurs puis agents selon les droits,
avec recherche, avatars et pagination indépendante par type. Les destinataires de partage
utilisent aussi la pagination commune, 50 par défaut.

Source : [contrat de partage commun](../dev/sharing.md).

### Dicter, écouter, imprimer et exporter

Les actions suivantes concernent l’édition des documents HTML ; les Datasets utilisent leur
éditeur JSON.

- **Dictée au curseur** avec le modèle de transcription personnel ; nécessite le droit d’écriture
  et le microphone. Une capture est bornée à cinq minutes et 20 Mio.
- **Lecture vocale** de la sélection ou du texte complet avec la voix TTS personnelle ; pause,
  reprise et arrêt. Les textes longs sont segmentés, sans envoyer les attributs HTML à la synthèse.
- **Impression** du contenu en cours, y compris les modifications non encore enregistrées, avec
  images, tableaux et encadrés et sans les commandes de l’éditeur.
- **Export PDF** direct, avec texte sélectionnable et mise en page claire A4, sans créer de révision.
- **Partage natif d’un PDF** préparé depuis le contenu courant, puis proposé sur une action
  explicite de l’utilisateur. L’URL Galaris accompagne le partage si le navigateur le permet,
  sans être ajoutée au PDF. Si le partage de fichiers n’est pas disponible, le dialogue propose
  l’enregistrement du PDF. Annuler ou changer de document écarte une préparation devenue obsolète.
- **Export ZIP** comprenant `document.html` et `attachments/`, avec liens locaux conservés après
  extraction. Les dépendances externes des pièces jointes restent externes.

Pour une application affichée **dans le document**, l’impression, le PDF, le partage PDF et
l’archive HTML reprennent le rendu courant : valeurs des champs, résultats calculés, styles,
SVG et images des canvas. La capture produit une copie statique, nettoyée sans relancer le code
ni effectuer une nouvelle écriture Dataset. La mise en page se recalcule à la largeur imprimable ;
un panneau d’édition étroit ne tasse pas l’application à gauche de la page PDF.

Une capture indisponible signale une erreur et un changement de document annule la préparation
en cours. Les exports ne deviennent pas des applications connectées aux Datasets. Une page HTML
jointe et ouverte séparément conserve son propre périmètre ; son rendu ne s’ajoute pas implicitement
à l’impression du document parent.

Sources : [guide complet d’édition](../user/rich-content.md),
[API documentaire](../../../back/app/document/router.py), [contrats HTML](../dev/editorial-html.md),
[composants documentaires](../../../front/app/document/),
[contrat des applications et Datasets](../dev/document-apps.md),
[tests des Datasets natifs](../../../back/app/dataset/tests/test_datasets.py),
[tests des accès et quotas applicatifs](../../../back/app/document/tests/test_document_apps.py),
[tests de l’éditeur, de l’isolation et des exports](../../../front/browser-tests/document-apps.spec.mjs),
[classement](../../../front/browser-tests/document-classification.spec.mjs),
[suppression et aperçus historiques](../../../front/browser-tests/document-deletion.spec.mjs).

<a id="sujets"></a>
## 14. Dossiers thématiques

Un Topic rassemble un sujet de travail transversal, indépendamment du canal qui l’a fait apparaître.
Il ne remplace ni un salon de discussion, ni les dossiers documentaires personnels, ni un
périmètre de sécurité.

- Créer un sujet avec titre, résumé/mots-clés selon le contrat ; rechercher et modifier les sujets.
- Consulter les activités associées : messages, salons, travaux, rounds texte, tours vocaux, mémoires
  et documents accessibles.
- Voir les participants associés — agents, personnes, équipes — et les indicateurs mensuels
  d’activité/coût calculés à partir des activités rattachées.
- Affecter ou corriger un sujet sur les surfaces métier ; déplacer un item exact vers un autre sujet.
- Fusionner des sujets en conservant les contenus liés ; scinder un sujet à partir d’une sélection.
- Supprimer un sujet selon les règles prévues sans confondre la suppression de sa projection avec
  l’effacement de tous les souvenirs qui lui étaient reliés.
- Explorer les relations thématiques dans le graphe de mémoire.

Le dossier thématique distingue les contenus liés des vues d’activité et de mémoire.
Documents et Datasets peuvent être associés explicitement à un Topic, retrouvés et ouverts
dans leur éditeur propre. Cette association ne modifie ni propriétaire, ni partage, ni contenu.

La détection automatique examine la continuité des échanges et peut réutiliser un sujet existant
ou proposer un nouveau sujet. Son mode de création est gouverné : selon le réglage, la création est
bloquée, soumise à validation humaine ou automatique. Un sujet fixé explicitement dans une
conversation évite de reclasser inutilement ses messages. Les corrections humaines et les choix
Dream disposent d’une trace consultable.

### Classement dès l’admission d’un message

Quand le profil effectif possède un modèle **Décision** et son compagnon texte Dream, le classement
d’un nouveau message entrant textuel peut démarrer **en parallèle de son admission**. Chat et
bridges utilisant l’admission Messenger commune en bénéficient. La réponse et l’exécution n’attendent
pas le résultat du classement ; sans spécialisation, le traitement différé Dream reste actif.

Les messages d’un même salon sont traités successivement, tandis que des salons distincts peuvent
avancer en parallèle. Le traitement partage les reçus et reprises de Dream : un classement déjà
appliqué n’est pas recalculé par la maintenance. Un échec, une annulation ou une réservation
indisponible laisse le message au rattrapage de fond. L’historique importé écarté de l’admission
ne déclenche pas artificiellement ce classement immédiat.

Le résultat respecte le sujet du salon, les affectations manuelles et la politique de création
(interdite, proposée ou automatique). Un résultat ancien ne remplace pas le sujet d’une entrée
plus récente. Le dernier message d’entrée peut transmettre son sujet au round ; les travaux issues
directement du message peuvent le recevoir si elles n’en possèdent pas déjà un.

Le harnais, les outils mémoire et la création de travaux peuvent relire un classement arrivé après
l’ouverture du tour. Une recherche déjà effectuée n’est pas relancée ; les opérations suivantes
peuvent utiliser le sujet disponible. Celui-ci n’accorde aucun droit et ne remplace pas la portée
contact du rappel humain par un filtre thématique excluant les autres connaissances autorisées.

### Héritage du sujet dans les réponses

Les réponses de l’agent héritent du sujet de la dernière entrée du round, y compris ses réponses
textuelles et ses segments audio successifs. Aucun modèle supplémentaire ne classe chaque réponse.
Une transcription ou un classement tardif resynchronise également les sorties déjà présentes,
en conservant les choix explicites et la résolution du sujet du salon. Un sujet inconnu reste
inconnu ; un sujet explicitement retiré n’est pas réinventé.

Le Lab Topics applique le même principe : les messages IA héritent du sujet courant avec un coût
de classement nul. Un échange initial sans sujet peut produire `null`, qui représente une absence
de sujet plutôt qu’un dossier artificiel.

Le sujet public rend possible une organisation commune. Les contenus privés et les contacts qu’il
relie restent soumis à leurs droits ; « même sujet » ne signifie pas « mêmes accès ».

Le sélecteur commun propose une recherche paginée et conserve une sélection existante même hors
de la première page. Dans les formulaires de saisie — nouvelle conversation, préférences,
`@topic`, réaffectation, travaux, rounds texte/voix et cible de fusion — la création est proposée
aux utilisateurs possédant `TOPIC_EDIT` et `AGENT_MANAGE_ALL`. Le sujet créé devient la sélection
sans perdre le brouillon. Champs désactivés, lecture seule et filtres d’historique ne proposent
pas cette création. La fusion exclut le sujet source de ses cibles.

Le filtre Memory conserve les identifiants de ses projections autorisées pour l’agent sélectionné,
pas les identifiants bruts des Topics. Les sujets du Lab restent des enregistrements de dataset.
Annulation, erreur, retrait de droits et changement de contexte ne permettent pas à une réponse
tardive de remplacer une sélection plus récente.

Sources : [contrats Topic](../../../back/app/topic/schemas.py), [API](../../../back/app/topic/router.py),
[outils](../../../back/app/topic/mcp.py), [détection et tests](../../../back/app/topic/tests/),
[classement à l’admission](../../../back/app/dream/live_topics.py),
[garanties de publication](../../../back/tests/test_live_topic_decisions.py),
[héritage vocal](../../../back/app/voice/tests/test_conversation_service.py).

<a id="dream"></a>
## 15. Dream et apprentissage

### Travail de fond séquentiel

Dream utilise les périodes disponibles, avec **un mécanisme à la fois**, des bornes de durée et des
reçus persistés. Il ne lance pas une multitude de workers indépendants. Une activité prioritaire,
notamment vocale, peut interrompre son travail. Les réglages permettent de l’activer et de régler
ses délais, leases et tentatives.

Sans modèle vectoriel configuré, la supervision reste consultable ; l’indexation JSON des
Données ne déclare aucun nouveau travail éligible.

Les mécanismes enregistrés couvrent :

- le classement thématique des messages, travaux, documents Texte/Données et tours concernés ;
- l’extraction de connaissances depuis les travaux, rounds conversationnels et tours vocaux ;
- la projection de définitions et résultats de processus dans la mémoire ;
- l’entretien des constats de doublon, contradiction et vieillissement ;
- le rapprochement des contacts en doublon après confirmation d’identité ;
- les résumés courants des documents Texte et Données, ainsi que l’indexation JSON des Données ;
- la réparation déterministe des documents, pièces jointes, dossiers et références ;
- l’indexation, les empreintes et l’enrichissement du catalogue de fichiers ;
- la préparation de miniatures persistantes sans appel IA ;
- quatre analyses optionnelles des pièces jointes : texte, documents non convertibles en texte,
  images et audio des vidéos.

Les extracteurs attendent le sujet requis et une identité de contact prouvée pour les connaissances
conversationnelles. Ils produisent une décision structurée : **CREATE** pour un fait nouveau,
**LINK** pour ajouter une provenance à une connaissance existante ou **IGNORE**. Relier une source
ne réécrit pas automatiquement le souvenir existant. La normalisation et les seuils côté serveur
peuvent écarter une proposition insuffisamment étayée.

Avec **Décision** configurée, Dream peut éviter une rédaction inutile : ignorer si aucun fait
durable n’est présent, ou rattacher des provenances si **tous** les faits durables sont déjà
couverts. Une nouveauté, une contradiction, une couverture partielle, une incertitude ou un choix
incohérent — par exemple un rattachement sans cible — conduit à l’extracteur texte avec l’entrée
complète. Les droits et les cibles admissibles restent vérifiés avant écriture. Les appels
spécialisés et les appels nécessaires pendant l’acquisition restent rattachés au reçu avec leurs
coûts, y compris si l’application échoue. Le classement déclenché dès l’admission des messages
réutilise ces mêmes reçus ; Dream assure le rattrapage des messages restant à traiter.

### Réutiliser les preuves déjà acquises

L’extraction des rounds réutilise les transcriptions persistées et les analyses documentaires
réussies des travaux directement liées à la conversation, pour le même agent et l’URI exacte de la
pièce jointe. Un message audio sans texte peut donc fournir un fait durable sans nouvelle acquisition.
Messages écrits, verbatim, texte extrait et interprétations restent distingués, avec leur couverture,
leurs repères de source et une version attestée ou inconnue. Une pièce jointe non analysée ne suffit
pas à établir un fait.

Une preuve arrivée plus tard ouvre un nouveau reçu idempotent. L’application revérifie les sources ;
les nouveaux faits dérivés sont retirés de la lecture, du rappel et du graphe si aucune provenance
indépendante valide ne subsiste après retrait de la source, correction ou révocation de l’accès.
Ajouter une provenance ne rend pas un souvenir manuel ou un document préexistant dépendant de
cette seule preuve conversationnelle. Un fait explicitement oublié n’est pas réacquis à l’identique
depuis une révision tardive du même round.

Sources : [preuves acquises](../../../project/decisions/0169-conversation-memory-acquired-evidence.md),
[extraction et revalidation](../../../back/app/dream/tests/test_conversation_memory.py).

### Analyser les pièces jointes encore sans description

Dans **Préférences → Dream**, quatre options indépendantes, **désactivées par défaut**, permettent
de compléter les compagnons Memory vides des pièces jointes actives :

| Option | Traitement |
|---|---|
| Textes et documents convertibles | Extraction du texte des fichiers textuels, PDF avec texte et formats bureautiques pris en charge (DOCX, XLSX, PPTX, ODT, ODS, ODP), puis synthèse avec le modèle Dream. Les textes longs sont traités par segments puis résumés ensemble. |
| Documents non convertibles en texte | Analyse avec le modèle documentaire configuré lorsque l’extraction ne fournit pas de texte exploitable, notamment pour un PDF numérisé. Les documents convertibles relèvent de l’option précédente. |
| Images | Description factuelle avec le modèle de vision configuré. |
| Vidéos | Extraction et transcription de la piste audio, puis synthèse textuelle ; ce mécanisme n’analyse pas les images de la vidéo. |

Chaque tour traite au plus une pièce jointe pour le mécanisme choisi, dans le cycle séquentiel
de Dream. Les conversions sont isolées et bornées ; les modèles requis doivent être configurés.
Un fichier non pris en charge ou sans contenu exploitable peut rester sans description.
Une erreur laisse une trace et peut être reprise sans bloquer les autres pièces jointes.

La description acquise crée une révision et déclenche l’indexation sémantique. Un texte déjà
présent ou ajouté pendant l’analyse est préservé. Retirer la pièce jointe ou changer le propriétaire
du document empêche l’application du résultat préparé. Les reçus permettent de reprendre une
description déjà calculée sans rappeler le modèle ; les droits du document continuent de gouverner
la consultation de son compagnon.

Sources : [analyses et formats](../../../back/app/dream/attachment_processing.py),
[garanties de persistance et de reprise](../../../back/app/memory/tests/test_dream_attachments.py),
[réglages indépendants](../../../front/browser-tests/dream-settings.spec.mjs).

### Suivi et reprise

La page Dream affiche le mécanisme courant, le sujet traité, la phase, la couverture, les coûts,
les tentatives et les erreurs. On peut rechercher et filtrer les reçus, ouvrir leur sortie préparée
et inspecter les décisions d’affectation de sujets.
L’onglet **Suivi**, ouvert par défaut, rassemble les indicateurs et l’activité ; **Historique**
regroupe les opérations et leurs filtres. **Préférences → Fichiers** permet de choisir un agent, lancer
un parcours de fichiers, suivre sa couverture, l’annuler ou relancer ses réparations.

Un reçu conserve ce qui a été préparé et appliqué, pour reprendre sans refaire inutilement un appel
au modèle. Les mises à jour sont diffusées aux pages de suivi affichées. Consulter la page ne
réveille pas à lui seul un mécanisme de fond. La réparation documentaire est un mécanisme
technique masqué du suivi d’inférence. Les quatre analyses de pièces jointes disposent de leurs
propres entrées dans le suivi Dream.

Les réparations structurelles appartiennent à Memory ; Dream fournit aussi un mécanisme de
réparation documentaire avec ses reçus et reprises. Il relit la source courante et préserve
les relations manuelles ainsi que les textes acquis. Aucun raisonnement IA supplémentaire
n’est simulé. Les constats mécaniques à haut volume ne gonflent pas les jauges d’inférence Dream.
Les calculs Memory de fond sont isolés des traitements interactifs ; Dream reste opportuniste
et ne garantit pas une échéance de réparation.

### Apprentissage des procédures

Dans **Objectifs → Auto-apprentissage**, chaque agent dispose d’un objectif de rétrospective. Sa cadence est hebdomadaire par défaut et se règle en jours, semaines, mois ou années. **Tout mettre en pause** suspend les nouveaux cycles de l’onglet sélectionné. Les cycles en cours peuvent se terminer.

La rétrospective examine les résultats des travaux de la période, relève les accès manquants et peut créer ou réviser une procédure personnelle. Consultez ses preuves et son score dans **Compétences personnelles**. Par défaut, trois travaux distinctes et un score de 0,75 rendent une candidate utilisable, dans la limite des compétences apprises actives. Une révision respecte les modifications manuelles et la désactivation explicite. [Gérer les compétences personnelles](../user/skills.md)

Sources : [flux Dream](../architecture/flows/dream.md), [registre actif](../../../back/app/dream/registry.py),
[mécanismes](../../../back/app/dream/),
[apprentissage](../../../back/app/skill/learning_service.py), [suivi Dream](../../../back/app/dream/router.py).

<a id="skills"></a>
## 16. Bibliothèque de compétences

Une compétence est un paquet avec un `SKILL.md` et, si nécessaire, des fichiers d’aide, scripts, modèles
ou références. Les compétences conservent leur format Markdown, distinct du HTML éditorial des documents.

- Créer une compétence, éditer son libellé et son Markdown, la consulter ou la supprimer.
- Importer un paquet, télécharger l’archive d’une compétence et télécharger ses fichiers.
- Parcourir les fichiers et lire les contenus texte ; consulter nombre de fichiers et taille.
- Relancer un scan des répertoires pour découvrir/restaurer des compétences et identifier les
  répertoires invalides.
- Distinguer compétences système et compétences administrées ; les paquets système sont protégés.
- Créer, renommer et supprimer des catégories ; affecter une compétence à une catégorie.
- Définir l’activation globale, les règles par catégorie et les dérogations par agent.
- Consulter la matrice d’autorisations, son état effectif et les agents affectés par une modification.
- Projeter les compétences autorisées dans les harnais qui les utilisent.

Les agents équipés de **Compétences** peuvent découvrir/lire la bibliothèque avec
`skills_list` et `skill_read`, puis gérer les fichiers autorisés via `galaris://skill/` et les outils
`file_*`. La création d’un paquet commence par un `SKILL.md` valide. Les révisions, fichiers système
et opérations sur le fichier principal restent protégés selon le contrat.

Les compétences issues des rétrospectives sont des packages personnels, avec score et preuves.
Elles deviennent utilisables lorsque leur état et leurs seuils le permettent.

Le skill système `galaris-plugin-development` guide l’agent dans la création et la qualification
d’un plugin. Il est attribué par défaut à l’assistant Galaris, à la création ou lors d’une mise à
jour si l’affectation manque. Les accès au code source, à la signature et à l’administration
restent régis par leurs autorisations. [Guide auteur](../dev/plugin-authoring.md)

La matrice présente **Global (tous)**, **Catégorie** et **Cet agent** avec des commandes Actif/Bloqué.
Seule la règle applicable apparaît sélectionnée : la dérogation de compétence pour l’agent prévaut,
puis sa règle de catégorie, puis le réglage global. L’absence de sélection dans une colonne signale l’héritage
ou une règle masquée par une dérogation ; elle ne signifie pas une désactivation.

### Compétences personnelles et propriété

L'onglet **Compétences personnelles** rassemble les packages privés par agent, manuels ou appris
lors des rétrospectives, séparément du catalogue générique. Il propose recherche, filtre propriétaire, édition des
fichiers texte et du libellé, activation et suppression avec contrôle de révision. Un humain
autorisé peut transférer un package à un autre agent géré. La gestion globale permet aussi
de rendre un générique personnel ou de retirer la propriété d'un personnel : ces opérations
conservent son identité et ses fichiers, refusent les collisions et disposent d'un reçu de reprise.
Un personnel ne devient jamais utilisable par un autre agent du seul fait qu'il peut l'administrer.
Voir le [guide des compétences](../user/skills.md).

Le Service unique **Compétences** (`skills`) remplace `skill_management` en conservant connexions
et réglages. Sa portée locale `usage`, `personal`, `team` ou `all` est attribuée par un humain.
`team` suit l'union des équipes actives de l'agent ; `all` permet la gestion du catalogue générique
et les conversions. Les fichiers utilisent `galaris://skill/`, avec l'espace personnel
`galaris://skill/personnal/<agent>/<code>/`. Les quotas personnels sont de 100 packages et
200 Mio par propriétaire. Les packages système restent protégés.

Les nouvelles connexions Compétences sont actives par défaut et utilisent `personal` sans portée
locale explicite : l’agent gère ses propres packages sans modifier les génériques. Les désactivations
et portées explicites déjà enregistrées sont préservées.

**Désactiver pour tous**, avec édition des compétences et gestion globale des agents, masque un
générique, y compris système, malgré les exceptions de catégorie ou d’agent. Fichiers et affectations
sont conservés pour la réactivation. La consultation et la gestion MCP administratives restent
possibles sous leurs droits, avec `administration=true` et la portée `all` pour changer l’activation.

### Application des changements à la prochaine exécution

Avant chaque nouveau travail, Galaris compare les compétences autorisées et leurs fichiers à la
dernière projection réussie dans le harnais managé sélectionné. Éditions, imports, changements
de catégories ou d’autorisations, fichiers annexes et compétences apprises sont pris en compte
sans action de rafraîchissement depuis le navigateur. Les modifications successives sont
regroupées jusqu’à l’exécution suivante.

Les commandes de rafraîchissement enregistrent une demande durable. Elles ne redémarrent pas
immédiatement un harnais sous un travail en cours et ne provisionnent pas un runtime absent.
Le statut technique distingue **en attente**, **à jour**, **erreur** et **non applicable**.
Une copie interrompue ou échouée ne vaut pas synchronisation réussie : elle empêche le démarrage
du driver avec une projection périmée et reste à réessayer. Un changement pendant la copie
provoque une nouvelle vérification ; une modification continuelle peut faire échouer la préparation.

Une exécution déjà lancée garde son contexte chargé. Une reprise avec checkpoint conserve aussi
les compétences et credentials de l’opération distante qu’elle réconcilie ; les changements restent
en attente pour la prochaine exécution nouvelle. Le harnais interne recharge ses capacités selon
son mécanisme habituel ; un harnais réseau sans projection garde son injection bornée de `SKILL.md`.
La présence d’une compétence ne garantit pas que le modèle décide de la consulter.

Les compétences système **Connaissance de Galaris** (`galaris-knowledge`) et **Galaris Lab**
(`galaris-lab`) accompagnent respectivement la documentation produit et le pilotage des expériences.
Elles sont toutes deux désactivées globalement par défaut et autorisées individuellement lors de la
création de l’assistant Galaris. Les autres agents ne les reçoivent pas par le seul accès à la
documentation. Les affectations et révocations déjà enregistrées sont conservées lors des mises
à jour ; l’administrateur peut régler ces autorisations. Leur attribution ne remplace pas les
droits sur leurs Services, notamment la connexion Lab qui reste inactive par défaut.

Une catégorie **Galaris** regroupe initialement les compétences système `galaris` et `galaris-*`
lorsqu’elles n’ont pas encore de catégorie ; les classements personnalisés sont préservés.
Les descriptions et les commandes de classement ou d’autorisation restent utilisables dans
les panneaux desktop étroits.

Sources : [API des compétences](../../../back/app/skill/router.py), [schémas](../../../back/app/skill/schemas.py),
[bibliothèque et tests](../../../back/app/skill/),
[réconciliation avant exécution](../../../back/app/harnesses/skill_sync.py),
[garanties des harnais](../../../back/app/harnesses/tests/test_skill_sync.py).

<a id="outils"></a>
## 17. Outils, connexions et serveur MCP

### Construire le catalogue

En développement, **Développeurs → Inventaire des outils** (`/tool-inventory`) permet de chercher par nom d’outil ou de Service. Chaque ligne décrit l’opération et son accès en conversation. Consultez ses paramètres de connexion, ses valeurs par défaut et ses portées avant de vérifier les autorisations effectives de l’agent. [Navigation](../user/navigation.md)

Un Service peut exposer un ensemble de fonctions MCP, un service de fichiers, une messagerie et un
listener, ainsi qu’une API REST, Mail ou Calendrier. Un même fournisseur cumule plusieurs
capacités, avec un protocole par capacité. **Ajouter un protocole** sélectionne le transport
dans le catalogue et ouvre sa configuration standard ; une chaîne inconnue n’ajoute pas
d’adapter exécutable. Il contient un schéma de paramètres et peut définir un modèle de travail alimenté par les
variables d’un événement entrant.

- Consulter les services intégrés et les services ajoutés ; rechercher leurs fonctions et descriptions.
- Distinguer **Services personnalisés**, ouvert par défaut, et **Services internes à Galaris**.
  Les sélecteurs de connexions et d’autorisations reprennent cette origine, même à l’ouverture
  du catalogue Connexions avec un rôle limité. Un bridge dédié
  ne rend pas automatiquement interne un Service créé par l’utilisateur.
- Filtrer aussi le catalogue par texte sur le nom traduit, le code et la description, sans tenir
  compte de la casse ni des accents ; effacer la recherche rétablit la liste et un message signale
  l’absence de correspondance.
- Ouvrir depuis la liste une fiche descriptive détaillée : rôle, possibilités, exemples d’usage
  et limites. Les Services livrés possèdent une description métier ; aucun lien vide n’est proposé.
- Créer, modifier, supprimer, **importer et exporter** une définition de service lorsque son statut le permet.
- Configurer un serveur MCP distant en HTTP/SSE, ou un serveur lancé par commande en stdio.
- Configurer URL, commande, arguments, environnement, en-têtes, timeout et authentification
  bearer, en-tête personnalisé ou basic selon le transport.
- Tester la configuration avant persistance ; voir les étapes DNS, TCP, TLS, authentification,
  protocole et découverte, ainsi que les fonctions détectées.
- Décider si un Service est utilisable par le contrôleur conversationnel ; cette décision s’ajoute
  aux connexions et droits de l’agent, sauf pour les services système dont cet accès est obligatoire.

La création d’un Service personnalisé exige au moins une capacité active. Sa suppression depuis
l’interface présente le bilan des données dépendantes : connexions, paramètres, permissions,
accords et références métier concernées. La confirmation humaine autorise une suppression
transactionnelle ; un bilan devenu périmé est refusé puis actualisé. Les ressources indépendantes
et les données externes sont conservées. Cette cascade reste distincte de Services MCP,
qui refuse de supprimer un Service portant encore des dépendances.

### Catalogue portable de Services

Les modèles de Services distribués dans le dépôt sont des fiches YAML autonomes : définition,
résumés FR/EN, version, compatibilité minimale, documentation, crédit et icône embarquée.
Choisir une fiche prépare l’éditeur standard ; seul son enregistrement crée une copie locale,
sans connexion automatique ni autorisation supplémentaire. Les icônes accompagnent les Services
dans les listes et connexions ; leurs formats et contenus sont validés avant affichage.

Une actualisation autorisée lit le dépôt officiel à un même commit et publie un cache atomique.
Un échec conserve le cache précédent ; les fiches embarquées fournissent le repli compatible.
Les Services installés, paramètres personnels et secrets ne sont pas remplacés. Les versions
différentes sont signalées ; leur adoption reste explicite. Les fiches officielles n’embarquent
ni secrets ni commandes MCP stdio.

Le domaine public utilise désormais `app.services`, `/api/services`, `service_id` et
`service_code`, ainsi que `SERVICE_ACCESS`/`SERVICE_EDIT` et les fonctions `service_*`.
Les consommateurs de l’ancienne API `/api/tools` doivent migrer. Le terme « outil MCP » reste
celui des fonctions du protocole ; la route web historique `/tools` redirige vers Services.

Sources : [format, cache et compatibilité du catalogue](../dev/service-catalog.md),
[tests du catalogue portable](../../../back/app/services/tests/test_service_catalog.py).

### Huit services système obligatoires

**Galaris (`galaris`), Chat (`chat`), Documents (`document`), Memory (`memory`), Partage de fichiers
(`file_sharing`), Agenda (`calendar`), Contact (`contact`) et Travaux (`work`)** sont des services obligatoires de chaque agent. Leur propriété logicielle
`can_disable=false` n’est pas un réglage utilisateur. DbAdmin crée ou réactive leurs connexions
selon les règles du logiciel. Les permissions des fonctions restent distinctes de cette
activation obligatoire.

Leurs définitions et connexions restent protégées. Leurs fonctions utilisent cependant les mêmes
modes **Actif**, **Bloqué**, **Sur demande** et héritages que les autres Services, configurables par
un humain. Les anciennes restrictions système ignorées sont archivées pendant la migration ;
l’activation obligatoire ne lève ni les ACL métier ni les restrictions de harnais ou de contexte.

Les commandes `work_*` appartiennent à **Travaux**, `process_*`
à **Processus** et `document_show` à **Documents**. Les outils disponibles dépendent du contexte. Par exemple, `work_run` sert aussi à déléguer une travail délégué pendant l’exécution. **Chat** porte `chat_round_get` et `voice_turn_get`.
Galaris porte `llm_call` et `llm_calls`. Chaque inspection revérifie sa permission et la portée
de Services au moment de l’appel,
même si le catalogue a été construit avant sa révocation.

La synchronisation fournit les descriptions standard manquantes aux intégrations connues,
actualise les anciennes descriptions standard reconnues et conserve les descriptions
personnalisées. Voir la [décision sur les services système](../../../project/decisions/0105-mandatory-system-tools.md).

### Connexions par agent et paramètres communs

Les opérations de configuration suivantes concernent les **Services optionnels** :

- Ajouter une connexion entre un agent et un outil ; l’activer, la modifier ou la supprimer.
- Remplir les paramètres définis par le Service, individuellement ou en lot.
- Centraliser des valeurs globales : une connexion peut les surcharger sauf si la valeur globale
  est **imposée**. Les secrets conservent un stockage chiffré et une lecture masquée.
  Le formulaire de connexion affiche cet héritage lorsque le lecteur possède aussi un droit
  de consultation ou d’édition des Services. Un accès limité aux Connexions ne révèle pas ces
  valeurs globales ; les secrets et la configuration de transport restent protégés.
- Découvrir les fonctions d’une connexion et choisir **Actif**, **Bloqué** ou **Sur demande** ;
  **Hériter** retire la surcharge. L’ordre est surcharge de connexion, état global, défaut logiciel.
- Utiliser les libellés, descriptions et choix fixes des paramètres dans les connexions, valeurs
  globales et tests MCP ; les valeurs hors liste sont refusées. L’import/export YAML les conserve.
- Rafraîchir les connexions et catalogues ou synchroniser les connexions intégrées manquantes.
- Consulter pour chaque agent l’origine native/externe/mixte des outils, leur disponibilité et
  les erreurs de découverte.
  Un échec de rafraîchissement conserve la liste et le diagnostic du catalogue ; le réessai
  reste disponible sans recréer la connexion.

La matrice **Autorisations** présente les modes Activé/Désactivé/Sur demande dans les colonnes
**Global (tous)** et **Cette connexion**. Seule la règle applicable à l’agent sélectionné est mise en évidence.
Cliquer sur un mode global enregistre la règle globale et retire atomiquement la surcharge
de cette connexion ; les surcharges des autres agents sont conservées. La sauvegarde d’une
règle ne dépend pas d’une nouvelle découverte MCP distante. Ces règles de fonctions s’appliquent
aussi aux services système, dont les définitions et connexions restent protégées.

Le diagnostic d’une connexion enregistrée résout ses paramètres côté serveur et teste les
protocoles pris en charge, même si la connexion est inactive. Il ne l’active pas et ne modifie
pas les permissions ; un protocole sans sonde reste **non vérifié**. Le résultat et les erreurs
expurgées restent propres à l’opération. La projection des permissions se limite à la connexion
choisie, sans élargir le périmètre de gestion.

**Navigateur et Multimédia** disposent de connexions intégrées actives par défaut.
En conversation, Galaris fixe les fonctions admises pour ses services intégrés. Les services
personnalisés, dont Mail, demandent une activation par outil dans **Outils en conversation** sur leur carte. Les
fonctions multimédias exigent les ressources IA compatibles du profil ;
leur présence dans le catalogue ne garantit pas leur disponibilité sur tous les agents.

### API REST et authentification OAuth MCP

Un Service configurable peut exposer **MCP et REST** simultanément. L’onglet API REST règle URL de base,
authentification aucune/Bearer/en-tête/Basic/paramètre de requête, en-têtes supplémentaires, délai
et taille maximale de réponse. Les secrets sont référencés par noms de paramètres de connexion,
avec héritage global, surcharges, chiffrement et masquage, sans catalogue OpenAPI obligatoire.
L’agent appelle `rest_request` avec le `service_code` exact et un chemin relatif à la racine configurée. Si plusieurs boîtes partagent le Service, `account_email` sélectionne le compte. La fonction est **Sur demande** par défaut et son usage en Chat exige aussi son activation en conversation. Les droits du compte distant s’appliquent à chaque requête. Une erreur HTTP conserve son statut. Après une coupure pendant une écriture, vérifiez le résultat auprès du tiers avant de réessayer.

Dans l’onglet **REST** d’un Service enregistré, **Générer une compétence** confie à l’agent Galaris un travail de recherche et de rédaction d’exemples. Suivez ce travail, relisez la compétence générique dans la bibliothèque et affectez-la aux agents concernés. [Utiliser un Service REST](../user/services.md)

Après sélection de **OAuth 2.0** comme méthode d’authentification du Service, les connexions MCP **HTTP/SSE** proposent **Connecter le compte** avec découverte OAuth : retour
direct vers Galaris, client connu, métadonnées publiques CIMD ou enregistrement dynamique DCR.
Le code d’appareil est essayé si la préparation directe est refusée et si le fournisseur le permet ;
le relais local est un dernier recours. Une application pré-enregistrée peut être renseignée
lorsque l’enregistrement automatique est impossible. PKCE S256 est conservé ; retour à usage unique,
identité de l’initiateur, connexion et expiration sont contrôlés. HTTPS est requis hors localhost.

Les jetons et secrets restent chiffrés côté serveur, exclus des paramètres lisibles et exports YAML.
Le renouvellement utilise le refresh token disponible ; révocation ou expiration non renouvelable
exige une reconnexion. **Déconnecter le compte** retire tokens et demandes locales. Les accords sont
propres à la connexion d’agent et invalidés par un changement de cible/configuration ; les retours
tardifs ne rétablissent pas un accord retiré. Les diagnostics exposent statut/code OAuth sans secrets.
Ce parcours ne concerne ni stdio ni REST et ne modifie pas les droits des fonctions Galaris.

Sources : [parcours REST et OAuth](../admin/service-administration.md),
[contrats OAuth exercés](../../../back/app/connection/tests/test_mcp_oauth.py).

### Déléguer la configuration des Services

La **portée de gestion** (`services.management_scope`) est locale à chaque connexion administrative :
`usage` n’accorde aucune administration, `personal` vise les ressources de l’agent, `team`
l’union de ses équipes actives et `all` le périmètre global. Les choix et la valeur par défaut
dépendent du service. Chaque appel revérifie la connexion, la portée, la permission de fonction
et les appartenances. Seul un humain habilité peut changer la délégation locale. Agent propose `usage`, `team`, `all` et conserve en plus
l’intersection avec les droits du responsable humain et l’interdiction de s’administrer lui-même.

**Services** fournit 23 fonctions pour examiner, créer, modifier et supprimer des Services
personnalisés, configurer les valeurs partagées et les connexions, gérer les permissions et
actualiser les catalogues. Les portées `personal` et `team` limitent la gestion aux connexions
concernées ; les définitions, valeurs et permissions globales exigent `all`. Services ne reprend
pas le périmètre humain d’Agent. Les Services intégrés sont
protégés et seuls les humains attribuent les capacités administratives.

Un humain prépare un candidat HTTP/SSE avec ses credentials dans **Tester la connexion**,
puis transmet sa référence temporaire liée à l’agent. Le test découvre les fonctions sans
en exécuter ; seule une création explicite après succès adopte le candidat. Les secrets restent
côté serveur et les connexions créées commencent inactives. Services ne configure ni n’exécute
`stdio` ; ses définitions existantes sont consultables expurgées, avec réglages en lecture seule.

Les mutations existantes exigent `expected_version` ; les lots sont atomiques. Les dépendances
directes empêchent la suppression, sans cascade implicite. Un conflit exige relecture et
réconciliation. Le rafraîchissement est direct, borné à 20 secondes, sans Process technique ;
les résultats des agents déjà traités sont conservés et un résultat partiel indique les connexions à relancer,
sans rejouer la mutation déjà enregistrée. Les catalogues incomplets ne déclenchent pas d’élagage.

Sources : [parcours Services](../admin/service-administration.md),
[portées locales](../../../back/app/services/tests/test_management_scopes.py),
[délégation, secrets et conflits](../../../back/app/services/tests/test_service_admin.py).

### Autoriser une action ou mémoriser un accord

Les fonctions sensibles sont **Sur demande** par défaut. Le responsable reçoit une demande
localisée et inspecte les arguments avant d’autoriser ou de refuser l’action. Lorsqu’il est
proposé, **Toujours autoriser cette fonction** rend cette seule fonction Active sur cette
connexion, pour ses futurs arguments aussi. Les actions locales des harnais externes gérés peuvent
proposer **Toujours autoriser ce type d’action**, limité à l’agent, au harnais et au nom exact de
l’action avec son empreinte de configuration. Le harnais interne conserve ses autorisations MCP.
Un changement de responsable ou la révocation invalide les accords concernés avant effet.
Il n’existe pas de mode global d’approbation automatique. Les droits et préconditions restent vérifiés :
une source modifiée après l’accord empêche l’opération initiale, même si l’accord est permanent.

**Toujours interdire** mémorise aussi un refus pour la fonction de cette connexion ou le type
d’action du harnais. Un refus permanent bloque les prochains départs, y compris déjà approuvés ;
une action commencée peut se terminer. Les décisions réseau peuvent porter sur une origine ou
tous les sites dans la portée soumise à autorisation ; filtres et politique du réseau local restent
prioritaires. Un blocage de configuration ne crée pas une fausse attente d’accord.

La page **Permissions** permet aussi de traiter une demande sans canal privé disponible.
Une réponse expirée, dupliquée ou relative à une configuration modifiée ne lance pas une seconde
opération. Un résultat externe incertain exige une réconciliation.

Le tableau de bord **Superviser → Permissions** (`/permissions`) sélectionne un agent et rassemble
attentes, activation des connexions, fonctions/prompts, décisions des harnais, contacts et réseau.
Recherche et compteurs Autorisés/Interdits/Sur demande/En attente filtrent l’ensemble. Le filtre
**Paramétrages personnalisés** isole les exceptions locales ; une connexion désactivée compte une
fois, sans compter ses fonctions. Les règles locales et effectives restent distinctes :
**Sur demande** impose l’accord, **Hériter** restaure le défaut. Les accords et refus mémorisés
peuvent être modifiés ou retirés, sans rejouer les actions bloquées. Les connexions désactivées
restent proposées ; la configuration technique, les compétences et les droits des ressources
conservent leurs écrans dédiés. Un catalogue externe indisponible conserve ses règles connues.

Sources : [demandes et préconditions](../../../back/app/services/tests/test_action_authorizations.py),
[permissions](../admin/service-administration.md).

### Arguments d’outils et aide à la correction

Si un modèle ajoute une clé inconnue à un schéma d’entrée fermé, la frontière MCP la retire
avant validation et autorisation, pour les fonctions natives et les proxies externes. Le résultat
conserve sa sortie et ajoute un avertissement `galaris.tool-arguments/v1` donnant les noms ignorés,
disponibles et obligatoires, sans les valeurs ignorées. Le harnais interne rend aussi cet avis
au modèle et le conserve dans son checkpoint, pour une reprise sans nouvel effet.

Cette correction concerne seulement les paramètres de premier niveau : les objets imbriqués,
dictionnaires ouverts, clés autorisées par motif et schémas composés ou référencés gardent leur
validation habituelle. Un paramètre obligatoire manquant ou une valeur invalide reste un rejet.
L’accord porte sur les arguments réellement exécutés ; les droits, révocations, credentials et
préconditions restent vérifiés.

Sources : [contrat et limites](../../../project/decisions/0164-tolerant-tool-arguments.md),
[normalisation](../../../back/app/services/tool_arguments.py),
[garanties de schéma](../../../back/app/services/tests/test_tool_arguments.py),
[avertissement et reprise](../../../back/app/harness/tests/test_execution_evidence.py).

### Chargement à la demande

L’agent reçoit un catalogue filtré par ses droits et connexions. Les mécanismes de découverte
sélectionnent et chargent les capacités pertinentes au lieu d’injecter tous les schémas détaillés
à chaque tour. La recherche d’outils peut exploiter un index sémantique avec repli lexical.

Le filtrage s’applique **avant** la sélection ; un classement ou un index ne donne jamais de droit.
Les restrictions sont revérifiées à l’appel, et les actions de supervision différées lors de
leur exécution ; un catalogue ancien n’autorise pas une fonction devenue interdite.
`services_list` distingue les fonctions présentes dans l’exécution courante de celles qui exigent
un nouveau contexte. Réactiver un outil permet de rappeler une fonction déjà chargée, sans
ajouter implicitement d’autres fonctions à une exécution en cours.
Le Planner garde le manifeste des noms autorisés. Les processus affectés sont présentés comme des
capacités métier avec leur contrat d’entrée, et non comme des outils à inventer.

### Exposer Galaris à d’autres clients

Chaque agent peut disposer d’un **serveur MCP unifié** accessible par Streamable HTTP. Il rassemble
les fonctions natives et celles des serveurs MCP connectés sous l’identité de cet agent.

L’interface fournit l’URL et un exemple de configuration client. Un token peut être créé par client,
nommé, activé/désactivé et révoqué. Le secret est présenté à la création, puis masqué. Les clients
MCP externes accèdent au périmètre réellement autorisé, pas à une administration implicite de
l’ensemble de Galaris.

Les services **Agent**, **Services**, **Lab**, **Objectifs**, **Compétences**,
**Topics** et **Processus** séparent les fonctions spécialisées des usages
ordinaires. La connexion Lab reste inactive par défaut ; ses fonctions sont détaillées
dans [le Lab](#lab) et [l’inventaire MCP](#mcp).

### Documentation produit consultable par les agents

Tout agent autorisé peut rechercher la **documentation de la version installée** et expliquer
Galaris à son utilisateur, sans changer de personnalité ou de mission. Un index commun réunit
les guides utilisateur, d’administration et de développement, les cartes de navigation et
d’architecture, ainsi que les décisions et les plans du projet.

- `documentation_catalog` donne la version, les langues, domaines et points d’entrée ; son
  autorisation conditionne aussi la lecture de `galaris://documentation/`.
- `documentation_search` recherche une question avec filtres de langue, domaine, nature de
  source et préfixe de chemin. Elle renvoie titres, sections, extraits, URI, statuts et empreintes.
- Les opérations génériques `file_list`, `file_info` et `file_read` permettent ensuite de parcourir
  et lire les sources autorisées, conservées dans leur format natif Markdown, JSON ou HTML.
  Ces sources sont **en lecture seule**. La recherche spécialisée passe par `documentation_search`.
- Les lectures longues continuent par offsets de caractères Unicode, à partir de zéro. La liste
  utilise un curseur ; une modification du corpus invalide les anciens curseurs.
- La recherche textuelle et les correspondances exactes fonctionnent sans modèle vectoriel.
  Avec un modèle configuré, l’index s’enrichit progressivement et la recherche devient hybride ;
  l’absence de modèle, une panne ou un index incomplet sont signalés, sans supprimer la voie texte.

L’activation requiert la connexion **Galaris**, les fonctions documentaires autorisées,
y compris pour le Chat. La compétence `galaris-knowledge` apporte les concepts et
la méthode de recherche ; sa projection exige aussi `documentation_catalog` et les autorisations
de compétence/catégorie. Il peut guider par **section → écran → onglet → action**, à partir des
parcours et menus documentés, sans présumer des droits de l’utilisateur accompagné.

Les outils d’inspection des exécutions sont désactivés par défaut. L’assistant Galaris reçoit
ses autorisations initiales lors de sa création.

Révoquer `documentation_catalog` bloque aussi les lectures, métadonnées et copies
d’URI déjà connues. Révoquer seulement `documentation_search` bloque la recherche tout en laissant
la lecture autorisée. La documentation n’autorise aucune mutation, ne révèle pas la configuration
réelle du compte et distingue les plans prospectifs des fonctions effectivement réalisées.
Les guides courants priment sur les intentions historiques ; les résultats conservent leur provenance.

Le corpus est embarqué dans les images et actualisé lors des mises à jour ; les sources de
développement peuvent être rafraîchies sans redémarrage. L’empreinte identifie les sources même
si la référence de build manque. Les réponses déjà écrites dans une conversation ne sont pas
réécrites rétroactivement ; une nouvelle lecture utilise les sources actualisées.

En cas de charge ou d’échec du fournisseur d’embeddings, l’indexation reprend avec un délai
progressif, jusqu’à dix minutes, en conservant les lots validés. Les nouveaux passages restent
recherchables textuellement et les recherches interactives ne doivent pas attendre ce rattrapage.

Sources : [contrats Service](../../../back/app/services/schemas.py), [API Service](../../../back/app/services/router.py),
[connexions](../../../back/app/connection/router.py), [MCP](../../../back/app/mcp/router.py),
[services intégrés](../../../back/app/services/mandatory_services.py),
[activation de la connaissance produit](../admin/product-knowledge.md),
[contrats documentaires](../../../back/app/documentation/contracts.py),
[tests d’accès et de recherche](../../../back/app/documentation/tests/test_documentation.py).

<a id="fichiers"></a>
## 18. Fichiers et ressources

### Une adresse stable pour chaque ressource

La façade de fichiers permet de travailler avec des ressources venant de plusieurs services à
l’aide d’un même ensemble de fonctions. Une URI précise **où se trouve l’objet et quel provider en
contrôle l’accès** ; le nom affiché ne remplace pas son identité.

| URI / famille | Ce qu’elle rend accessible |
|---|---|
| `file://<uuid>` | Fichiers internes indépendants et pièces jointes accessibles, octets immuables et nom officiel commun. |
| `console://` | Fichiers du home de la console active de l’agent ; ce schéma n’est annoncé que si cette console existe. |
| `document://` | Bibliothèque commune, dont les documents Texte, Données et Carte mentale. Dossiers `document://folders/` et pièces jointes `document://<uuid>/attachments/` avec les droits propres à chaque document. |
| `data://` | URI canonique des documents Données JSON ; même identité documentaire, avec compatibilité des anciens liens vérifiés. |
| `memory://` | Recherche et lecture des connaissances autorisées. |
| `galaris://` | Projections d’objets métier : travaux, rounds texte, tours vocaux, Goals, cycles et processus selon les collections exposées. |
| `galaris://skill/` | Fichiers des compétences administrées, uniquement avec la connexion spécialisée active. |
| `galaris://agent/<id>` | Profil courant d’un agent accessible, dont les champs éditoriaux d’identité et de mission ; l’identifiant entier est fourni par l’annuaire. |
| `galaris://contact/<uuid>` | Fiche courante du carnet privé de l’agent ; lecture/export et édition contrôlée du nom et des coordonnées. |
| `galaris://code/<uuid>` | Référence d’un dépôt Git dans la Console ; ouverture de son checkout courant avec droits propres. |
| `galaris://processes/runs/<uuid>` | Snapshot autorisé d’un run natif ; sous-ressources `data` et `attachments/` sous les règles du profil et du processus. |
| `galaris://documentation/` | Corpus officiel installé, en lecture seule, soumis à la connexion Galaris et à `documentation_catalog`. |
| URI d’un Service de fichiers connecté | Fichiers et collections du provider, par exemple Nextcloud ou Samba / SMB 2–3. Le code exact du Service constitue le schéma. |
| URI d’une pièce jointe Messenger | Fichier conservant le Service et le salon d’origine ; lecture selon l’accès à la conversation. |
| `mail://` | Dossiers IMAP, messages et pièces jointes ; lecture et copie, sans mutation générique et avec des règles distinctes pour la consultation humaine et le traitement agentique. |
| HTTPS public | Lecture/transfert web borné selon les contrôles du provider web. |

### Explorateur des fichiers d’un agent

L’emplacement **Documents** regroupe les documents dans leur hiérarchie de répertoires,
avec les documents non classés à la racine et les seuls enfants directs dans chaque dossier.
Il n’y a plus d’emplacement Données séparé ; les URI `data://` restent utilisables. Les noms des
répertoires alimentent le fil d’Ariane, y compris sur un lien direct. Un même document peut apparaître
dans plusieurs classements avec une URI stable. L’accès à un descendant rend ses ancêtres visibles.

Dans **Galaris**, Goals ouvre la fiche de l’objectif ; les cycles se consultent depuis celle-ci,
sans liste ni recherche séparée dans Fichiers. Skills ouvre une modale avec `SKILL.md` en premier ;
les génériques sont groupés par catégorie et les personnels par agent. Contacts ouvre la fiche
consultable ou éditable selon les droits. Les travaux, rounds, tours vocaux et runs affichent leur
date de création quand elle existe. Le sélecteur commun de ressources permet sélection multiple,
retrait des choix et aperçu en plein écran sans modifier la sélection.

**Connaissances → Fichiers** permet de choisir un agent géré puis parcourir son système de
fichiers virtuel : racines, répertoires, fil d’Ariane, remontée au parent, grille et miniatures.
La liste se complète au défilement ; après erreur, Réessayer conserve les éléments déjà chargés.
Actualiser relit le répertoire. Changer d’agent retire les fichiers précédents et ferme leurs
aperçus. Sur mobile, **Afficher les emplacements** ouvre l’arborescence. Les éléments cachés
sont masqués ; les schémas sans listing de racine ou sans continuation signalent cette limite.
Documents, travaux, Datasets et échanges ouvrent leur vue métier ; les autres fichiers proposent
leur lecteur ou téléchargement, sans copie persistante ni droit supplémentaire.

La racine **`file://`** regroupe fichiers internes indépendants et pièces jointes accessibles,
une seule fois par identité. Elle exige les droits du propriétaire ou du domaine qui retient
le fichier ; Console n’apparaît que pour une connexion active et reste confinée au home SSH.
**Renommer** modifie le nom complet des fichiers internes autorisés et PJ, avant ou après leur
envoi, depuis Chat, Documents, Process ou Fichiers. Le nom commun est relu dans toutes les vues,
aperçus et téléchargements ; UUID, URI, octets et références restent stables. Les références
externes n’offrent pas cette mutation du registre interne.

Sources : [parcours Fichiers](../user/files.md), [registre interne](../dev/file-storage.md).

Les menus au clic droit, **Maj+F10** et **⋮** proposent aussi renommage et suppression des
fichiers et répertoires externes lorsque le fournisseur et les droits le permettent, notamment
Console, Nextcloud et Samba. Les racines sont protégées ; un renommage n’écrase pas une cible
existante. Une suppression de répertoire confirmée inclut son contenu et ramène au parent si
nécessaire. Depuis `file://`, seuls les fichiers indépendants sont supprimables : les pièces
jointes conservent les règles de leur domaine. Une erreur conserve la possibilité d’actualiser
et de vérifier ce qui reste avant de réessayer.

Source : [droits et mutations des fichiers](../../../back/app/file_share/tests/test_browser_mutations.py).

### Lire et modifier les ressources

- Découvrir les schémas et leurs capacités avec `file_schemes`.
- Lister une collection, consulter taille, type, nom et capacités d’une ressource.
- Rechercher des noms ou du contenu ; le provider Memory applique sa recherche hybride.
- Lire le texte par pages avec un curseur, ou des données binaires bornées lorsque nécessaire.
- Créer un fichier texte/binaire, remplacer son contenu, ajouter du texte ou modifier une plage.
- Copier entre providers, renommer/déplacer et supprimer là où ces opérations sont prises en charge.
- Utiliser une destination collection en conservant le nom source ; l’écrasement reste explicite.
- Ajouter une pièce jointe à un document et supprimer une pièce jointe avec son droit d’édition.
- Exporter une projection métier en la copiant vers un provider inscriptible.

Pour les documents HTML, les pages et offsets correspondent à des **blocs complets**. Une modification
utilise la révision lue au préalable. Pour un Dataset, la lecture pagine en caractères et
l’édition utilise les lignes JSON réelles ; chaque mutation valide le résultat complet. `file_append` reste une concaténation
de texte, soumise à cette validation ; l’ajout d’une entrée de collection par une application utilise
le SDK Dataset. `file_create(path="data://", content=..., name=...)` crée un Dataset et exige le
JSON complet dans `content`. Les Documents HTML se créent séparément dans `document://`.
Pour les autres fichiers, le format et les unités sont ceux du
provider. Les snapshots métier sont en lecture seule ; leur modification passe par les commandes
métier. La suppression d’une mémoire ou d’un document utilise l’oubli métier, pas un `file_delete`
qui contournerait les protections.

`file_rename` modifie le titre des documents Texte/Données à URI stable, avec
`expected_lock_version` obtenu par `file_info`. Corps, révisions de contenu, pièces jointes et droits
sont conservés. Les fiches Contacts sont une exception administrée aux projections métier en
lecture seule : leurs champs autorisés se modifient avec un `expected_etag`, uniquement pour l’agent propriétaire.

Sur `document://`, `file_search(mode="name")` recherche titres et noms de fichiers avec
pagination et ACL, en retournant des métadonnées compactes sans extraits du corps ni chargement
du modèle d’embeddings. Les modes texte et sémantique conservent la recherche de contenu ;
`memory://` conserve son rappel hybride dans tous les modes.

Sur l’URI exacte d’un fichier documentaire, les modes texte et sémantique proposent aussi la
[recherche de passages RAG](#document-rag). Ils ne changent
pas la sémantique de recherche des collections ni les droits du provider.

### Convertir une ressource en PDF ou une page en image

Une demande de conversion dans le Chat passe par un travail disposant de l’outil approprié.

`file_to_pdf` produit un vrai PDF à partir d’images matricielles, de documents Office ou
OpenDocument, de RTF, HTML, SVG, Markdown et de textes ou données textuelles pris en charge.
Un PDF existant est validé puis copié sans réencodage. La conversion n’exige ni modèle IA ni
Console : elle lit l’URI autorisée et publie dans une destination inscriptible explicite,
sans modifier la source ni écraser un fichier existant. Le résultat expose URI, pages et
avertissements. Le HTML est rendu sans scripts ni ressources externes ; les feuilles de calcul
suivent leur mise en page imprimable. Les limites comprennent 64 Mo en entrée et sortie,
8 Mo de texte, 100 images/frames et 2 000 pages.

`image_from_pdf` rend une page physique, numérotée à partir de 1, en PNG fidèle, sans inférence
ni OCR. La source est limitée à 64 Mo ; le rendu conserve la page entière, à 144 dpi au plus
et 3 000 pixels sur le plus grand côté. Il fournit les dimensions et le nombre de pages.
Ces conversions permettent notamment de satisfaire le MIME d’une entrée Process sans demander
une manipulation manuelle. Une sélection de page ambiguë reste à clarifier. Les convertisseurs
sont isolés et bornés ; l’annulation attend leur arrêt avant de nettoyer les temporaires.

Sources : [conversions et droits des ressources](../architecture/flows/media-resources.md),
[conversion PDF](../../../back/app/file_share/mcp.py), [page PDF en image](../../../back/app/image/mcp.py).

### Partages Samba et Windows

Le bridge **Samba / SMB 2–3** expose les fichiers d’un serveur, d’un partage ou d’un sous-dossier
sans montage de disque. Un Service de partage de fichiers configure `base_url` sous forme
`smb://serveur[/partage[/dossier]]` ; la connexion porte le login, le mot de passe et l’option
de chiffrement SMB 3. Le backend doit joindre le serveur, généralement sur TCP 445.
L’agent utilise les URI du code exact du Service et les fonctions génériques `file_*`, sans recevoir
l’adresse SMB ni les identifiants. La signature est exigée ; les droits du compte distant restent
appliqués à chaque accès.

Une racine serveur énumère les partages disque accessibles par SRVSVC authentifié ; si ce service
manque, une racine de partage explicite est nécessaire. Le bridge propose listes paginées,
recherche par nom ou petits textes UTF-8, lectures bornées, création, remplacement, ajout, édition,
copie, déplacement et suppression de fichiers. L’indexation standard peut être exclue, limitée aux
URI connues ou récursive. Les éditions vérifient l’`etag` sous verrou ; un conflit exige une relecture.
Un transfert entre partages copie puis supprime sous précondition de version, en signalant une
suppression refusée. Une coupure pendant un remplacement peut laisser un contenu partiel ;
les mutations ne sont pas rejouées automatiquement.

Les partages et dossiers ne sont ni déplacés ni supprimés par ce bridge. DFS, points de reparse,
SMB 1, accès invités, Kerberos et liens publics ne sont pas proposés. Les listes sont bornées à
500 résultats par page et 10 000 entrées par dossier. Grav a été retiré des services proposés ;
les anciennes configurations Grav sont refusées comme service inconnu.

Sources : [parcours Samba](../user/samba.md),
[contrats du bridge](../../../back/bridge/samba/file_share.py),
[garanties d’accès et de version](../../../back/bridge/samba/tests/test_file_share.py).

### Catalogue privé et indexation durable des fichiers

Le paramètre **Indexation des fichiers** choisit Désactivée, **Uniquement les fichiers déjà connus**
(défaut des providers compatibles), ou découverte récursive si disponible. Les valeurs globales,
surcharges et valeurs imposées suivent les paramètres ordinaires des Services. Nextcloud permet
la découverte ; Console et AFFiNE se limitent aux URI connues. Mail indexe les messages `INBOX`
autorisés et leurs pièces jointes après lecture, en mode URI connues.
Les pièces jointes Messenger rejoignent le catalogue à la réception ou à l’import d’historique.

Les listes et recherches autorisées projettent immédiatement fichiers et répertoires rencontrés
en fiches Memory privées, recherchables par nom, URI et métadonnées. Dream découvre ensuite
une page directe de répertoire par tour, au plus 500 entrées, sans LLM, avec une frontière durable,
des reçus et des reprises. Le reparcours est hebdomadaire le lundi à minuit dans `TZ` par défaut ;
les choix quotidien et désactivé sont disponibles. Les échéances manquées sont rattrapées sans
dupliquer un parcours actif. Les URI connues sont vérifiées sans explorer le provider.

Dream calcule le **SHA-256 des octets complets**, indépendamment de la limite d’analyse de 32 Mio.
Les copies identiques d’un même agent partagent une fiche, leurs descriptions et plusieurs
emplacements, y compris entre stockage et messagerie. Les titres personnels, notes, relations
et sources sont préservés. Une copie modifiée change de fiche ; la suppression d’un emplacement
n’efface pas les autres. L’identité reste isolée entre agents et chaque accès revalide sa source.
Les métadonnées techniques restent séparées du texte descriptif.

Une connexion désactivée ou reconfigurée retire ses anciennes projections des recherches.
Seules les listes complètes et les suppressions prouvées établissent une disparition ; une
source inaccessible ou une page tronquée ne justifie pas un effacement. Les observations
échouées sont réparées sans rejouer l’opération externe. Dans **Préférences → Fichiers**, un humain
peut lancer un parcours admissible, voir sa couverture partielle, l’annuler et relancer les
réparations. Les diagnostics terminaux sont conservés 30 jours. Les options médias Dream
enrichissent les descriptions sans écraser les notes personnelles ; les répertoires ne sont pas résumés.

L’indexation possède ses droits de lecture et de commande propres, sans exiger l’accès à Dream
ni à l’explorateur.

Sources : [réglages et parcours](../admin/service-administration.md),
[catalogue, couverture et droits](../../../back/app/memory/tests/test_file_catalogue.py),
[identité des copies](../../../back/app/memory/tests/test_file_identity.py).

### Transfert transparent et matérialisation

Un outil d’image, de transcription ou de messagerie reçoit directement l’URI source. Galaris effectue
le transfert nécessaire, avec limites de taille/durée et nettoyage. Si une bibliothèque exige un
fichier local, le temporaire serveur n’est ni une ressource durable ni un chemin donné à l’agent.
Les gros fichiers ne sont pas injectés intégralement dans chaque message du modèle.

Une copie persistante est créée seulement lorsqu’elle fait partie du travail demandé. Sans console
active, l’agent conserve les URI des services disponibles ; il ne dispose pas implicitement d’un
répertoire local de secours.

Lors d’une copie avec staging, un refus du téléchargement source précède tout upload : le harnais
peut le restituer comme rejet sans effet sur la destination, puis laisser l’agent corriger sa source.
Après début d’upload, ou pendant un transfert direct, une erreur peut laisser une issue inconnue
qui interdit le rejeu aveugle. Le temporaire est nettoyé dans les deux cas. Les transports SFTP
créent les parents manquants après résolution des chemins et conservent le confinement au home ;
une réponse perdue après publication par renommage reste une issue incertaine.

Le transport de fichiers **AFFiNE**, lorsqu’un Service connecté le configure, permet de lire les
métadonnées, télécharger et copier les blobs d’un workspace, ou d’y téléverser un fichier.
La référence utilise le code du Service, le workspace et la clé du blob, y compris les préfixes
`blob/` ou `blobs/` issus d’exports. Le type MIME et la taille proviennent de la réponse distante ;
une extension peut compléter le nom lors d’une copie sans changer l’URI d’origine. Les accès
refusés et les limites de téléchargement restent contrôlés. Une page HTML d’accueil renvoyée à
la place d’un blob est refusée ; une véritable pièce jointe HTML reste lisible. Ce transport ne
constitue pas une synchronisation générale des pages AFFiNE.

Sources : [transport AFFiNE](../../../back/app/file_share/bridges.py),
[garanties de lecture et de copie](../../../back/app/file_share/tests/test_affine_blobs.py).

Nextcloud utilise les préconditions de version pour les remplacements et suppressions, et refuse
l’écrasement implicite. Une source modifiée pendant un déplacement inter-provider n’est pas
supprimée ; le résultat indique que seule la copie a abouti. Les opérations génériques ne
suppriment ni ne déplacent les dossiers Nextcloud. Voir les
[garanties Nextcloud](../architecture/flows/media-resources.md).

### Aperçus et visionneuses

Les conversations et documents partagent des composants pour images, PDF, audio, vidéo, HTML,
Markdown, code, texte et 3D.
L’utilisateur peut ouvrir les aperçus, utiliser les commandes de lecteur/zoom disponibles et
récupérer l’original. Une pièce jointe HTML interactive s’ouvre dans une surface isolée ; une
application écrite directement dans un document HTML s’affiche à sa place dans l’éditeur,
avec sa propre isolation.
Un format non interprété reste téléchargeable.
Les documents Office et tableurs peuvent recevoir une miniature de leur première page imprimée,
sans analyse IA, OCR ni extraction du document complet. Ils restent **téléchargeables sans
visionneuse plein écran**. Les fichiers audio disposent d’un lecteur intégré à leur aperçu.
Les SVG utilisent un rendu vectoriel pour leur miniature.

Les fichiers de code, y compris scripts avec shebang, restent des octets inertes : coloration,
copie et téléchargement n’exécutent pas la source. Leur transport force texte/téléchargement,
`nosniff` et une politique sans scripts. HTML et SVG conservent leurs lecteurs isolés.
Les vidéos internes, Console, Samba, WebDAV/Nextcloud et AFFiNE utilisent les **plages HTTP
d’octets** pour une lecture progressive et le déplacement dans le média, sans téléchargement
complet ni plafond de l’aperçu téléchargé. HTTPS public le permet avec taille connue ; un serveur
sans support de plages peut exiger la relecture des octets précédents. Les codecs restent ceux
du navigateur, les autres providers gardent leurs limites habituelles et les accès restent contrôlés.

Dream prépare les miniatures admissibles et les ouvertures réutilisent le dérivé autorisé.
Les miniatures serveur utilisent **WebP sans perte**, au plus **320 × 320 pixels**, avec
proportions et transparence préservées, dans un cache durable réparti en sous-répertoires.
Les fichiers indexés conservent leurs dérivés par version ; les documents ont une seule
miniature courante. L’absence de miniature ne bloque ni l’ouverture ni le téléchargement.

Les pièces jointes Markdown sont reconnues par leur extension ou leur type MIME et présentées
avec titres, listes, tableaux et blocs de code. Les scripts incorporés ne s’exécutent pas dans
ce rendu. Les sources et textes conservent leur indentation dans un éditeur en lecture seule,
avec coloration lorsque le langage est reconnu, copie et téléchargement des octets d’origine.
Ces lecteurs peuvent passer en plein écran ; fermeture, réouverture et changement de contexte
ne permettent pas à un chargement ancien de remplacer la ressource actuelle.

La visionneuse **3D** accepte GLB, glTF autonome, OBJ, STL et PLY. Elle propose rotation, déplacement,
zoom, recentrage et plein écran, à la souris, au clavier ou au toucher. Les miniatures sont produites
à la demande et les ressources graphiques sont libérées après usage.

Ses limites sont 32 Mo et deux millions de sommets par aperçu. Elle ne joue pas les
animations, ne charge pas les dépendances externes d’un glTF, ne lit pas STEP/IFC/FBX et ne remplace
pas une application de CAO. Meshopt est pris en charge ; Draco/KTX2 ne le sont pas.

Sources : [façade et outils](../../../back/app/file_share/mcp.py),
[flux des ressources](../architecture/flows/media-resources.md), [aperçus 3D](../components/resource-previews.md),
[visionneuses](../../../front/core/util/resourceViewer.ts).

<a id="web"></a>
## 19. Recherche web et navigateur

### Recherche

L’outil `search_web` utilise le métamoteur **SearXNG** de l’installation. Il permet à l’agent de
chercher des informations avec une langue et un timeout configurables, puis d’exploiter les
résultats dans son travail. La recherche n’est pas une lecture interactive d’une page.

Les résultats partiels restent utilisables lorsqu’un moteur est indisponible ou qu’une entrée
est illisible, avec une indication de couverture dégradée. Un délai dépassé, un refus HTTP ou une
réponse invalide est distingué d’une recherche réussie sans résultat. L’attente réseau est
annulable et ne bloque pas les autres conversations.

La configuration SearXNG est montée par la composition de base, en développement comme en production.
La version du service est épinglée dans `compose.yaml` ; `make update` récupère les images
d’infrastructure avant la reconstruction et le redémarrage, dans les deux environnements.

### Navigation interactive

Le navigateur agentique s’appuie sur un sidecar Chromium. Chaque couple agent/travail reçoit un
contexte isolé et temporaire.

- Ouvrir une URL HTTP(S) et créer une session ; choisir un viewport pour examiner une présentation
  mobile ou desktop.
- Naviguer dans la même session, revenir à la page précédente et fermer la session.
- Lire le contenu accessible de la page, avec références stables des éléments et pagination.
- Cliquer sur un élément, remplacer le contenu d’un champ, soumettre, appuyer sur une touche ou
  un raccourci et faire défiler la page.
- Capturer une page entière en JPEG/PNG, avec découpage vertical borné pour les grandes pages.
- Voir les dimensions réelles et les limites de capture ; les blocs d’image peuvent être rendus
  même sans stockage local. Une console active permet les sauvegardes prévues par le contrat.
- Ouvrir un service de développement joignable depuis le sidecar lorsque la configuration de
  connexion et les permissions réseau l’autorisent, notamment Docker, le LAN ou l’hôte.

Le **réseau local est bloqué par défaut**. L’activer sur la connexion autorise une demande de
permission ; les filtres de domaines, ports et réseaux restent prioritaires. Sur une nouvelle
installation, **Sites publics autorisés** (`public_access_mode=allow`) permet les méthodes HTTP
et WebSocket publics sans accord par site, sans créer d’accord mémorisé ni ouvrir le réseau local.
Les installations existantes conservent leur choix ; un paramètre précédemment absent reçoit
`ask` à la mise à jour. En **Autorisation par site** (`ask`), les GET publics passent avec les
réglages par défaut, tandis que POST, PUT, PATCH, DELETE et WebSocket demandent un accord.
Accord et refus sont mémorisés par agent, type d’accès et origine (protocole/domaine/port).
**Toujours autoriser tous les sites** mémorise un accord web pour cet agent, pour les domaines,
protocoles, ports et chemins futurs, avec les méthodes configurées et WebSocket. Les filtres,
refus explicites et permissions distinctes du réseau local restent prioritaires. Supprimer cet
accord rétablit les demandes en mode `ask` ; les anciens accords limités à un site gardent leur portée.
Le mode `allow` ne lève pas un refus explicite ; revenir à `ask` ne crée aucun accord implicite.
L’action doit être retentée après réponse : un formulaire n’est pas resoumis automatiquement.
**Superviser → Permissions mémorisées** permet de consulter les questions et réponses, filtrer
par agent/décision et supprimer un choix pour faire redemander, dans le périmètre administrable
et avec les droits de connexion requis.

Les préférences **Navigateur** règlent la durée d’inactivité, le nombre maximal de sessions,
le délai des actions, le viewport et les limites de lecture et de capture. Une action en cours
ou déjà acceptée empêche l’expiration de sa session ; abaisser la capacité ne détruit pas les
sessions existantes. Une session expirée produit une erreur explicite sans rejouer l’action.

Les sessions expirent et ne constituent pas un profil personnel permanent de navigateur. Le
catalogue de fonctions exposées reste limité aux actions ci-dessus : il ne faut pas supposer une
API d’automatisation arbitraire simplement parce que Chromium est présent.

Sources : [outils navigateur](../../../back/app/browser/mcp.py),
[flux et limites](../architecture/flows/browser.md), [recherche](../../../back/app/services/mcp.py).

<a id="console"></a>
## 20. Console, environnement Linux et code source

La Console donne à un agent un environnement de calcul et de fichiers via **SSH/SFTP**. Elle peut
pointer vers l’exécuteur Debian embarqué ou une machine externe.

La création d’un agent utilisant le harnais interne provisionne son compte dans l’exécuteur
embarqué et active la connexion après vérification SSH/SFTP. Si l’exécuteur est indisponible,
l’agent reste créé avec une connexion inactive ; l’administrateur peut relancer le provisionnement.
Une connexion existante, même inactive ou externe, est conservée. Les autres harnais ne reçoivent
pas automatiquement cette console SSH.

### Configuration et administration

- Créer/configurer la connexion SSH : hôte, port, utilisateur dédié, clé privée, éventuelle
  passphrase, clé hôte épinglée et délais.
- Scanner la clé hôte, générer une clé de connexion et tester SSH, SFTP et le home.
- Provisionner explicitement un compte dans l’exécuteur embarqué ; le login suit le code de l’agent.
- Installer le helper `galaris-exec` sur une cible externe compatible après un test réussi,
  ou mettre à jour une installation ancienne, sans exiger les droits root ; la cible doit
  fournir Bash et Python 3.11 ou ultérieur.
- Voir la disponibilité et l’état de l’exécuteur ; lancer les actions de gestion prises en charge.
- Utiliser le terminal exposé par l’interface pour une console autorisée.

L’exécuteur embarqué conserve les homes et dépôts dans le volume de données de l’installation.
Les clés publiques et l’administration restent hors du home modifiable de l’agent. Une machine
externe peut être utilisée sans changer la logique du driver.

### Commandes courtes et longues

| Action | Fonctionnement |
|---|---|
| Exécuter et attendre | `console_exec` lance une commande dans le home autorisé et rend sortie, erreur et statut. |
| Démarrer une commande durable | `console_start` crée un run géré par `galaris-exec`. |
| Lire la progression | `console_poll` renvoie la nouvelle sortie depuis un curseur, avec une taille bornée. |
| Interagir | `console_write` écrit sur l’entrée standard d’un run. |
| Arrêter | `console_stop` arrête le groupe de processus concerné. |
| Diagnostiquer | `console_status` décrit la connexion et le support du mode avancé. |

Les opérations durables exigent le support du helper. Les fichiers sont accessibles par `console://`
et les fonctions `file_*`, avec un périmètre de chemin limité au home. La présence d’un terminal ne
confère pas automatiquement un accès administrateur à l’hôte Galaris.

### Reçus et récupération après perte de réponse

Le helper v2 conserve les reçus d’opérations identifiées avant leur envoi. Après perte d’une
réponse, la reprise interroge le même serveur et la même identité d’opération, au lieu de relancer
la commande. La détection privilégie un helper v2 disponible face à une installation utilisateur
v1. L’interface permet la mise à jour même si un ancien helper annonçait déjà un mode avancé,
puis vérifie la capacité réelle `operation_recovery_available`.

Un reçu `running` confirme le démarrage de `console_start`, mais ne termine pas une commande
`console_exec` interrompue. Les tests et builds longs utilisent `console_start` puis
`console_poll` avec le même identifiant. Sans reçu ni politique autorisant le rejeu, l’issue reste
bloquée ; une mise à jour du helper ne reconstruit pas les reçus manquants d’anciennes opérations.

Sources : [Console](../../../back/app/console/), [exécuteur embarqué](../components/ssh-executor.md),
[terminal](../../../front/app/console/).

### Dépôts Git et VS Code dans le Chat

Les dépôts s’ouvrent aussi depuis **Fichiers → Galaris → Dépôts de code**, dans l’éditeur plein écran,
avec `CODE_ACCESS` et les droits du dépôt. Dans Console, le menu d’un checkout ou worktree Git,
ou du fond de son répertoire ouvert, propose **Ouvrir dans l’éditeur de code** sans créer de discussion.
Fermer puis rouvrir conserve les fichiers non enregistrés dans le navigateur.

**Code source**, sous Documents dans le Chat, retrouve les dépôts présentés par `chat_repository_show`
et recherche les checkouts du home SSH si l’utilisateur possède la Console active. La découverte
reconnaît dépôts et worktrees, ignore liens symboliques et répertoires techniques/cachés et signale
les résultats partiels dans ses bornes de profondeur, nombre et délai. Cliquer vérifie à nouveau
le checkout et les droits puis associe le dépôt à la discussion. Une carte de dossier `console://`
peut ouvrir son dépôt ; un dossier non Git ou un éditeur indisponible affiche une erreur explicite.

Le panneau de travail ouvre **code-server / VS Code OSS** sur la même origine que Galaris,
alternativement au Document, avec le checkout réel de l’agent, ses changements non committés,
explorateur, diffs, extensions et opérations Git natives : branches, index, commit, fetch, pull,
push et rebase selon les droits. Le terminal isolé réutilise identité Git et clés de forge
autorisées du home de l’agent. En lecture seule, dépôt et métadonnées Git sont non inscriptibles,
sans clés de forge ni réseau. Le mode de confiance reste celui de VS Code.

Un dépôt possède une URI **`galaris://code/<uuid>`** et ses propres droits ; lien, conversation ou
gestion de l’agent ne confèrent pas cet accès. L’humain requiert aussi `CODE_ACCESS`. Les sessions
vérifient identité, autorisation et checkout, expirent et ferment les accès révoqués. Les personnes
et l’agent partagent fichiers et index, avec les conflits de sauvegarde natifs ; leurs buffers non
enregistrés et curseurs ne sont pas synchronisés. Un message transmet l’URI et branche/HEAD observés
côté serveur du dépôt affiché, sans fichier/sélection ni approbation implicite de commit/push.

Masquer le panneau, changer de discussion ou ouvrir un Document conserve iframe et onglets dans
la session. Une erreur conserve la fenêtre ; **Réessayer** renouvelle les droits. Une fenêtre de
récupération permet de retrouver le profil et de consulter l’ancienne fenêtre pour recopier les
brouillons. Les profils natifs conservent préférences et thème sans synchronisation automatique
avec Galaris. Les sessions ont une durée maximale de 24 heures, un bail inactif de dix minutes ;
le runtime borne les IDE actifs et profils conservés. L’aperçu Markdown natif reste limité sous Firefox.

La connexion Console permet de **déployer l’éditeur** après vérification SSH ; la mise à jour de
Galaris inspecte et met à niveau les éditeurs gérés des connexions actives, en conservant dépôts,
profils et droits. Une session ouverte empêche leur remplacement. L’administration peut archiver
et restaurer les profils ; les défaillances de mise à niveau produisent des diagnostics expurgés.
La disponibilité dépend du runtime installé sur l’exécuteur embarqué ou la Console externe.

Sources : [parcours code](../user/code-editor.md), [administration et maintenance](../admin/code-editor.md),
[contrats et droits](../../../back/app/code/tests/test_workspaces.py),
[bridge code-server](../../../back/bridge/code_server/).

<a id="medias"></a>
## 21. Images, audio, musique et vidéo

### Images : création, modification et analyse

Si OpenRouter refuse explicitement la résolution demandée, la génération réessaie une seule fois
avec la résolution par défaut, en conservant modèle, cadrage et images de référence. Le résultat
indique les dimensions réelles ; les dimensions demandées restent une préférence.

- Générer une image à partir d’une consigne avec le modèle image configuré.
- Modifier ou composer une image à partir de références jointes, fournies sous forme d’URI.
- Demander des dimensions préférées ; Galaris choisit une taille native prise en charge et
  conserve les dimensions effectivement rendues.
- Enregistrer le résultat dans un provider inscriptible puis le joindre ou le livrer.
- Décrire/analyser une image avec `image_read` et la ressource de vision configurée.
- Inspecter l’appel, son usage, son coût qualifié et les erreurs de génération.

La génération choisit les dimensions natives disponibles ; elle ne promet pas un redimensionnement
ou recadrage exact après génération. Les capacités d’édition et le nombre de références dépendent
du modèle. Les sources peuvent venir de la console, de documents, de messageries, de Mail ou du web
sans copie préparatoire par l’agent.

`image_read` conserve la description avant de rendre un succès. Pour une pièce jointe
documentaire active, elle enrichit le texte HTML de son compagnon Memory avec une révision et
la provenance agent/travail. Une description identique est idempotente ; les droits du document
sont revérifiés avant écriture. Une pièce jointe retirée mais conservée pour l’historique ne
peut plus être enrichie. Pour une autre URI, la description devient une mémoire privée stable
du couple agent/URI, sans partager la ressource source. Un échec de stockage fait échouer
l’outil, même si l’analyse visuelle a déjà été produite.

### Transcription de paroles et synthèse de contenus longs

`audio_transcribe` accepte une ressource audio, une ressource vidéo ou une URL YouTube publique.

L’argument facultatif `minutes` sélectionne les premières minutes : `2` pour deux minutes,
`0.5` pour trente secondes. Absent ou `None`, il traite toute la source. Une valeur doit être
finie et strictement positive. Les fichiers audio/vidéo sont découpés avant l’envoi au moteur
de transcription, sans modifier l’original. Pour YouTube, la sélection suit le début des
sous-titres ; une phrase chevauchant la limite reste entière. La synthèse éventuelle porte
uniquement sur la portion retenue.

Pour un fichier audio/vidéo, Galaris extrait la piste audio utile, la normalise avec FFmpeg, contrôle
ses limites et appelle le modèle de transcription dédié. Les contenus longs sont segmentés ; le
verbatim est conservé comme ressource et une synthèse hiérarchique évite de charger l’ensemble dans
le contexte de l’exécuteur.

Pour YouTube, le bridge récupère les sous-titres publics disponibles, manuels ou automatiques.
Ce parcours ne télécharge pas la vidéo et ne fabrique pas une transcription quand les sous-titres
sont absents. Il peut produire le même type de synthèse longue à partir du texte obtenu.

Les réglages distinguent les consignes de résumé de réunion et de vidéo, avec étapes de segment,
de réduction et de synthèse finale. Les URI du verbatim et du résumé permettent de relire le détail,
de préparer un compte rendu et de livrer les fichiers.

### Compréhension sonore et vidéo

Le Service **Multimedia** complète la transcription :

- `audio_listen` analyse sons, musique, instruments, ambiance ou événements audibles à partir d’une
  URI et d’une question ;
- `video_read` analyse une vidéo à partir de son URI et d’une consigne.

Pour `video_read`, `subtitles_uri` fournit facultativement un fichier SRT/WebVTT autorisé ;
à défaut, Galaris essaie une piste textuelle intégrée, puis la transcription audio du profil.
Le résultat sépare analyse visuelle et `transcript`, avec texte horodaté, langue, provenance,
statut et avertissements de couverture. Un extrait borné accompagne le modèle vidéo.
Les sous-titres incrustés ne sont pas extraits par OCR. Sans audio ou après échec de transcription,
l’analyse visuelle reste possible avec un diagnostic explicite ; un refus d’accès aux sous-titres
n’est pas contourné. Les appels de transcription ont leur comptabilisation LLM distincte.
Une URL de page YouTube relève d’`audio_transcribe`.

Ces usages disposent de modèles spécialisés dans le profil. Ils ne se confondent pas avec la
reconnaissance des paroles. La matérialisation actuelle des lectures Multimedia est bornée à
32 Mo et 20 minutes.

Le harnais interne peut aussi fournir les pièces jointes directement à un modèle compatible,
y compris celles de l’historique retenu. Cette lecture native respecte les capacités du transport,
les droits et son budget d’octets. Les outils spécialisés gardent leur utilité pour une analyse
explicite, une transcription durable ou un format non pris en charge par le modèle conversationnel.

### Générations longues

| Fonction | Production | Providers intégrés pour ce parcours |
|---|---|---|
| `sound_generate` | Bruitages et effets sonores | ElevenLabs, service sonore de SunoAPI.org |
| `music_generate` | Morceaux musicaux | Eleven Music, Lyria via OpenRouter, SunoAPI.org |
| `video_generate` | Vidéos | OpenRouter, Seedance via BytePlus LAS |

Chaque appel reçoit une consigne et une destination collection inscriptible. Les options prises en
charge dépendent du provider : durée, paroles, style, ratio ou résolution selon le cas. Les options
non supportées sont refusées.

Le lancement renvoie une **génération média durable** suivie avec `multimedia_get_run`, indépendamment
des processus métier : on peut continuer la conversation pendant son exécution. Le résultat
n’est réussi qu’après écriture des fichiers dans la destination. Les fichiers
finaux et leurs URI sont reliés au travail. Les callbacks sont authentifiés ; pour les providers
concernés, l’état est revérifié auprès de leur API.

Une clé d’invocation distingue la répétition de la même demande d’une nouvelle variation. Une
soumission à l’issue inconnue n’est pas relancée automatiquement. La publication actuelle est bornée
à quatre fichiers de 100 Mo chacun. Les coûts inconnus restent signalés comme tels.

L’API d’administration permet aussi de consulter les reçus de publication et de résoudre une
livraison incertaine : rattacher un fichier existant dont les octets correspondent à la sortie
conservée, ou autoriser une nouvelle écriture après constat explicite de son absence. La décision
et sa preuve sont enregistrées ; cette réparation ne soumet pas une nouvelle génération au provider.

Les fonctions avancées non exposées — par exemple certains remixes, personas et plans de composition
de providers — ne font pas partie de cette surface. La connexion Multimedia est créée active par
défaut ; les désactivations explicites sont conservées. Sans ressource compatible, la fonction
concernée reste absente du catalogue de l’agent.

Sources : [image](../../../back/app/image/mcp.py), [audio](../../../back/app/audio/mcp.py),
[Multimedia](../components/multimedia.md), [contrats Multimedia](../../../back/app/multimedia/mcp.py),
[YouTube](../../../back/bridge/youtube/).

<a id="mail"></a>
## 22. Courrier électronique

### Connecter et consulter une boîte

Le Service Mail utilise **IMAP et SMTP chiffrés**. La connexion porte l’adresse et le mot de passe ;
les hôtes, ports, sécurité, délais et limites peuvent être définis globalement et surchargés par
connexion si leur valeur n’est pas imposée.

Les agents autorisés peuvent :

- vérifier l’état de connexion et lister les dossiers ;
- rechercher des messages avec les filtres du contrat ;
- lire un message et son contenu par pages ;
- lire ou copier ses pièces jointes `mail://` ;
- envoyer un message avec destinataires, copies et pièces jointes ;
- répondre ou transférer un message ;
- changer des indicateurs, déplacer un message ou le mettre à la corbeille.

Une référence opaque identifie le message dans sa boîte et sa génération IMAP. Elle est refusée si
la boîte a changé d’identité, pour éviter qu’un ancien identifiant agisse sur un autre mail.

### Réception automatique

La consultation humaine est accessible dans **Fichiers → Mail** avec les droits Fichiers et
`MAIL_ACCESS` ou `MAIL_EDIT`. Elle parcourt la hiérarchie IMAP, y compris Envoyés, Archives et
Corbeille, avec objet, expéditeur, date et état lu/non lu, par lots de 50. Le lecteur pagine les
messages longs, ouvre les pièces jointes et télécharge l’original `.eml`. Le HTML devient du texte,
sans images distantes ni exécution. Cette lecture ne marque pas le mail comme lu, ne crée pas
de travail et n’autorise aucun traitement par l’agent ; recherche et mutations IMAP ne sont pas proposées.

Une connexion active relève l’INBOX selon son intervalle, 10 minutes par défaut. La première
activation établit une référence de départ sans transformer tout l’historique en travaux. Les
nouveaux messages sont journalisés puis, après autorisation de traitement, admis comme
**travaux dédiées**, avec déduplication et curseur
durable. Un changement de génération IMAP établit une nouvelle référence de départ.

Le journal entrant conserve d'abord les en-têtes. `mail_process` contrôle le traitement avant
lecture du corps, des pièces jointes et admission de la Work : par défaut, les adresses exactes
des Contacts de cet agent sont reconnues, les expéditeurs inconnus demandent l'accord humain.
Une règle explicite **Sur demande** s'applique à tous ; **Actif** accepte tous les expéditeurs,
**Bloqué** refuse le traitement. Un refus ne lit rien et n'ajoute pas de contact. Seule l'INBOX
exacte est admissible, sans ses sous-dossiers ; chercher ailleurs ne crée pas de réception.
Le [Journal des mails](../user/work.md) sépare **Réception** et **Envoi**, avec décisions,
erreurs et reprises. L'accord de traitement n'autorise jamais l'envoi d'une réponse.

**Toujours interdire le traitement des mails** bloque `mail_process` sur cette connexion, pour
tous les expéditeurs, sans lire les prochains corps ni créer de travail. La décision se modifie
ou se retire dans Permissions, indépendamment des autorisations d’envoi.

L’agent lit le mail par son outil. La fin du travail **n’envoie pas automatiquement sa réponse** à
l’expéditeur : un envoi SMTP est une action explicite. Les expéditeurs et destinataires observés
alimentent le répertoire de contacts selon les preuves de réception/envoi.

Dans le **Journal des mails → Réception**, ouvrez le message puis **Suivre le travail** pour consulter son résultat, ses attentes ou son erreur avec le droit de lecture des travaux. Si le travail automatique de réception devait utiliser un abonnement ChatGPT personnel, Galaris cherche un modèle admissible pour le même usage dans le profil de secours. La fiche de travail indique la bascule ou le réglage manquant. Pour modifier la fréquence de relève d’une boîte, réglez son intervalle en minutes dans la connexion. [Suivi du courrier entrant](../user/work.md)

### Préparer, approuver et envoyer

Un envoi, une réponse ou un transfert exige une clé d’idempotence. Le message complet est persisté
avant soumission : expéditeur, destinataires, objet, corps et pièces jointes.

La connexion peut imposer une **validation humaine**. Dans ce cas :

1. l’agent prépare le mail, qui passe en attente d’approbation sans contacter SMTP ;
2. le valideur humain désigné à la création consulte son contenu exact ;
3. il approuve cet envoi ou le rejette avec un motif facultatif ;
4. l’approbation envoie le contenu conservé, pas une nouvelle version générée entre-temps.

Seul le valideur figé sur le mail, avec les droits requis, peut décider. Modifier plus tard la
configuration de la connexion ne réattribue pas un mail déjà en attente.
Le valideur peut répondre dans son **chat privé** après inspection du contenu exact, ou dans
le journal des mails. Une notification indisponible reste traçable et peut être réessayée.
Les deux surfaces partagent les mêmes contrôles : des décisions concurrentes ne soumettent
pas deux fois le message à SMTP.

La page **Mails** affiche les envois en attente puis l’historique, avec filtre agent et recherche
sur expéditeur, destinataires, objet et corps. Le détail présente l’issue et le reviewer. Une coupure
SMTP ambiguë produit un état incertain ; une réconciliation peut rechercher le Message-ID dans
Envoyés sans rejouer aveuglément l’envoi.

Le serveur ajoute une signature indiquant que le mail a été envoyé par un agent IA via Galaris.
Les destinataires Bcc restent dans l’enveloppe SMTP, sans apparaître dans les en-têtes du message.
Si une personne est désignée uniquement par son nom, la recherche des contacts précède l’envoi ;
un résultat absent ou ambigu exige une précision.

Sources : [flux Mail](../architecture/flows/mail.md), [fonctions](../../../back/bridge/mail/mcp.py),
[validation et historique](../../../back/bridge/mail/router.py).

<a id="calendrier"></a>
## 23. Agendas, calendriers et rappels

Chaque agent dispose d’un **Agenda personnel** interne par défaut, sans compte externe.
Il peut y créer des rendez-vous et des rappels avec les fonctions `calendar_*` autorisées.
Les connexions optionnelles ajoutent CalDAV, Google Agenda, Microsoft 365 / Outlook,
Apple iCloud ou un abonnement iCalendar privé en lecture seule. Elles ne remplacent pas
le défaut personnel. Les paramètres et accords OAuth appartiennent aux connexions.

`reminder_minutes_before=0` programme une notification à l’heure de l’événement ; une valeur
positive demande une avance. Déplacer l’événement conserve son alarme relative ;
`clear_reminder=true` retire le rappel. Sans action particulière, un événement lance une
Work à son début. Les alarmes ou actions configurées remplacent ce lancement par défaut.
Les nouveaux agendas internes et synchronisés activent les lancements ; une désactivation
enregistrée reste conservée. Chaque occurrence possède son suivi, sans double admission.
Le travail peut ensuite lancer un Process. Seul son succès marque l'action comme traitée.

**Connaissances → Agenda** (`/calendar`, ancien lien `/connection/calendars` conservé) propose
les vues mois/semaine/jour/Planning, les récurrences et les lancements de WorkItems par événement
du périmètre géré, avec `CALENDAR_ACCESS` ou `CALENDAR_EDIT`. Le détail de travail
conserve ses droits propres. Les agendas sont privés à leur agent ; les fonctions MCP et les
identités de source sont recontrôlées à l’appel.

La couche **Mémoire** affiche les souvenirs datés, avec ouverture de leur fiche complète
et droits Memory. Elle ne programme aucune Work ni réservation. Les couches **Objectifs**
et **Mémoire** conservent leurs ressources d'origine. Les événements peuvent référencer un
contact privé de l'agent ; ce lien local n'envoie aucune invitation au fournisseur.

`app.calendar` possède le stockage, les événements, les reçus et le suivi. `bridge.calendar`
fournit le transport HTTPS borné et protégé contre les réseaux privés. Le contenu natif est
chiffré et édité sous verrou ; les anciens identifiants et historiques iCal restent conservés.
Les lectures et modifications utilisent la copie locale ; un outbox synchronise les écritures
sans écraser les conflits. `pending` ne signifie pas confirmation distante. Le contrôle de
synchronisation passe chaque minute et applique l'intervalle de la connexion : deux heures
par défaut, configurable de 1 à 8760 heures pour tous les agendas du même compte. Le journal
des tentatives et la synchronisation manuelle restent dans la fiche Agenda.
Les empreintes durables évitent les doubles travaux lors d’une reprise.

L’agenda gère les engagements datés et les rappels ponctuels. Goal conserve un résultat durable,
ses cycles de travail ; les consignes interdisent de dupliquer un cycle Goal
dans un rappel. Les travaux de calendrier ne modifient pas l’ordonnancement des objectifs.

Sources : [calendrier](../architecture/flows/calendar.md), [API](../../../back/app/calendar/router.py),
[fonctions](../../../back/app/calendar/mcp.py).

<a id="processus"></a>
## 24. Processus métier, n8n et webhooks

### Définitions et affectations

Un processus métier porte un workflow défini indépendamment des fonctions de ses activités.
Les workflows s’exécutent dans le moteur BPMN natif Galaris ou via n8n ; une fonction MCP, une génération média ou une opération
Lab, même longue et récupérable, conserve son état dans son domaine sans créer de définition ou
run Process. Le registre permet plusieurs moteurs simultanés, choisis par le Service de chaque
définition. Un autre logiciel exige un bridge installé conforme au contrat commun ; le
[guide des moteurs externes](../dev/process-engines.md) décrit cette intégration.

Un Process interne possède son BPMN, ses révisions, son propriétaire et ses droits dans Process.
Un Process externe référence un outil moteur et un identifiant de workflow, avec un libellé,
une description et une affectation à un agent. Ni définition BPMN ni données de run ne sont des Documents.

- Lister les moteurs/outils de processus et tester leur santé : joignabilité, authentification
  et support de l’annulation.
- Synchroniser les workflows du moteur, créer une définition et modifier/supprimer son affectation.
- Donner à un agent la découverte et le lancement de ses processus personnels.
- Déléguer la gestion des définitions et des runs de tous les agents via la portée `all` du service **Processus**.
- Présenter les processus affectés dans le contexte de l’agent pour qu’il puisse choisir un workflow
  existant avant de réinventer un traitement.

### Lancer et suivre un run

Le lancement accepte une entrée structurée, des fichiers référencés par URI et une clé d’idempotence
selon le contrat. Il conserve un snapshot d’entrée et crée un run avant l’appel distant. Les
fichiers sont accessibles au moteur via des références temporaires autorisées.

L’agent ou l’utilisateur peut :

- lancer un processus depuis un travail, une conversation, l’administration ou un calendrier ;
- obtenir immédiatement la référence du run, ou utiliser l’attente bornée admise par le parcours ;
- consulter statut, progression, événements, sortie, ressources et erreur ;
- actualiser l’état depuis le moteur ou rattacher une exécution externe identifiée ;
- demander une analyse du run, en conservant le diagnostic ;
- demander une annulation, réessayer selon les règles ou supprimer un run autorisé ;
- exporter le dossier de run et consulter les métriques d’exploitation ;
- retrouver le travail à l’origine et les appels LLM/agents provenant du workflow.

La page distingue l’attente de départ, le traitement, l’annulation en cours et les états terminaux.
L’annulation peut être pleinement supportée, au mieux ou indisponible selon le moteur.

Lors d’un remplacement de travail, l’arrêt des runs associés est coordonné. Un état terminal logique
avec possibilité de poursuite distante bloque le successeur ; une observation ultérieure peut
confirmer l’arrêt du run exact sans modifier sa sortie ni rejouer l’effet. Une erreur réseau ou
une référence distante absente conserve cette incertitude.

### Catalogue commun et conception des processus natifs

**Processus** réunit définitions internes et externes avec recherche, filtre de moteur, archivage,
agent pour les externes, tri et pagination serveur. Chaque ligne affiche description, dernière
exécution et compteurs d’exécutions actives ou en attente humaine, sous droits. Elle ouvre
l’éditeur ; sa flèche charge les runs à la demande. Les filtres, pages et dépliages sont conservés
pendant la session ; événements et reconnexion actualisent les sous-listes ouvertes.
**Intégrations** rassemble santé, compteurs, ajout externe et synchronisation n8n.
Dans tous les environnements, **Créer un processus interne** ouvre l’éditeur pour les utilisateurs
ayant le privilège `PROCESS_EDIT` ou `PROCESS_ADMIN`.

L’éditeur natif propose titre, description, propriétaire, partage et diagramme directement
manipulable : début/fin, ajout et insertion d’activités, liens et conditions, glisser des connexions,
réorganisation, zoom, plein écran et navigation clavier. Le dernier Fin, le Début, les doublons,
cycles bruts et nœuds inaccessibles sont protégés ou refusés. Les boucles sont structurées.
Les formulaires contextuels conservent leurs brouillons à la réouverture ; un JSON incorrect
bloque la sauvegarde. **Valider** contrôle le profil exécutable avant **Enregistrer**.

Les **acteurs nommés** organisent les couloirs humains et agents. Chaque acteur porte son type
et son affectation ; déplacer une activité ou réordonner un couloir conserve instructions et liens.
Les travaux sans agent imposé utilisent l’agent lanceur, sauf défaut de définition ou acteur affecté.
Un acteur humain utilisé exige un utilisateur actif ; un acteur inutilisé ne bloque pas le départ.
Le propriétaire peut partager lecture/écriture aux humains, agents et groupes, ou publiquement
dans l’application ; un transfert conserve l’ancien propriétaire en écriture. Un éditeur ne peut
pas repartager. Historique paginé, consultation, restauration confirmée et suppression d’un état
antérieur sont disponibles, sans modifier les runs existants ni proposer de lancer une ancienne version.

### Activités, variables et exécution native

Chaque activité possède un type explicite ; son placement dans un couloir ne le change pas.
L’affectation d’acteur et la méthode de traitement restent deux choix distincts. Un travail
peut utiliser l’exécution agentique, un appel LLM unique, du code isolé ou une réponse humaine.
Le mode LLM sélectionne un modèle texte et une inférence durable, sans Work, outil, retry de
sortie ni repli de modèle. La sortie structurée `{"output": {...}}` est validée puis intégrée
uniquement dans les variables de sortie déclarées. Les travaux agentiques et humaines gardent
leurs restrictions d’acteur ; code et inférence peuvent utiliser un autre acteur ou aucun.

Diagrammes, miniatures et aperçus de déplacement partagent la référence graphique : en-têtes
d’acteurs ardoise, couloirs alternés et couleurs de cartes par type d’activité, adaptées au thème
sombre. Les badges d’état de run restent distincts ; les libellés Vrai/Faux sont décalés des liens
et les nœuds IF conservent leur titre personnalisé. Voir le
[parcours des processus internes](../user/internal-processes.md).

Un **IF IA** choisit entre **Travail agentique** et **Inférence LLM**. Le premier garde agent,
outils et questions humaines. Le second utilise explicitement un modèle texte ou décisionnel,
avec uniquement les instructions et les données figées, sans Work ni outil. Sa sortie doit
respecter le contrat booléen ; une erreur n'est jamais interprétée comme Faux. Une inférence
déjà acquise est réutilisée après reprise ; un échec ne déclenche ni relecture payante ni
substitution automatique de modèle. Les coûts et l'annulation restent suivis dans le run.

| Capacité | Fonctionnement |
|---|---|
| Travail IA | Instructions, acteur agent, outils autorisés et résultat structuré validé ; les sorties sont remises avec `process_activity_complete`. |
| Travail humaine | Question transmise par Messenger à l’utilisateur affecté, dans le Chat ou son canal joignable ; pas de travail IA pour attendre sa réponse. |
| IF | Deux sorties True/False ; décision IA, Python isolé ou choix humain suivant le couloir, avec une seule branche retenue. |
| Branches parallèles | Plusieurs sorties activent les branches ; la convergence attend les prédécesseurs activés et ne démarre qu’une fois. Une branche IF écartée ne bloque pas la suite. |
| FOR / WHILE | Corps imbriqués, itérations suivies et reprise durable ; pas de cycle libre dans le graphe. |
| Appel de processus | Sous-processus avec ses entrées, sorties et données propres ; dernière définition enregistrée à l’admission, sans profondeur métier maximale imposée. |
| MCP / REST | Appel des outils/connexions existants, sous identité de l’exécutant ; arguments, réponse et erreurs conservés, autorisations MCP et credentials REST ordinaires. |
| Code | Python restreint via Monty dans un worker neuf, sans réseau, montages, objets hôte ni packages tiers ; phases de préparation, calcul et intégration. |
| Programme | Contrat `program_uri` utilisable seulement avec un exécuteur qualifié enregistré ; ce contrat ne rend pas exécutables tous les documents JSON. |

Le profil **`galaris.bpmn/v2`** déclare entrées et sorties du processus et de chaque activité :
nom unique, type, nullable/notnull et défaut facultatif. Types exécutables : int, float, string,
bool, Agent, File, User, Document, array et object récursifs. Omission, null, zéro, false et vide
restent distincts ; entiers exacts, bornes de taille/profondeur et doublons JSON sont contrôlés.
Une entrée invalide n’admet pas l’activité ; une sortie invalide n’est pas intégrée et n’admet
pas son successeur. Les mappings et expressions bornées préparent les valeurs locales ; les
objets externes ordinaires ne deviennent pas implicitement des enveloppes typées.
Les définitions historiques v1 gardent leur contrat ; leur conversion vers v2 est explicite.

L’agent recueille les entrées et lance le processus depuis le Chat avec une clé d’idempotence.
`process_prepare` conserve les valeurs et fichiers vérifiés dans un dossier
propre au participant, recherche les informations déjà accessibles et demande seulement les
éléments manquants. Une demande de lancement incomplète possède un run `waiting`, sans activité
démarrée ; sa complétude libère ce même run. Annulation et message sans rapport ne lancent rien.
Un retry technique retrouve le même run ; répondre à une activité ne déclenche pas un autre lancement.
Les pages servent à concevoir et suivre, sans formulaire de lancement manuel natif. Les activités
IA peuvent poser une question avec `process_activity_question` : leur travail existant attend puis
reprend avec la réponse corrélée, sans enfant d’attente. Une réponse déjà reçue reste acquise ;
une nouvelle question explicite possède une autre identité. Les messages ambigus demandent précision.
Seul l’utilisateur affecté peut remettre le résultat d’une tâche humaine ; réponse identique et
redelivery retrouvent le reçu, réponse différente ou tardive après annulation est refusée.

Chaque run fige définition, révision et graphe et possède ses variables dans Process et ses liens
de fichiers, **sans créer de Dataset ni de Document**. Les fichiers v2 gardent leurs URI source,
sans copie automatique entre activités ; les droits sont contrôlés à la lecture des octets.
Le moteur valide puis intègre atomiquement les sorties, préserve les changements disjoints et
signale les conflits. Les reçus techniques restent séparés des variables métier. Les droits et
révocations du processus s’appliquent aussi à ses runs et fichiers existants.

### Inspection, débogage et reprise des runs natifs

Chat, catalogue, Activité et liens internes ouvrent la **même modale de suivi**, avec le diagramme
figé et les activités actives mises en évidence. Le détail d’un nœud montre ses occurrences,
entrées/sorties, instructions et prompts réels, tentatives, retours d’outils, erreurs et liens
vers les travaux ou enfants. Les boucles et sous-processus s’ouvrent à la demande. Les données,
PJ téléchargeables/renommables, dernière activité, attentes, durée, tokens et coûts directs ou
inclusifs restent consultables ; les totaux partiels sont signalés quand des enfants sont invisibles.
Le coût facturé est distinct de la valeur d’inférence d’un abonnement. L’URI copiable est
`galaris://processes/runs/<uuid>`, également lisible par `file_read` dans Partage de fichiers.

Les vues ouvertes suivent événements, reconnexion et contrôle périodique pendant le run, sans
perdre la sélection ; fermer arrête ce suivi. **Pause**, **Reprendre**, **Pas à pas** et points
d’arrêt sont durables. Le pas admet une occurrence et laisse progresser ses descendants composites.
Les commandes réutilisent leur clé en cas de réponse perdue et contrôlent la révision ; elles
ne répètent pas un pas déjà acquis. Arrêter ferme les demandes humaines et attend confirmation
des travaux, enfants et opérations engagés ; un run arrêté ne se reprend pas.

Le moteur enregistre intentions, claims, retours et reçus d’intégration. Les branches lentes
ne bloquent pas les autres ; un résultat acquis se réintègre après interruption sans réémettre
l’effet. La première erreur arrête les nouvelles admissions et les branches actives, conserve
données et code d’erreur puis termine après arrêt confirmé. Un effet externe incertain exige
réconciliation ; aucun retry ni traitement de secours automatique ne le répète. Seul un calcul
pur isolé peut être recalculé après perte de résultat. Un nouveau lancement explicite depuis
un run terminal utilise ses entrées et la dernière définition, avec une nouvelle clé idempotente.
Les quanta et leases techniques ne sont pas des plafonds métier de durée, coût ou itérations.

Sources : [parcours natif](../user/internal-processes.md), [profils et moteur](../dev/native-processes.md),
[BPMN et activités](../../../back/app/process/bpmn.py),
[contrats exercés](../../../back/app/process/tests/test_native_bpmn.py),
[échanges humains](../../../back/app/process/tests/test_human_messaging.py),
[questions d’activité](../../../back/app/process/tests/test_activity_controls.py).

### Intégration n8n et reprise fiable

Dans **Préférences → Processus**, l’URL de n8n et sa clé API suffisent à préparer la connexion.
Les adresses dérivées sont affichées ; les options avancées permettent de les remplacer et de
configurer l’authentification des webhooks et callbacks. **Tester la connexion** enregistre les
réglages puis vérifie l’accès à l’API et à la liste des workflows, sans lancer de workflow.
Ce test ne qualifie pas l’exécution des webhooks ni les callbacks. Les secrets enregistrés restent
masqués ; un champ vide conserve sa valeur et une action dédiée permet de demander son effacement.

Le bridge n8n traduit le lancement, les snapshots et les callbacks vers le contrat Process. Les
callbacks sont authentifiés et idempotents ; un événement tardif ne remplace pas un résultat terminal.
Les travaux de soumission et de rafraîchissement sont bornés, suivis et récupérables.

Si un callback termine le run avant le retour de son lancement, ce résultat, son erreur éventuelle
et son identité distante restent conservés, même si la réponse de lancement est perdue ou arrive
en retard. Deux découvertes concurrentes d’une même exécution retrouvent un seul run ; une collision
avec un autre workflow est refusée.

Les appels de modèles ou d’agents effectués par n8n peuvent être corrélés au run, pour relier coût et
activité au workflow. Une fin de processus peut réveiller un travail en attente ou notifier la
conversation d’origine. Des définitions/résultats admissibles sont projetés dans Memory.

L’exploitation expose les départs en attente, les runs anciens encore actifs, les échecs récents et
la rétention séparée des snapshots bruts, événements, sorties et runs.

### Webhooks génériques

Le module Webhook ne publie aucun endpoint générique de création de travail. Les entrées externes
disponibles passent par les intégrations dédiées : callbacks Process, canaux de messagerie et
API authentifiées. Les callbacks des bridges conservent leurs propres contrôles ; les messages
conversationnels sont normalisés et admis par Messenger.

Sources : [Process](../../../back/app/process/router.py), [contrats](../../../back/app/process/schemas.py),
[flux](../architecture/flows/process.md), [n8n](../../../back/bridge/n8n/),
[webhook](../../../back/app/webhook/router.py), [exemple n8n](../n8n/README.md).

<a id="lab"></a>
## 25. Lab IA et évaluation

Le Lab évalue les mécanismes réellement utilisés par Galaris. Il distingue la variable testée,
le contexte propre à l’item, les paramètres communs au jeu, la sortie du candidat et son jugement.

### Mécanismes évaluables

| Lab | Entrée principale | Ce qui est évalué |
|---|---|---|
| Dispatcher | Demande et politique effective du harnais | Route/effort parmi les couples disponibles et langue ; décisions déterministes et motifs locaux inspectables |
| Planner | Objectif | Plan ou besoin de clarification |
| Détection des sujets | Séquence de messages | Sujet affecté à chaque message |
| Extraction mémoire | Échange ou compte rendu de travail | Décision CREATE/LINK/IGNORE et connaissances retenues |
| Apprentissage | Issue d’exécution et preuves | Leçons/procédures étayées |
| Suivi de Goal | Résultat et preuves d’un cycle | Choix natif `CONTINUE`/`STOP`, sans génération de suivi ni repli texte |
| Exécuteur de travaux | Demande | Réponse et appels d’outils |
| Exécuteur conversationnel | Sollicitation courante | Réponse et actions |
| Exécuteur vocal | Sollicitation transcrite | Réponse orale et actions |
| Analyse de travaux | Dossier d’exécution | Diagnostic structuré |

Les bancs d’exécuteurs peuvent limiter le catalogue aux capacités déclarées du cas, avec
schémas natifs et réponses d’outils simulées propres à chaque observation. Les écritures
simulées peuvent être relues ; un refus injecté reste prioritaire. La référence conserve ses
`outcome_checks` hors du contexte candidat : actions requises ou interdites, bonne ressource,
révision, ordre, faits à préserver, JSON exact et budget d’appels. Un récit convaincant ou
une bonne note du juge ne compense pas une action requise manquante ou refusée.
Les corpus synthétiques FR/EN couvrent aussi décision humaine manquante, décision déjà
enregistrée et transfert vers d’autres formulations. Ces simulations ne prouvent ni un effet
persistant réel ni la généralisation du modèle.

Sources : [corpus et protocole](../dev/lab-reference-corpus.md),
[contrôles de résultat](../../../back/app/lab/tests/test_executor_outcomes.py).

### Campagnes de processus natifs

Le Lab propose aussi des **campagnes de processus réels** dans son espace Processus, distinctes
des dix mécanismes d’évaluation IA. Un agent peut créer un Dataset privé d’entrées entièrement
synthétiques avec sorties exactes attendues facultatives, ou générer **1 à 20 cas** depuis le
contrat d’entrée du processus avec le modèle Lab. Le Dataset de campagne est un document
Données JSON `data://` de la bibliothèque commune, avec ses propres droits et révisions.
Il est réutilisable ; la définition BPMN et les données de chaque exécution restent dans
Process, indépendamment de ce jeu d’entrées.

Lancer une campagne admet de vrais runs, avec la dernière définition enregistrée à chaque
admission : appels externes et effets métier peuvent donc se produire, sans mocks automatiques.
Chaque cas conserve référence d’exécution, entrées, résultat, durée, coût et contrôles exacts
disponibles. Les droits de lancement sont revérifiés ; clés idempotentes et reçus évitent les
doublons. L’inspection est paginée et l’annulation demande aussi l’arrêt des runs déjà admis,
y compris si la campagne a échoué. Ces contrôles ne prouvent pas à eux seuls la qualité métier
d’un processus pour toutes les entrées.

Sources : [campagnes Process du Lab](../../../back/app/lab/process_evaluation.py),
[fonctions dédiées](../../../back/app/lab/mcp.py),
[preuves d’exécution](../../../back/app/process/tests/test_native_bpmn.py).

### Jeux et cas des mécanismes IA

- Créer, nommer, modifier et supprimer des jeux de tests propres à un mécanisme.
- Définir les paramètres communs : consignes, ressources, catalogue, corpus, limites et rubrique.
- Utiliser les éditeurs adaptés, recherche de paramètres, rubriques dépliables et édition JSON
  pour les valeurs structurées.
- Créer un item, le nommer, fournir sa variable, son contexte et son attendu.
- Capturer un travail, un round, un tour vocal ou une séquence de messages avec leur provenance.
- Voir les écarts entre paramètres de la source et ceux du jeu avant import ; les confirmer crée
  le cas à revoir selon le contrat, sans cacher la configuration source.
- Conserver l’historique propre à chaque item, y compris clarifications et médias quand ils font
  partie du mécanisme.
- Prévisualiser l’entrée résolue et les consignes réellement utilisées.
- Demander au modèle du Lab de proposer un attendu, puis le revoir ; la proposition ne constitue
  pas une validation humaine automatique.
- Dupliquer, modifier, retirer et restaurer les cas selon les opérations disponibles.
- Séparer les rôles de jeux **Travail**, **Validation** et **Réserve** ; catégoriser les items
  (nominal, ambiguïté, contexte incomplet, multilingue, robustesse, sécurité, incident réel,
  alternative valide).

Un cas incomplet reste brouillon. Une capture qui ne permet pas de séparer correctement l’objectif
et son contexte n’est pas arbitrairement présentée comme prête. Un tour sans transcription ne
constitue pas un cas vocal exploitable tel quel.

Le chargement initial précède la création automatique d’une expérience : une réponse encore
attendue ne doit pas faire considérer une expérience existante comme absente. Le Lab Dispatcher
capture la politique effective du provider et utilise les mêmes couples route/effort que le
runtime, dont le choix déterministe lorsqu’un seul couple
subsiste. Ses jugements suivent le contrat de production.

### Générer des jeux synthétiques contextualisés

Les **dix labs** proposent une génération de jeu synthétique : choisir son nom, le modèle
générateur, la langue, **1 à 20 cas**, les catégories et les situations ou contraintes métier.
Le formulaire explique les points testables du mécanisme ; il faut prévoir au moins un cas
par catégorie demandée. Le modèle propose paramètres communs, variables, contextes et références.

Si un jeu est sélectionné, l’option **Reprendre le contexte du jeu**, activée par défaut, conserve
ses paramètres enregistrés, corpus, outils, configuration d’algorithme et consignes. Ses cas ne
sont pas copiés. Le nouveau jeu conserve la référence et la révision du contexte utilisé ; une
révision dépassée est refusée. Désactiver l’option permet de générer un environnement fictif distinct.
Les modifications non enregistrées du jeu source doivent donc être sauvegardées auparavant.

Les situations sont adaptées au mécanisme : continuité et reprises de sujets, faits et corpus
mémoire, dépendances d’un plan, preuves d’apprentissage ou de diagnostic, cycles d’objectif,
historique conversationnel, délégation ou interruptions vocales transcrites. Les références
doivent respecter les outils et leurs réponses simulées, sans transformer un échec configuré
en succès attendu. La génération n’importe pas de conversations ou de travaux réelles.

Le jeu complet est validé avant enregistrement : un cas invalide ou une erreur fournisseur ne
laisse pas de jeu partiel et préserve les jeux existants. Tous les nouveaux cas restent **brouillons**,
à relire, corriger et enregistrer pour participer aux benchmarks. La provenance conserve modèle,
consignes et coût de génération. Fermer et rouvrir la fenêtre permet de retrouver une génération
en cours ; changer de lab ne déplace pas son résultat vers un autre mécanisme.

### Exécuter et comparer

Le candidat et le juge sont choisis séparément. Le lancement fige les items prêts, les paramètres,
les modèles et les données nécessaires à la comparaison.

Les labs **Dispatcher**, **Détection des sujets** et **Extraction mémoire** acceptent également
les candidats Décision. Pour les deux derniers, le modèle texte Dream nécessaire aux rédactions
est figé avec le candidat spécialisé et son empreinte. Un changement ultérieur de profil ne
redirige pas l’essai ; un modèle figé devenu incompatible fait échouer le candidat. Le **repli
texte du candidat spécialisé est désactivé**, afin de ne pas attribuer au modèle Décision le
résultat d’un autre candidat. Inversement, un candidat texte n’utilise pas implicitement le
modèle Décision courant. Le coût inclut les décisions et les rédactions réellement nécessaires.

La **première passe** exécute les cas et publie les sorties et contrôles objectifs. La **seconde
passe** juge ces sorties. Le candidat ne reçoit jamais l’attendu ; le juge le considère comme un
exemple et examine les contraintes, afin d’accepter plusieurs réponses valides.

Le détail présente sorties, scores par dimension, justifications, contrôles, échecs critiques,
cas non jugés, couverture, coûts et temps. Les entrées/références et données brutes restent
consultables. Une analyse narrative optionnelle résume la campagne sans réécrire les scores.

La **cohérence** de chaque résultat est visible en pourcentage dans la liste. La cohérence moyenne
est la moyenne arithmétique des scores disponibles, toutes répétitions confondues, accompagnée
du nombre d’évaluations notées sur le total prévu. Un score de 0 % compte ; une note absente est
exclue, sans être remplacée par zéro ou par une similarité. Filtrer les lignes ne change pas
cette moyenne. Les critères restent propres au mécanisme. Les aperçus textuels des items retirent
les balises HTML pour la lecture, tout en conservant les entrées originales dans l’éditeur et les tests.

- Annuler en conservant les résultats publiés.
- Reprendre les items restants avec le snapshot figé.
- Rejuger les sorties conservées dans une nouvelle campagne, sans rappeler le candidat.
- Consulter les campagnes précédentes et comparer les résultats sur le même périmètre.
- Répéter chaque item de **1 à 20 fois**, puis lire taux de réussite, jugements disponibles,
  moyenne, extrêmes et dispersion.
- Fixer un budget optionnel couvrant candidat et juges ; l’admission s’arrête au montant enregistré,
  sans effacer les résultats déjà obtenus. L’analyse narrative facultative est séparée.

Une campagne « terminée » n’implique pas que tous les cas sont réussis. Une panne du juge laisse
la note absente, et une violation critique peut interdire un verdict de réussite. Les répétitions
mesurent la stabilité sur ces cas, pas la généralisation à toute situation.

**Bilan des coûts** couvre toutes les observations, échecs payants et nouvelles tentatives,
en séparant candidat et juge et en incluant les rejugements. Les appels payants de workers ayant
perdu leur lease sont réconciliés sans recompter les preuves publiées. Le coût candidat par
réussite vérifiée du benchmark reste inconnu si l’exécution, la vérification ou les preuves de
coût sont incomplètes, ou sans réussite vérifiée. Médianes et écarts de coût excluent les montants
sans provenance exploitable. Les coûts historiques ne sont pas recalculés ; réussir le benchmark
ne prouve pas des effets métier réels.

Les cas d’exécution de travail et de conversation peuvent aussi porter des contrôles déterministes
de résultat, cachés au candidat : appels distincts et arguments requis, ordre, effets interdits,
limites d’appels et faits/références exacts. Des corpus synthétiques FR/EN exercent les décisions
humaines, le choix des capacités et le transfert à d’autres missions. Ces contrôles examinent
les actions simulées enregistrées, sans prouver un effet externe réel.

Sources : [contrôles de résultat](../../../back/app/lab/executor_outcomes.py),
[garanties des exécuteurs synthétiques](../../../back/app/lab/tests/test_executor_outcomes.py),
[garanties du bilan des coûts](../../../back/app/lab/tests/test_cost_report.py).

### Comparaisons avant/après et régressions

Les dix labs proposent une comparaison entre évaluations, y compris de jeux distincts, pour
étudier un changement de modèle, prompt ou paramètres. Les entrées, références et répétitions
identiques sont appariées ; les réponses, contrôles, jugements, coûts et durées se lisent côte
à côte, ou empilés sur mobile. Le bilan porte sur les runs complets, indépendamment de la page.
Une ambiguïté d’appariement, même hors de la page affichée, ou une configuration incompatible
empêche un bilan de progression trompeur. Les cas incomplets et jugements absents restent explicites.

**Régressions à examiner** retrouve les nouveaux échecs critiques et les passages réussi → échoué
sur tout le run, ainsi que les écarts par critère commun. **Délai, coût et qualité** présente
les médianes et effectifs appariés, dont la première sortie de texte ou d’outil observée par le Lab,
hors file d’attente et juge. Le corpus synthétique FR/EN comporte douze scénarios par langue,
également joués avec le prompt voix : moyens connus ou inconnus, refus antérieur, demande mixte,
interdiction vérifiée, choix humain, priorité Process et lectures bornées complètent les cas simples.
Les oracles examinent appels et reçus simulés ; les réponses et objectifs transférés nécessitent
aussi une revue sémantique. Cette campagne de prompts n’exerce ni STT/TTS ni effets métier réels.
Les valeurs manquantes ne valent pas zéro. Une comparaison ne lance aucune inférence, ne modifie
pas la production et ne prouve pas de supériorité statistique ; elle doit être relancée après de
nouveaux résultats ou jugements.

Sources : [parcours avant/après](../user/lab-ai.md),
[protocole de comparaison](../dev/lab-reference-corpus.md),
[contrat de comparaison](../../../back/app/lab/comparison_schemas.py).

### Revue humaine et diagnostic

Le panneau **Répétabilité du juge** lit les rejugements historiques des **mêmes sorties conservées**,
sans nouvel appel de modèle. Pour chaque configuration identique, il présente couverture, écart
absolu de score et désaccord de verdict, avec incertitude par cas de même poids. Changer de juge,
grille, poids, seuil ou effort crée un groupe distinct ; les configurations historiques incomplètes
sont signalées à part. Un jugement absent ou invalide ne vaut jamais accord ; les mesures restent
inconnues sans sortie jugée au moins deux fois. Empreintes de configuration et campagnes sources
se consultent ; actualisation, réessai, réouverture et publication en direct mettent le rapport à
jour. L’accès suit les droits de lecture/édition de ce Lab. Il mesure la variation observée du juge,
sans certifier sa justesse ni décomposer complètement les variances candidat/juge.
Voir le [parcours Lab](../user/lab-ai.md).

L'étalonnage compare les jugements révélés avec les revues immuables de l'utilisateur courant
dans la campagne. Les revues d'agents ne constituent pas une référence humaine. Couverture,
faux passages/rejets et biais restent explicites ; les résultats sans jugement restent inconnus.
Les répétitions d'une même entrée/référence forment un groupe de même poids que les autres cas.
Les comparaisons compatibles proposent un intervalle bootstrap à 95 % (2 000 rééchantillonnages) ;
le taux de faux passages utilise une borne de Hoeffding même sans faux passage observé.
Moins de deux groupes ne produit pas d'intervalle ; moins de vingt appelle à la prudence.
Ces mesures restent conditionnelles au corpus et au juge, sans certification du produit.

La **revue humaine** peut montrer les sorties sans le modèle ni les notes automatiques. Le reviewer
note les dimensions et justifie ses choix, puis enregistre avant révélation du jugement. Les écarts
et désaccords deviennent visibles. Chaque personne conserve sa revue indépendante ; une revue
révélée est figée et un rejugement ouvre une autre campagne.

Le diagnostic interactif d’un travail reste disponible séparément : sélectionner un dossier,
ajouter du contexte humain et lancer l’analyse des preuves canoniques. Il ne rejoue pas le travail.
Le diagnostic lui-même peut être capturé et évalué dans un jeu.

Les simulations de réponses d’outils au Lab ne prouvent pas un effet externe réel. Le Lab vocal
n’évalue pas la reconnaissance audio. Les tests et qualifications de services externes restent
complémentaires.

### Confier une campagne à un agent

La connexion **Lab** donne accès aux fonctions MCP pour découvrir les dix mécanismes,
lire leurs contrats et rubriques, préparer les jeux et cas, régler leurs prompts expérimentaux,
lancer les benchmarks et examiner leurs preuves. La connexion et la compétence système **Galaris Lab**
(`galaris-lab`) sont **désactivées globalement par défaut** et s’activent séparément. La compétence est
accordée individuellement à l’assistant Galaris lors de sa création, sans activer la connexion Lab.
Les opérations portent sur
les mêmes objets que l’interface du Lab ; modifier une expérience ne change pas les prompts ou
les modèles de production.

| Domaine de pilotage | Capacités de l’agent autorisé |
|---|---|
| Découverte | Mécanismes, schémas d’entrée/sortie, rubriques, modèles compatibles et réglages par défaut |
| Jeux et cas | Créer, lire, modifier à la révision attendue, cloner une expérience avec ses cas, dupliquer un cas, restaurer sa source et supprimer selon l’état |
| Préparation | Prévisualiser les entrées résolues et prompts sans inférence ; générer un jeu synthétique ou proposer un attendu à revoir |
| Capture | Découvrir et importer des preuves réelles, prévisualiser puis capturer une plage complète de messages Topics |
| Exécution | Lancer, suivre, annuler, reprendre les items restants, rejuger les sorties conservées et consulter les campagnes |
| Comparaison | Comparer deux runs selon un axe explicite : modèle, prompt ou paramètres, en signalant les différences qui limitent la comparaison |
| Diagnostic | Inscrire un travail existant dans le Lab, analyser ses preuves et relire les diagnostics sans rejouer le travail |
| Évaluation | Déposer une appréciation attribuée à l’agent, distincte de la revue humaine et du score du juge |

Les sources réelles et diagnostics demandent **en plus** les quatre fonctions
d’inspection des exécutions. Un accès limité à la documentation ne suffit pas. Les captures
conservent leur provenance ; des paramètres de source différents exigent la confirmation des
écarts. Une plage de messages tronquée est refusée plutôt qu’importée comme complète.

Les commandes répétées avec la même clé d’invocation et les mêmes arguments retrouvent leur reçu ;
réutiliser cette clé pour une commande différente produit un conflit. Les révisions protègent les
éditions concurrentes et la suppression d’un jeu attend la fin de ses benchmarks actifs.
Les autorisations sont revérifiées à l’appel et avant de nouvelles unités de travail : révoquer
une connexion ou une fonction bloque la suite, sans garantir l’arrêt d’un appel fournisseur déjà parti.

Les générations, propositions d’attendus et analyses longues renvoient une **opération durable**
à consulter ou annuler. Leur résultat se relit sans relancer le modèle. Une interruption dont les
effets sont incertains peut laisser un état inconnu, sans répétition aveugle. Les opérations
figent les modèles et révisions nécessaires ; leurs coûts de génération ou d’analyse sont séparés
du budget de benchmark. Leur état et leur worker appartiennent au Lab ; elles ne créent pas de
run Process. `lab_operation_get` restitue progression et résultat, `lab_operation_cancel` demande
l’arrêt sans garantir celui d’un appel fournisseur déjà parti.

Les listes sont paginées, avec 50 éléments par défaut et 10, 20, 50, 100 ou 500 au choix.
Les sorties MCP sont bornées à **1 Mo** ; les résumés et `lab_content_read` permettent de lire les
grands contenus par caractères en vérifiant leur empreinte. Les résultats d’opérations disposent
également d’une continuation, sans troncature silencieuse des preuves.

Le comparateur signale changements de corpus, contexte, réglages ou juge, sorties manquantes et
appariements ambigus. Les écarts sont descriptifs ; ils ne démontrent pas à eux seuls une
supériorité statistique. L’agent doit recevoir une question expérimentale, un budget et une
condition d’arrêt ; aucune promotion automatique vers les réglages de production n’est annoncée.

### Revues attribuées aux agents

Un agent peut lire une sortie avec sa rubrique figée, proposer des notes et justifications,
puis déposer une revue **immuable**, attribuée à son identité, à la campagne et au résultat.
L’interface les présente avec leur provenance, séparément des avis humains et du jugement automatique.
La revue ne remplace aucun de ces deux autres types d’évaluation.

La route de revue masque le jugement automatique jusqu’au dépôt de l’avis de cet agent. Ce
masquage ne prouve pas que l’agent n’a jamais consulté les scores par une autre route. Le run
conserve également l’agent et le travail à l’origine de son lancement pour suivre la campagne.

Sources : [guide du Lab](../user/lab-ai.md), [contrats](../../../back/app/lab/contracts.py),
[API](../../../back/app/lab/router.py), [architecture](../architecture/ai-lab-evaluation.md),
[génération synthétique](../../../back/app/lab/tests/test_synthetic_datasets.py),
[fonctions MCP](../../../back/app/lab/mcp.py), [contrôles d’accès](../../../back/app/lab/mcp_access.py),
[parcours agentiques testés](../../../back/app/lab/tests/test_mcp.py).

<a id="supervision"></a>
## 26. Activité, coûts et incidents

### Suivre ses limites d’inférence et demander du crédit

Dans **Superviser → Consommation**, les jauges indiquent la valeur d’inférence imputée au compte et le prochain renouvellement. Les plafonds sont indépendants sur cinq heures, une semaine et un mois civil. Un montant vide donne un usage illimité. Zéro suspend les nouveaux appels.

Lorsqu’un plafond est atteint, consultez sa jauge puis demandez du crédit pour cette période. Un chef de l’une de vos équipes peut traiter votre demande. L’auto-octroi est interdit. Le crédit expire au renouvellement de la période choisie. [Demander un crédit](../user/usage.md#request-credit) · [Traiter une demande](../user/usage.md#review-credit)

La consommation compte chaque appel physique une fois, y compris les appels archivés et les tentatives en échec ayant consommé une valeur connue. Sous abonnement, la valeur d’inférence peut différer du montant facturé. [Périodes, droits et attribution des coûts](../dev/inference-budgets.md)

### Tableau de bord

Le tableau de bord mensuel expose, dans le périmètre autorisé :

- nombre de travaux, réussites et erreurs ;
- appels LLM, erreurs d’inférence, incidents et tokens ;
- coûts, coût d’inférence et durée moyenne des appels ;
- taux de réussite des travaux et des appels ;
- comparaison avec le mois précédent et sélection d’un mois disponible ;
- évolution quotidienne par modèle/provider et répartition de charge par agent.

Les statistiques historiques s’appuient sur les données de coût conservées, pour éviter de
recalculer arbitrairement tout le passé avec les tarifs actuels.

Les agrégations mensuelles sont regroupées et les mois récemment visités sont conservés en cache.
Le rafraîchissement et un changement d’accès invalident les données concernées ; le cache ne
permet pas de conserver une vue appartenant au périmètre précédent.

### Activité des modèles et des exécutions

La progression conversationnelle affiche **En attente d’autorisation** pendant une demande
d’accord. Cette suspension reste identifiable après réouverture sans apparaître comme un échec
d’exécution ; les erreurs réelles restent visibles et la reprise efface l’attente.

Les vues d’activité réunissent travaux, rounds conversationnels, appels vocaux, appels LLM,
processus et Dream, avec recherche, filtres et détails adaptés.

Un round réussi après une reprise est présenté comme réussi ; l’erreur précédente reste dans
l’historique des tentatives. Le détail distingue le traitement terminé, le texte retourné et les
actions réalisées, y compris lorsqu’aucun texte final n’a été produit.

Pour un appel LLM, les données disponibles comprennent : demandeur, agent, travail/tentative/run,
conversation ou Process, but de l’appel, fournisseur, modèle demandé/effectif, effort, streaming,
messages, prompt système, réponse, raisonnement public retourné, outils, réponse brute conservée,
raison de fin, erreur, durée et instant du premier token.

Pour les appels authentifiés par jeton API utilisateur, le journal conserve aussi le **nom du
jeton au moment de l’appel**, même après son renommage ou sa suppression. Un jeton sans libellé
est présenté comme tel ; les appels historiques dépourvus de cette information ne reçoivent
pas d’attribution reconstituée. Les traces de décision distinguent le modèle spécialisé et son
éventuel repli texte, sans masquer les coûts des deux appels.

Le suivi des tokens distingue entrées, sorties, cache et raisonnement lorsqu’ils sont fournis.
Les coûts portent leur qualification : estimation, montant connu, abonnement ou usage partiel.
Les messages publics de progression d’un harnais sont distingués du résultat terminal autoritaire.

Une inspection peut partir d’un identifiant d’appel, de sa période, d’un travail, d’un round, d’un tour
vocal ou d’un Process. Les interfaces ordinaires affichent des traces expurgées adaptées à leurs
droits ; les outils administratifs exposent les dossiers plus complets. « Raisonnement » désigne les
blocs effectivement transmis par le modèle/runtime, pas l’accès à une pensée interne non publiée.

Travaux et rounds de conversation utilisent une présentation commune des détails d’exécution :
progression, outils, résultat, tokens et coûts facturés. La trace d’exécution reste la vue initiale ;
les opérations Memory se consultent séparément et ouvrent les documents dans l’éditeur complet,
avec leurs droits actuels. Les appels exposent leur but, leur effort et leurs données normalisées.
Une erreur de chargement peut être reprise ; un détail tardif d’un ancien round ou un snapshot
plus ancien ne remplace pas l’activité en direct. Les temps et coûts conservés se retrouvent
après fermeture et réouverture.

Sur mobile, les en-têtes des étapes se répartissent sur plusieurs lignes et les noms d’outils
longs peuvent revenir à la ligne. L’aperçu de contenu dans l’en-tête est masqué pour laisser les
statuts lisibles ; le contenu complet reste accessible dans l’étape dépliée.

### Arrêter un appel et borner sa durée

Dans l’activité LLM et le détail de travail, **Arrêter cet appel LLM** demande l’arrêt d’une inférence
en cours, après confirmation, avec `LLM_CALL_CONTROL` et dans le périmètre des agents gérés. L’accusé de
réception ne prouve pas encore l’arrêt fournisseur. Traces et coûts restent conservés ; ces
inférences ne proposent pas de suppression par corbeille. Le travail ou conversation peut ensuite
signaler l’interruption ; la pause de travail reste l’action adaptée à un travail à reprendre.

**Durée maximale d’un appel LLM** vaut **30 minutes par défaut**, réglable entre 1 et 1 440 minutes.
Un appel sans résultat terminal échoue à cette échéance même s’il produit encore du texte ou du
raisonnement. Le plafond porte sur chaque appel, indépendamment des retries et du contrôle
d’inactivité du travail ; un travail composé de plusieurs appels peut donc durer plus longtemps.
Les nouveaux appels prennent les nouveaux réglages. La détection de raisonnement répétitif tient
compte des mots et snapshots cumulés, sans compter comme répétitions les fragments d’un même mot.

Sources : [échéance par appel](../../../back/app/llm/call_deadline.py),
[arrêt, portée et conservation](../../../back/tests/test_inference_lifecycle.py),
[garde de raisonnement](../../../back/app/agent/tests/test_reasoning_guard.py).

### Journal durable des incidents

Les erreurs IA, outils, travaux, conversations et processus peuvent créer des **incidents persistés**.
Une empreinte regroupe les occurrences similaires en familles, avec première/dernière occurrence,
compteur et statut de revue.

Le **Journal des échecs**, accessible depuis **Superviser** à l’adresse `/incident` selon les
droits de consultation ou d’édition des incidents, permet de :

- rechercher et filtrer par famille, catégorie, phase, gravité ou objets corrélés ;
- distinguer l’erreur initiale, les retries, la récupération et les relations causales ;
- consulter une trace bornée, les champs masqués/tronqués et les liens vers l’exécution concernée ;
- renseigner diagnostic, cause racine, remédiation, commit correctif et test de régression ;
- faire évoluer la revue : nouveau, trié, correctif prévu, résolu, ignoré ou régression ;
- appliquer le nettoyage/rétention prévu avec les droits correspondants.

Le journal n’est pas une auto-correction de code : il constitue le dossier durable du problème.
Les agents autorisés disposent aussi de `incidents_list` et `incident_get`, en lecture seule,
sur Galaris. Chaque appel vérifie la permission de fonction sur Galaris et la portée
`personal`, `team` ou `all` de la connexion Services. Les listes sont paginées ; le détail conserve trace expurgée, corrélations et indications
de troncature. Les diagnostics et compteurs globaux de motifs exigent la portée `all`.
La reprise opérationnelle et la résolution d’un incident sont deux actions différentes.
La réussite durable d’un round (`SUCCEEDED`) marque ses occurrences LLM et outils comme récupérées,
sans effacer leur diagnostic ni résoudre automatiquement le motif agrégé. Les erreurs d’autres
runs restent inchangées. Attente d’autorisation, interruption, remplacement, perte de lease,
annulation, échec ou livraison incertaine ne constituent pas une récupération réussie.

Voir les [garanties de récupération](../../../back/app/incident/tests/test_capture.py).

Sources : [dashboard](../../../back/app/dashboard/schemas.py), [appels LLM](../../../back/app/llm/schemas.py),
[API d’inspection](../../../back/app/llm/call_router.py),
[incidents](../../../back/app/incident/schemas.py), [API Incidents](../../../back/app/incident/router.py).

<a id="exploitation"></a>
## 27. Réglages, hébergement et exploitation

### Architecture et contrats transversaux

| Socle technique | Capacités et garanties |
|---|---|
| Architecture modulaire | Activation explicite backend/frontend ; `core` fournit l’infrastructure, `app` les domaines métier et `bridge` les systèmes externes. Façades/contrats publics et ports de composition encadrent les dépendances ; contrôles statiques de frontières, cycles et dette. |
| API | FastAPI, validation Pydantic, contrats HTTP/WebSocket, documentation OpenAPI et API compatibles de modèles/agents ; authentification, RBAC et ACL appliqués côté serveur. |
| Persistance | PostgreSQL/pgvector, SQLAlchemy async, transactions, historique et verrouillage optimiste ; leases et claims pour répartir les exécutions durables. DbAdmin dérive le schéma et applique les contributions idempotentes. |
| Orchestration | Agent fournit façade, registre, résolution, dispatcher, planner et résultat ; Harness exécute Pydantic AI ou Claude Agent embarqué ; travail possède états, tentatives et scheduler. Les drivers rendent un unique résultat terminal après leurs événements. |
| Messages | Messenger possède conversations, capacités, journal entrant et déduplication ; les bridges traduisent les protocoles. Les fichiers conservent leur URI et provenance dans la chronologie. |
| Ressources | Document possède les documents typés, Memory les souvenirs personnels, Process le BPMN et ses runs, Storage les octets. File Sharing unifie leurs URI sans déplacer leur autorité ni leurs droits. |
| Interface | Vue/Quasar, Pinia, routes dérivées des fichiers, navigation déclarée, catalogue i18n par domaine et composants partagés chargés à la demande ; contrôles de parité FR/EN, thème et frontière mobile communs. |
| Composition frontend | Les pages réunissant plusieurs domaines appartiennent au shell `app.index` ; composants et états restent dans leurs domaines et sont consommés par des surfaces publiques. Le graphe courant ne conserve ni cycle entre modules frontend ni import privé inter-domaines. |
| Temps réel | Abonnements autorisés par domaine, événements après commit, deltas de progression bornés et resynchronisation par snapshot/cursor ; reconnexion sans restauration d’un droit révoqué. |
| Extensions | Providers IA/fichiers/aperçus, drivers, harnais, moteurs Process, bridges, mécanismes Dream/Lab et contributions DbAdmin possèdent leurs contrats ; présence sur disque et activation sont distinctes. |
| Isolement | Exécuteurs navigateur/SSH et harnais gérés en services séparés ; sessions IDE en lecture seule ou écriture, code Monty isolé, applications HTML isolées et matérialisations serveur temporaires bornées. |

La supervision du stream LLM diffuse au plus quatre mises à jour par seconde, avec deltas de
sortie sans retransmettre le contexte d’entrée ; une révision manquante relit le snapshot autorisé.
Les événements de création/fin et les résultats conservés restent complets. Les sélecteurs, listes
et résumés utilisent projections compactes, lectures SQL groupées et chargement à l’ouverture.
Les catalogues de langue et composants de partage sont différés ; une erreur n’efface pas les
brouillons. Ces dispositions décrivent le fonctionnement, sans promettre un gain chiffré global.

Sources : [architecture](../architecture/README.md), [invariants](../architecture/invariants.md),
[carte des contrats](../architecture/generated/project-map.md), [socle développeur](../dev/README.md).

### Réglages applicatifs

Les suffixes d’instructions de l’exécuteur, de la conversation et de la voix sont vides par défaut :
le socle commun fournit déjà les consignes Documents, Memory, Skills et URI. Les personnalisations
de l’instance restent conservées ; les nouvelles consignes du socle ne les écrasent pas.

Les paramètres de fonctionnement sont persistés et consultables dans les préférences. Les
formulaires exposent des champs typés, leurs descriptions et les valeurs autorisées. Les réglages
sont regroupés par usage dans des blocs dépliables, avec les options avancées repliées au départ.
Fermer puis rouvrir un bloc conserve les brouillons de prompts ; une sauvegarde de valeur en
échec restaure la valeur confirmée. Les champs suivent les droits d’édition et restent accessibles
sur mobile. Les rubriques couvrent :

| Rubrique | Possibilités de réglage |
|---|---|
| Système | Ouverture des inscriptions et configuration chiffrée de l’export de télémétrie. |
| Langue et localisation | Langue de repli et localisation facultatives ; priorité à la langue du profil utilisateur. |
| Messagerie | Canaux actifs, configuration de bridges, limites des fichiers entrants, durée des notes vocales, contact et délai des notifications du Chat. |
| Mémoire | Fenêtre de session, activation et taille du contexte mémoire, anticipation temporelle, candidats et pondérations du rappel, acquisition, doublons, contradictions et vieillissement. |
| Dream | Activation, création des sujets, consignes des mécanismes, quatre analyses indépendantes de pièces jointes, délais et réconciliation des liens. |
| Voix | Activation, auto-réponse, paramètres audio et découverte des appels. |
| Travaux et exécution | Ordonnancement, concurrence, leases, reprises, budgets, création des objectifs, collaboration, durée maximale par appel LLM, limites d’appels modèle/outils, profondeur et feuilles du Planner selon les capacités des harnais. |
| Processus | Moteur, références de fichiers, soumission, actualisation, attente, idempotence, reprises et rétention. |
| Harnais | Politiques propres aux fournisseurs interne, managés ou externes, limites techniques, fichiers binaires du harnais interne, Compose, raccordement et distribution du manager. |
| Navigateur | Sessions, durée d’inactivité, capacité, délai des actions, viewport, volumes de contenu et de captures. |
| Recherche | Langue et délai du service de recherche. |
| Instructions | Prompts système des exécuteurs travail, conversation et voix, politique des actions conversationnelles, décision Goal, rédaction autour des documents canoniques et consignes de synthèse audio/vidéo (segments, réduction, résultat final). |
| Janus | Guide de connexion à la porte d’entrée des agents et alias de modèles. |
| Journaux | Conservation automatique des traces d’incidents et d’appels LLM, prévisualisation et nettoyage manuel des objets admissibles. |

Les prompts par défaut sont gouvernés : une personnalisation peut être conservée, comparée à un
nouveau défaut puis remplacée explicitement. Une mise à jour ne doit pas écraser silencieusement
les choix de l’installation. Les secrets restent des valeurs à écriture protégée, et leur contenu
n’est pas affiché en clair dans les API ordinaires.

La langue du profil utilisateur est prioritaire pour ses conversations, travaux et diagnostics.
Sans utilisateur associé, Galaris utilise la langue du contexte, puis la langue de repli configurée,
puis l’anglais. La langue et la localisation de repli peuvent rester vides ; aucun lieu n’est
inventé en l’absence de configuration.

Les tailles affichées et saisies utilisent des **Mo décimaux** : 1 Mo représente 1 000 000 octets.
Les conversions préservent les unités des API. Les limites par défaut comprennent 4 Mo pour
les pièces jointes incorporées aux entrées et 20 Mo pour les fichiers binaires du harnais interne.
Ces plafonds sont administrables dans les préférences concernées.

### Installer un plugin et utiliser sa contribution

Dans **Administrer → Plugins**, choisissez une version au catalogue ou inspectez une archive signée. Vérifiez son éditeur, la plage de versions Galaris et les capacités annoncées. L’installation prépare une version inactive. Activez-la pour rendre ses contributions disponibles. Pour une fiche de Service, ouvrez **Configurer → Services & connexions → Nouveau service**, configurez une copie puis enregistrez-la. Vous pouvez ensuite désactiver le plugin et le désinstaller. Le Service déjà enregistré conserve sa configuration. [Éditeurs de confiance, formats et cycle d’installation](../dev/plugin-bundles.md)

### Hébergement et données

- Installation guidée : **`make install` → personnaliser la configuration → `make start`**.
  L’assistant propose PostgreSQL intégré et un port libre, 8484 par défaut, puis prépare les
  fichiers et secrets sans construire les images. Une configuration existante est conservée.
  Le premier démarrage construit les images, prépare le volume partagé, initialise la base
  et attend la disponibilité ; les démarrages suivants réutilisent les conteneurs existants.
- Choix entre **PostgreSQL intégré** et **base externe** avec pgvector via `POSTGRES_MODE`.
  Les deux modes utilisent la même synchronisation déclarative du schéma et des données.
- Cycle de vie distinct : `make stop` arrête les conteneurs sans les supprimer ; `make build`
  construit les images seules. `make start` peut tenter une récupération complète si un service
  manque ou reste indisponible, sans changer la version des sources.
- Désinstallation limitée au projet avec `make uninstall`. Trois confirmations séparées,
  négatives par défaut, permettent de supprimer les volumes et leurs données, les images
  locales générées et les conteneurs orphelins. Configuration, montages hôte, ressources externes
  et cache de construction partagé restent conservés. `make uninstall FORCE` accepte automatiquement
  les trois suppressions, y compris celle des données des volumes gérés par Compose.
- Déploiement Docker Compose auto-hébergé, avec frontend, backend, PostgreSQL/pgvector et services
  auxiliaires requis par les capacités activées.
- Modèles distants ou locaux via les providers ; choisir un modèle local ne rend pas automatiquement
  locaux les autres outils, voix ou médias configurés.
- Conservation des données durables dans PostgreSQL et les volumes/providers déclarés ; ressources
  externes conservant leur identité canonique.
- Base déclarative gérée par **DbAdmin**, qui dérive le schéma SQLAlchemy et encapsule Atlas.
- Synchronisation des tables, contraintes, index, privilèges et datasets de référence ; contributions
  idempotentes et actions de données bornées lorsque le changement le demande.
- En développement, `make sync-db` applique la convergence sans redémarrage ; en production,
  `make update` reconstruit/redémarre et attend la synchronisation puis la santé du backend.
- `make update` prend aussi en charge le développement. Seule la valeur exacte `APP_ENV=dev`
  active les comportements de développement ; toute autre valeur, y compris `test`, vide ou
  inconnue, conserve les protections de production. Les adaptations de tests appartiennent
  à leurs compositions isolées. Le libellé d’environnement reste disponible séparément.
- Les mises à jour ordinaires réutilisent le cache Docker et préservent la
  configuration HTTPS existante. Avec `RELEASE_DIR`, les images déjà qualifiées sont utilisées
  telles quelles. La PWA vérifie les nouvelles versions chaque minute lorsque l’onglet est visible,
  au retour dans l’onglet et au retour en ligne ; enregistrer les formulaires avant un déploiement,
  car l’installation entraîne un rechargement de la page.
- `make update` construit et déploie les sources présentes, y compris les modifications locales,
  sans opération Git implicite. Avec `VERSION`, il sélectionne un tag exact ou une branche distante ;
  les sources modifiées localement empêchent ce changement de version. Les réglages privés de
  l’installation sont conservés. `make update VERSIONS` liste les tags disponibles puis les branches,
  sans déployer de version.
- Avant le build et le redémarrage, `make update` récupère les images d’infrastructure déclarées,
  dont SearXNG, en dev comme en prod. Un échec de récupération arrête la commande en conservant
  les services en cours ; une mise à jour depuis `RELEASE_DIR` utilise les images du paquet qualifié.
- Le journal DbAdmin conserve le verdict et les détails bornés d’une synchronisation en échec,
  pour permettre le diagnostic et la reprise.
- Sauvegarde et restauration de la base, des fichiers, de l’exécuteur et des éléments nécessaires au
  déchiffrement ; répétitions de restauration et d’upgrade disponibles dans les commandes de qualification.

Les clés de signature des sessions et de Web Push sont gérées en interne, avec stockage chiffré
et conservation entre les redémarrages. L’accès à l’exécuteur du navigateur utilise un fichier
de secret partagé dédié. Les API ordinaires de préférences n’exposent pas ces secrets. La clé
maîtresse de chiffrement reste une donnée de déploiement à conserver avec les sauvegardes pour
pouvoir relire les secrets.

### Stockage, migrations et diagnostics durables

Les textes courants et historiques de Memory/Documents résident en colonnes PostgreSQL,
enregistrés transactionnellement avec leurs métadonnées et révisions. Les listes et résumés
n’emportent pas systématiquement ces corps. Les documents Données partagent `documents` et
`document_revisions` avec les Textes ; leurs sources historiques restent archivées et vérifiées.
Les résumés et mots-clés sont courants, sans versions propres. Les Contacts sont reconstruits
en JSON depuis le carnet canonique à chaque lecture, sans copie de contenu dans Memory ;
Process conserve BPMN, révisions, variables, liens de fichiers et reçus séparément.

**`core.storage`** possède le registre des fichiers, empreintes SHA-256, tailles, noms et alias.
Le driver livré est disque, avec octets immuables répartis par UUID ; `file://` n’est pas un accès
aux chemins de l’hôte. Des références Document/Chat/Process ou un propriétaire indépendant
autorisent la lecture. Les anciennes URI restent des alias vérifiés ; renommer ne change que
le nom officiel. Seul un fichier sans référence protectrice devient purgeable ; son tombstone
interdit la réutilisation de l’UUID et un reconciler reprend les effacements interrompus.
Le volume d’octets et les miniatures peuvent être séparés de PostgreSQL.

Les transferts DbAdmin de textes, fichiers, Datasets, BPMN et partages utilisent obligations
durables, lots transactionnels, vérification d’identité/empreinte et rejeu idempotent. Ils conservent
les preuves et sources requises, refusent les collisions ou absences inattendues et ne téléchargent
pas les ressources externes pour les migrer. La première bascule exige l’arrêt des anciens writers.
Sauvegarde/restauration doit couvrir ensemble base, archives de migration, fichiers et métadonnées
cachées de leur magasin, données historiques encore retenues et secrets de déchiffrement.

La consolidation Texte/Données conserve JSON exact, auteurs, versions, classements et accès ;
elle archive et vérifie les anciennes tables avant de finaliser les types. Une collision avec
un document indépendant bloque la migration. Les marqueurs de reprise empêchent de restaurer
des droits révoqués ou d’écraser des modifications ultérieures. Les remplacements de clés étrangères
existantes attendent la contraction, après copie des données ; les nouvelles tables sont créées
pendant l’expansion. Voir la [décision sur les documents typés](../../../project/decisions/0252-typed-documents.md).

Les mises à jour de sources ou d’images qualifiées conservent un **journal local indépendant de
l’application et de Logfire** : date UTC, étape, statut et code de sortie, sans recopier les
arguments ou sorties arbitraires. L’impossibilité de créer ce journal bloque le déploiement.
La maintenance des éditeurs SSH conserve en plus commandes Docker échouées, sorties bornées
expurgées, chaîne des causes et emplacements du code dans des diagnostics privés du volume de
données. Un échec de nettoyage ne masque pas l’échec primaire ; un défaut de persistance signale
l’échec et restitue les preuves expurgées sur stderr. Les cibles indépendantes restent traitées.
Le précontrôle Git et l’installation gardent leurs diagnostics directs ; ces journaux ne
garantissent pas une écriture après arrêt brutal ou perte du stockage.

Sources : [textes en base](../dev/memory-text-storage.md), [fichiers et reprise](../dev/file-storage.md),
[Datasets](../dev/datasets.md), [BPMN](../dev/native-processes.md), [partages](../dev/sharing.md),
[mise à jour](../dev/reliability-operations.md), [éditeurs SSH](../admin/code-editor.md).

La topologie applicative prise en charge reste **un worker Uvicorn par installation** : les
caches de paramètres et connexions temps réel ne sont pas distribués. Les leases et verrous
durables ne constituent pas à eux seuls une prise en charge générale de plusieurs réplicas API.

### Exploiter, observer et vérifier

Le superviseur gère les boucles de service, leur arrêt et leur redémarrage après incident. Les
sondes distinguent service joignable, processus vivant et **readiness**, qui contrôle la base et les
composants critiques et peut signaler un bridge optionnel dégradé.

Les journaux applicatifs et l’instrumentation **Logfire/OpenTelemetry**, lorsqu’ils sont configurés,
complètent les écrans persistés : traces corrélées, erreurs, métriques et mesures d’exploitation.
Le jeton d’export chiffré se règle dans **Préférences → Système** ; son ajout, remplacement ou
effacement s’applique sans redémarrage. Sans jeton, aucun export distant n’est activé.
Les guides précisent les limites de ressources, chargements, rétention, maintenance et diagnostic.

`make status` inspecte la stack, ou un seul service avec `SERVICE=…`. Un redémarrage ciblé sans
reconstruction passe par `make restart-service SERVICE=…` ; les commandes `logs-*` et le diagnostic
SSH `make status-executor` restent disponibles. Le [catalogue des commandes Make](../dev/make-commands.md)
répertorie les opérations d’exploitation, de maintenance, de test et de qualification.

Les contrôles de livraison incluent typage, frontières d’architecture, tests métier sur base éphémère,
tests de composants réels, quelques parcours E2E, tests de concurrence/reprise, charge, mutations,
sécurité et qualification des images. Ils constituent des moyens de vérifier le produit ; leur
existence n’équivaut pas à une certification de toutes les combinaisons de fournisseurs.

- **Validation locale sans CI.** `make validate` vérifie un instantané isolé incluant les changements
  non committés, avec services de test séparés, empreinte des sources, journaux et bilan sous
  `artifacts/validation/`. Une modification des sources pendant la campagne invalide la
  qualification du worktree courant ; la commande ne crée ni commit ni déploiement.
  Le délai global est de deux heures par défaut ; `make validate-stability` prévoit quatre
  heures et trois répétitions E2E par navigateur. `VALIDATION_TIMEOUT_SECONDS` permet de
  l’ajuster. Lire le bilan complet et ses échecs avant de qualifier une publication.
- **Couverture mesurée sur tout le backend.** `make tests-coverage` inclut les modules jamais
  importés et produit les rapports complets ainsi que le sous-ensemble critique. Le seuil bloquant
  de **95 %** porte sur ce sous-ensemble agrégé, lignes et branches combinées ; les planchers par
  domaine et le contrôle des branches critiques modifiées complètent cette mesure.
  Les contrôles d’inventaire refusent aussi les sélections critiques pointant vers des sources
  retirées ou ne couvrant plus aucun fichier d’un domaine déclaré.
- **Preuves de non-régression.** Les scénarios couvrent notamment sessions et réponses tardives,
  réouverture des sélecteurs et onglets, versions documentaires, concurrence des processus,
  publication du Lab, médias, stockage, transferts et diagnostics DbAdmin. Les mutations
  réintroduisent des défauts dans une copie jetable et vérifient qu’un scénario auparavant vert
  les détecte. Le [catalogue des garanties](../dev/functional-tests.md) et le
  [guide de tests](../dev/testing.md) précisent le périmètre et les commandes.
- **Contrôles de l’interface et des formats.** Les règles centrales couvrent fermeture des
  modales, noms accessibles, boutons et palette statique ; elles complètent les interactions
  dans Vue réel. `make tests-document-formats` vérifie codecs, cycle documentaire, permissions,
  conflits, assets, import, aperçu, intégration, miniature, PDF, source et absence de contribution.
  Les preuves doivent viser la version et l’empreinte exactes ; ces moyens de test ne certifient
  pas un futur plugin tiers. `make tests-desktop` exerce politiques, sessions, mises à jour et
  parcours Electron synthétiques, sans qualifier les périphériques physiques.
- **Contrats des harnais.** `make tests-harness-contracts` vérifie acceptation terminale,
  capacités, politiques, checkpoints, annulation et frontières. Les mutations doivent détecter
  les régressions de protocole, d’isolation et de reprise.
- **Runtimes réels isolés.** `make tests-harness-runtimes` construit les quatre images épinglées
  et exerce leurs SDK/binaires contre un modèle local déterministe, sans compte fournisseur
  ni secret de production. Les versions, digests et empreintes sont conservés dans les artefacts.
  Cette qualification fait partie de `make validate` ; elle ne vaut pas validation d’un
  abonnement réel ni garantie absolue sur un service tiers.
- **Récupération des effets.** `make tests-recovery` couvre notamment perte d’acquittement SSH,
  relecture PostgreSQL, reçus et absence de répétition des mutations à l’issue inconnue.
- **Documentation et cartographie.** La préparation utilise des conteneurs d’outillage dédiés,
  sans démarrer l’application ni accéder à PostgreSQL et sans Python ou Node sur l’hôte. Après
  construction des images d’outillage, l’analyse s’exécute hors réseau sur une copie bornée des
  sources, montée en lecture seule ; seuls les fichiers générés prévus sont publiés, après
  contrôle que les sources n’ont pas changé. Les cartes ne dépendent pas du chemin du checkout.
  `make docs-prepare` régénère les cartes du projet et des menus, puis vérifie leur fraîcheur,
  les guides FR/EN, le corpus actif, les frontières et les liens documentaires. `make docs-check`
  effectue les contrôles sans régénération. Ces commandes détectent des traductions absentes,
  mais ne les rédigent pas et n’en valident pas automatiquement le sens.
- **Qualification d’une équipe réelle.** `make agent-team-pilot` prépare une stack isolée
  et des données fictives, puis peut soumettre une mission dans le Chat avec de vrais modèles.
  Il conserve les contributions, livrables, coûts et preuves de reprise pour les scénarios
  de manque d’information, conflit, amendement, panne d’un collègue ou redémarrage. Une
  comparaison équipe/solo utilise la même mission. Les appels sont facturables et les preuves
  restent à relire : un statut réussi ne démontre ni qualité métier ni avantage de l’équipe.
  Voir le [protocole de qualification](../dev/agent-team-qualification.md).
- **Expérience de navigation File Share.** `make file-share-navigation` compare l’accès MCP avec
  une copie en lecture seule du même corpus synthétique dans un répertoire, via le vrai SDK Hermès.
  Pilote et campagnes sur missions réservées conservent preuves d’outils, tokens, coûts et mesures
  appariées sur des sources figées. Aucun montage FUSE ni ressource métier applicative n’est créé ;
  les tests d’instrumentation ne remplacent pas une campagne avec modèle réel. Voir
  [l’expérience et ses limites](../dev/file-share-navigation.md).
- **Recherche documentaire commune.** En développement, `make docs-update` prépare les sources,
  vérifie leur concordance avec celles du backend actif, synchronise l’index textuel partagé
  et contrôle recherche et lecture des parcours FR/EN. Aucun droit d’agent ni affectation de
  compétence n’est modifié. Un ancien montage ou une image périmée provoque un échec explicite.
- **Documentation embarquée dans la mise à jour.** Les cartes sont générées et vérifiées
  en développement avec `make docs-prepare`, puis committées avec leurs sources. Dans tous
  les environnements, `make update` embarque cette documentation sans génération ni contrôle
  statique, puis actualise et vérifie l’index commun après démarrage.
  Avec `RELEASE_DIR`, l’index utilise le corpus déjà embarqué dans les images qualifiées.
  Un échec documentaire empêche d’annoncer le succès de la mise à jour ; il ne restaure pas
  automatiquement une ancienne version déjà remplacée. L’indexation vectorielle progresse
  séparément : son achèvement ne bloque pas la recherche textuelle ni la mise à jour.

Sources : [préférences](../../../front/core/params/presentation.ts),
[champs configurables](../../../front/core/params/settingsCatalog.ts), [paramètres](../../../back/core/params/),
[administration](../admin/README.md), [installation](../admin/installation.md),
[DbAdmin](../dev/dbadmin.md), [exploitation](../dev/reliability-operations.md),
[tests fonctionnels](../dev/functional-tests.md),
[actualisation de la connaissance produit](../admin/product-knowledge.md).

<a id="parcours"></a>
## 28. Exemples de parcours complets

Ces parcours illustrent l’assemblage des capacités existantes ; ils nécessitent les connexions et
droits de chaque étape, ainsi que la vérification des résultats produits par les modèles.

### Une validation métier avec un processus natif

Un responsable construit un workflow avec collecte IA, décision humaine et branche de traitement,
déclare ses entrées/sorties et partage la définition. Dans le Chat, l’agent recueille le fichier
et les données puis lance un run. La personne affectée répond dans sa messagerie ; le moteur
valide la réponse et poursuit le même run. Le diagramme montre branches, données, coûts et erreurs.
Un cas synthétique du Lab peut exercer ce parcours avec de vrais effets et des résultats attendus.

### Corriger un dépôt avec l’agent

L’utilisateur découvre le checkout SSH dans **Code source** ou demande sa présentation à l’agent,
ouvre VS Code avec les droits nécessaires et examine les changements non committés. La discussion
transmet le dépôt affiché comme contexte ; l’agent et la personne travaillent sur les mêmes fichiers.
Diffs, tests et opérations Git se font avec les capacités du checkout et les autorisations requises.
Masquer puis rouvrir l’éditeur conserve la session, sans garantir la sauvegarde de buffers non enregistrés.

### Produire et partager un livrable

Un humain demande une analyse dans le chat et joint un fichier. Le contrôleur crée un travail avec
une consigne autonome et les URI de ressources. L’agent recherche les informations utiles, lit les
fichiers, utilise au besoin le navigateur et rédige un document canonique. Il conserve la même URI
pour la revue et partage ce document avec l’humain ou l’équipe avant d’en transmettre le lien.
Dans un round interne, `document_show` peut ouvrir le document autorisé ; un travail ne dispose
pas de cet outil d’affichage. L’humain peut ensuite l’exporter ou l’agent livrer un fichier.
La conversation retrouve le travail, le document et sa livraison ;
les coûts et erreurs éventuelles restent inspectables.

Pour reprendre ce travail après avoir fermé le Chat, [retrouvez le livrable dans Documents](../user/documents.md#find-deliverable). Si un collègue reçoit le lien mais ne peut pas l’ouvrir, [vérifiez le partage du document](../user/rich-content.md#share-document).

### Corriger et ranger un document avec son agent

L’humain ouvre un document depuis un aperçu ou la recherche du chat, le lit ou le modifie selon
ses droits, puis demande une correction. Le chat attend la sauvegarde et transmet la référence
affichée avec le nouveau message. L’agent enrichit le même document ; l’aperçu se renouvelle sur
sa nouvelle révision. L’humain le range dans son dossier et choisit une icône personnelle, sans
changer l’organisation des autres lecteurs. Les références et pièces jointes contribuent au
rappel documentaire sous leurs droits courants.

### Réunion ou vidéo vers compte rendu

L’agent reçoit une ressource audio/vidéo, ou une URL YouTube avec sous-titres. La transcription
conserve le verbatim et produit une synthèse longue. L’agent prépare un compte rendu riche, que
l’humain peut corriger, écouter, imprimer ou exporter. Les connaissances utiles peuvent être
retenues explicitement ou extraites par Dream selon sa politique.

### Simulateur et collecte de données dans plusieurs documents

Un humain demande un simulateur de crédit avec conservation des scénarios. L’agent crée un
Dataset `data://` pour les hypothèses et un autre, contenant `[]`, pour les simulations enregistrées.
Il produit une page HTML avec les explications, les champs montant/taux/durée et le calcul
JavaScript, puis une page de consultation des scénarios. Chaque page reste un document ordinaire
dans la bibliothèque Documents, qui réunit les Textes et les Données avec un filtre de type.

L’agent partage les pages et les Datasets avec les destinataires prévus. Chaque lecteur autorise
ensuite les accès applicatifs nécessaires depuis les permissions du document. La page de simulation
peut lire les hypothèses et enregistrer un scénario ; une autre page peut consulter ces mêmes
résultats pour les comparer. Une modification concurrente est traitée par les révisions, et
les écritures sont conservées dans l’historique.

```mermaid
flowchart LR
    H[Dataset des hypothèses] -->|lecture autorisée| S[Document HTML de simulation]
    S -->|ajout autorisé| R[Dataset des scénarios]
    R -->|lecture autorisée| C[Document HTML de comparaison]
```

L’humain corrige le texte d’explication au WYSIWYG ; les outils et agents peuvent mettre à jour le code enregistré.
L’impression ou le PDF conservent les valeurs et résultats actuellement affichés, avec une mise
en page adaptée au papier. Le même assemblage convient à des formulaires de collecte, enquêtes,
calculateurs ou pages de suivi ; les calculs produits par l’IA restent à vérifier pour leur usage.

### Traitement de courrier avec validation humaine

Un nouveau mail crée un travail. L’agent lit le message et ses pièces jointes, prépare une réponse
et la soumet au Service Mail. Si la validation est activée, l’humain voit le contenu exact dans Mails,
l’approuve ou le rejette. Le run conserve l’issue de l’envoi et évite les doublons de soumission.

### Suivi périodique ou déclenché par calendrier

Un Goal planifie des cycles dans les horaires autorisés, ou un événement calendrier déclenche une
Travail/un Process. Les résultats et documents s’accumulent sans perdre leurs sources. Le jugement
met à jour le suivi ; une décision manquante peut être demandée au référent. Pause, reprise et
lancement immédiat restent disponibles.

Le document de suivi et les livrables restent non classés jusqu'au choix de chaque utilisateur.
Aucun dossier Objectifs n'est créé ou traduit automatiquement ; les dossiers déjà présents
gardent leur nom enregistré et se modifient comme les autres dossiers.

### Production technique avec une équipe d’agents

Un agent doté d’une console travaille sur des fichiers ou un dépôt, utilise des commandes durables
et contrôle un aperçu via le navigateur. Il délègue une contribution à un collègue autorisé, partage
le document nécessaire et attend son résultat. L’arbre de travaux montre responsabilités, attentes,
ressources et résultats de chaque étape.

### Amélioration mesurée d’un mécanisme IA

Un travail ou un round problématique est capturé dans le Lab. Plusieurs modèles sont comparés avec
le même contexte et les mêmes paramètres, puis les sorties sont jugées et répétées. Une revue
humaine confronte le jugement aux critères métier. Le diagnostic de l’incident conserve les preuves
du correctif et son test ; les changements de configuration sont décidés à partir de ces résultats.

Pour distinguer la variation du juge, rejuger les sorties conservées dans plusieurs campagnes de
configuration identique, puis ouvrir **Répétabilité du juge**. Examiner couverture et incertitude,
puis comparer le coût candidat par réussite vérifiée du benchmark, en séparant les dépenses du
juge. Une preuve absente reste inconnue.

### Demander à un agent comment utiliser Galaris

Un agent équipé de la connexion Galaris et de l’accès documentaire recherche la question,
lit les passages de la version installée, puis indique le parcours **section → écran → onglet →
action** avec sa source. Il distingue une fonction implémentée d’un plan et vérifie séparément
les droits ou réglages du compte. L’assistant Galaris proposé à l’installation peut remplir cette
mission ; un agent métier existant peut aussi recevoir cette capacité sans changer de personnalité.
[Voir un exemple de question et vérifier la réponse](../user/README.md#ask-about-galaris).

### Organiser une comparaison autonome dans le Lab

Un agent équipé de Lab et de la compétence associée lit le contrat du mécanisme, prépare ou clone
un jeu, puis fait générer des cas synthétiques adaptés à son contexte. Les brouillons sont revus
avant benchmark. Il fait varier un axe, lance les essais avec des modèles et budgets explicites,
suit les références durables, compare les résultats et dépose son appréciation attribuée.
Les coûts, manques de jugement et limites de comparabilité restent visibles ; toute décision de
modifier la production appartient à un parcours distinct. Capturer des traces réelles exige
en plus les autorisations d’inspection administratives.

### Utiliser le même profil depuis un client de développement

Un utilisateur choisit un profil et son niveau texte dans le configurateur, copie les réglages
de Codex ou de Claude Code, puis configure un jeton personnel autorisé à l’API LLM. Le client
appelle le sélecteur stable du profil ; l’administrateur peut changer le modèle affecté pour les
appels suivants sans retoucher les fichiers du client. Le journal retrouve les appels sous le
nom du jeton utilisé et conserve le fournisseur et le modèle réellement sollicités.

<a id="limites"></a>
## 29. Conditions de disponibilité et limites

| Sujet | État à retenir pour présenter l’application fidèlement |
|---|---|
| Fonction intégrée | Peut nécessiter un privilège, une connexion active, des credentials et une ressource compatible. |
| Services système | Galaris, Chat, Documents, Memory, Partage de fichiers, Agenda, Contact et Travaux sont obligatoires ; cette activation n’accorde pas de nouveaux droits sur les ressources. |
| Assistant initial | Galaris est proposé une seule fois, avec le harnais interne et Agent et Services actifs à sa création ; modifications, révocations et suppression sont conservées. Un modèle utilisable reste requis. |
| Administration déléguée | La portée locale de chaque connexion borne la délégation ; Agent vérifie aussi les droits du responsable. Services exige `all` pour le catalogue global. L’agent ne peut s’attribuer de capacité administrative. |
| Autorisation permanente | Active une seule fonction sur une connexion, sans lever les ACL, blocages ou préconditions de la ressource. |
| Indexation des fichiers | Catalogue privé par agent, accès source actuel, regroupement des copies par SHA-256 ; découverte dépendante du provider, sans garantie de couverture exhaustive d’un parcours partiel. |
| Graphe mémoire | 3D uniquement, chargement spatial client, représentants des éléments masqués et actualisation préservant la navigation ; WebGL requis. Carte serveur encore prévue. |
| Analyse documentaire | Lots reprenables dans app.llm, sans Process ; couverture des unités fournie distincte de la justesse des réponses et aucun rejeu automatique d’une inférence interrompue. |
| Document et mémoire | Résumé et mots-clés courants possédés par Document, sans historique propre ; souvenirs privés et références facultatives du graphe sans effet sur les droits source. |
| Miniatures | WebP courant unique pour un document ; dérivés par version pour les fichiers. Une miniature Office ne constitue pas une visionneuse plein écran. |
| Préconfiguration OpenRouter | Réservée aux bases neuves, sans clé ni appel réseau ; les neuf références livrées restent modifiables et leur disponibilité distante n’est pas garantie. |
| API de profils | Code stable, usages disponibles de tous les profils, jeton utilisateur autorisé ; un usage manquant n’emprunte pas un autre profil. |
| Décisions spécialisées | Facultatives, via l’adaptateur OpenRouter disponible ; repli gouverné dans le même profil, sans probabilités inventées ni gain systématique promis. |
| Quotas ChatGPT | Fenêtres fournies pour l’ensemble du compte, consultées à un instant donné ; ni quota par agent ni budget de facture API. |
| Harnais gérés | Standard/high via la passerelle Galaris. Multitâche pour Codex et DeepSeek Harness qualifiés, selon la capacité du scheduler et le plafond du harnais. Hermès a un créneau par agent. Le transport générique dispose d’un créneau et de l’exécution standard. |
| Synchronisation des compétences | Appliquée avant une nouvelle exécution, sans interrompre un travail ; une continuation distante conserve son contexte antérieur et un échec de projection bloque le démarrage. |
| Routage | Seuls les couples EXEC/PLAN et effort déclarés par le harnais sont disponibles. |
| Inférence durable | Préparation sans appel fournisseur, démarrage, commandes avec révision et échéance globale optionnelle ; reconnexion au flux sans génération, reprise explicite potentiellement facturée. |
| Chat natif | Humain–agent ; les salons de groupe de transports externes ne constituent pas une messagerie native universelle entre humains. |
| Apprentissage de compétences | Objectif périodique par agent, preuves issues de travaux distinctes et seuil de fiabilité. |
| Collaboration documentaire | Sauvegarde, révisions, conflits et partage ; pas une promesse de coédition simultanée caractère par caractère. |
| Formats documentaires | `app.document` réunit Texte (HTML, `document://`), Données (JSON, `data://`) et Carte mentale (arborescence JSON, `document://`). Chaque document conserve ses droits et ses versions. |
| Applications documentaires | Affichage automatique de HTML/CSS/JavaScript isolés et texte éditable, sans vue Source ; les ressources externes ordinaires sont bloquées. Le CPU et la mémoire du navigateur ne sont pas plafonnés par ce mécanisme. |
| Accès applicatif aux Datasets | Droits actuels du lecteur et accord personnel pour la version du document ; refus par défaut. L’accès en écriture permet aussi un remplacement complet, sans permission « ajout uniquement » distincte. |
| Données et quotas applicatifs | JSON borné, sans schéma métier imposé ; 30 écritures et 4 000 000 octets résultants par minute et couple utilisateur–Dataset, partagés entre applications. |
| Export des applications | Capture statique du rendu courant, sans réexécution ni écriture supplémentaire ; largeur recalculée pour l’impression/PDF, indépendamment du panneau ouvert. |
| « Public » documentaire | Accès dans l’application ; pas un lien anonyme de publication web. |
| Dossier documentaire | Classement personnel avec référence stable et partage automatique sur les documents repartageables ; la visibilité des ancêtres dans Memory suit les documents lisibles sans ouvrir leurs voisins. |
| Pièces jointes | Identité et structure en Memory ; quatre analyses Dream optionnelles, désactivées par défaut, complètent les descriptions vides. Dans Dream, la vidéo est traitée par son audio uniquement. Les descriptions produites par `image_read` sont aussi persistées. |
| Entrées multimodales natives | Images, audios, vidéos et PDF joints peuvent atteindre directement le modèle du harnais interne, selon ses capacités et celles du transport. Droits, formats et budget d’octets restent contrôlés ; les outils spécialisés et replis sont conservés. |
| Affichage documentaire agentique | `document_show` ouvre un document autorisé dans le salon texte interne de l’agent ; absent des travaux, de la voix et des canaux externes, sans effet sur les ACL. |
| Classement des Goals | Description HTML dans le Goal ; seul le suivi est un document, créé non classé et librement classable par chaque utilisateur. Aucun dossier ni rangement automatique de livrables. |
| Partage PDF natif | Dépend du navigateur ; téléchargement proposé à défaut, sans publier automatiquement le document. |
| YouTube | Sous-titres publics disponibles ; ni téléchargement universel ni accès aux vidéos privées. |
| Providers IA et messagerie | Capacités variables ; un bridge ne donne pas automatiquement toute l’API de son fournisseur. |
| Budget | Limite d’admission basée sur consommation/réservations ; pas un plafond garanti de facture. |
| Reprise | Dépend de l’état et des preuves d’effets ; une action externe ambiguë peut exiger une résolution explicite. |
| Remplacement de travail | Décision explicite ; coordination des descendants et runs Process, avec preuve d’arrêt de chacun. Goals et attentes non prises en charge sont refusés ; l’arrêt distant incertain bloque le successeur. |
| Demande et travaux indépendants | La demande source d’un travail reste distincte de son complément de contexte ; un travail indépendant ou un amendement refusé ne remplace pas silencieusement les travaux existantes. |
| Erreur d’outil | Une erreur observée revient à l’agent pour décision ; une interruption sans réponse demeure soumise à réconciliation. Les budgets globaux restent applicables. |
| Stockage local | Disponible pour l’agent seulement si une console est configurée et active. |
| PWA | Installation et session persistante ; les traitements requièrent le serveur. |
| Mémoire | Rappel borné et gouverné ; pas une garantie de rappeler chaque souvenir à chaque demande. |
| Temporalité mémoire | Ancrage partiel et anticipation, distincts de la validité ; pas de notification ni de déclenchement automatique. La simulation utilise les droits et données actuels. |
| Collections de plan | Inventaire figé et exécution séquentielle par vagues ; jusqu’à 1 000 éléments par collection, sans promesse de parallélisme. |
| Permissions navigateur | Réseau local interdit par défaut ; un accord mémorisé ne contourne pas les filtres de la connexion. |
| Sujet précoce | Classement parallèle si Décision et texte Dream sont configurés ; aucune attente d’admission, aucun droit supplémentaire et aucun rejeu automatique d’une recherche déjà faite. |
| Documentation produit | Accès Administration et fonctions documentaires nécessaires ; lecture seule, recherche lexicale disponible immédiatement, enrichissement vectoriel et recherche hybride si configurés ; plans prospectifs et configuration réelle à vérifier séparément. |
| Lab agentique | Connexion et compétence optionnelles, inactives globalement par défaut ; seule la compétence est attribuée individuellement à l’assistant Galaris initial. Les benchmarks IA n’appliquent pas automatiquement leurs réglages à la production. Les campagnes Process exécutent de vrais runs et leurs effets. Captures et diagnostics exigent l’inspection Admin. |
| Génération synthétique | De 1 à 20 cas adaptés au mécanisme et éventuellement au contexte d’un jeu ; tous restent brouillons et le jeu est enregistré intégralement ou pas du tout. |
| Notes et revues du Lab | Une note absente ne vaut pas zéro ; avis agents, revues humaines et juge restent distincts. Les comparaisons descriptives ne prouvent pas une supériorité statistique. |
| Webhook générique | Aucun endpoint actif ; les callbacks et entrées des intégrations dédiées gardent leurs contrats propres. |
| Traces | Restitution de ce que le provider/runtime expose, avec limites et expurgation. |
| Organisation du travail | Actions directes, suivi durable par jalons ou clarification avant exécution ; progrès déclaré distinct des preuves de réussite. |
| Portée d’exécution | Exigences et cibles sourcées pour les nouveaux travaux ; contrôles d’effets pour les fonctions qui les déclarent, sans remplacer ACL et autorisations natives. |
| Bilan après échec | Clôture indépendante explicitement demandée ; conserve l’échec du parent et s’actualise après retry manuel. |
| Preuve de livraison | Artefact actif et reçu concordants pour la validation du plan ; un autre fichier livré ne valide pas le résultat demandé. |
| Samba | SMB 2–3 signé, chiffrement SMB 3 optionnel, compte distant et TCP 445 joignable ; aucun montage ni lien public. |
| Réseau messagerie | WhatsApp exige HTTPS public ; OneBot une adresse joignable. Les avertissements de l’interface ne certifient pas la connectivité. |
| Processus natifs | Sous-ensemble BPMN exécutable v1/v2, avec données propres aux runs. Un résultat d’effet incertain exige une réconciliation. Les retries et handlers de secours automatiques sont indisponibles. |
| Python natif | Calcul pur Monty borné et isolé ; ni CPython généraliste, ni packages, réseau ou capacités hôte implicites. Une activité Programme nécessite un exécuteur qualifié. |
| Espace de code | Checkout SSH existant et runtime code-server requis ; droits de dépôt indépendants, pas de coédition des buffers ni d’autorisation implicite de publier. L’aperçu Markdown natif reste limité sous Firefox. |
| Fichiers internes | `file://` identifie des octets immuables, sans ouvrir le disque de l’hôte ; propriétaires et références métier gouvernent chaque lecture. |
| Autorisations des harnais | Accords mémorisables par type exact pour les harnais externes gérés, sans mode global d’approbation automatique ni contournement des droits. |
| Extensions conditionnelles | Les contrats d’exécuteur Programme et les plans VNC ne constituent pas un éditeur de bureau distant ou un moteur universel de documents JSON livré. |

Le logiciel fournit des contrats d’extension pour les providers de fichiers, les convertisseurs
d’aperçu, les bridges, les harnais, les mécanismes Dream et les contributions DbAdmin.

<a id="mcp"></a>
## 30. Inventaire des fonctions accessibles aux agents

Cet inventaire reprend les fonctions natives par usage.
Il couvre aussi les fonctions réservées aux contrôleurs conversationnels ou à l’administration.
Toutes ne sont donc pas visibles simultanément par chaque agent. Les schémas d’arguments complets
sont exposés par MCP ; leurs sources sont reliées aux sections métier ci-dessus.

Les fonctions d’un **serveur MCP externe** sont découvertes à la connexion : leur liste dépend des
serveurs ajoutés par l’installation et peut évoluer indépendamment du dépôt. Elles apparaissent
avec leur description et leur état dans le catalogue effectif de l’agent. Les capacités propres aux
runtimes externes et les mécanismes de chargement d’outils ne sont pas comptés comme nouvelles
fonctions natives dans cette table.

Les appels vocaux, l’inspection des tours et les choix en attente appartiennent au Service **Chat**.
**Galaris** porte la documentation, l’inspection des appels LLM et les incidents.
Le pilotage des expériences appartient au Service optionnel **Lab**. Les commandes système restent soumises à
leur contexte : un service obligatoire n’expose pas ses fonctions de conversation aux travaux.
Les colonnes « Famille » indiquent le namespace déclaré ou le Service Topics qui sélectionne ses
fonctions explicitement. Pour Messenger, la connexion de transport détermine le Service concret.

### Agents, travaux et conversations

| Fonction | Famille | Action et résultat |
|---|---|---|
| `agent_list` | `agent` | Lister les agents disponibles avec une fiche abrégée et l’URI de leur profil courant. |
| `agent_get` | `agent` | Lire l’identité, la personnalité et la fiche de poste complètes d’un agent, avec son URI relisible via `file_read`. |
| `team_list` | `agent` | Découvrir les équipes, y compris vides, avec recherche, pagination et effectifs humains/agents, sans accorder de droits. |
| `team_members` | `agent` | Lire les membres actifs d’une équipe, filtrés par nom et nature humaine/agent, sans exposer les détails des comptes humains. |
| `work_run` | `work` | Depuis le chat, créer, amender ou remplacer un travail sans `agent_id`, avec contrôle de portée et de révision. En exécution, indiquer `agent_id` pour déléguer à un collègue autorisé et recevoir l’URI de la travail délégué. |
| `work_get` | `work` | Lire l’état opérationnel compact, la révision, la progression, les jalons, la prochaine action, les attentes et le résultat disponible. |
| `work_update` | `work` | Enregistrer le suivi par jalons du travail courant avec contrôle de propriétaire, phase et révision ; préserver les checkpoints et justifier la révision d’un jalon terminé. |
| `work_cancel` | `work` | Annuler un travail en conversation. En exécution, arrêter une autre travail racine active et ses descendants inachevés. Préserver les résultats terminaux. |
| `work_list` | `work` | Lister les travaux récentes du périmètre de conversation. |
| `work_pause` | `work` | Suspendre un travail et ses descendants inachevés. |
| `work_resume` | `work` | Reprendre une pause utilisateur ou relancer un travail en échec ou bloquée et relançable, selon son état enregistré. |
| `chat_choice_resolve` | `chat` | Résoudre une interaction en attente à partir d’une réponse humaine comprise sans ambiguïté. |
| `process_start_conversation` | `process` | Lancer un processus affecté et le rattacher à la conversation sans attendre sa fin. |
| `process_prepare` | `process` | Préparer les entrées vérifiées d’un Process affecté dans un dossier durable propre au participant ; recueillir les informations manquantes sans démarrer ses activités. |
| `document_show` | `document` | Demander l’ouverture d’un document lisible dans le salon texte interne courant de l’agent, après contrôle des droits et de la fraîcheur ; ne partage rien et ne s’exécute pas dans un travail. |
| `chat_screenshot` | `chat` | Demander une capture au client desktop à l’origine du tour texte et recevoir son URI privée après confirmation. |
| `chat_round_get` | `chat` | Inspection administrative complète d’un round : messages, tentatives, travaux créées/amendées, processus, résultat et appels. |

### Conversation : code et activités humaines

| Fonction | Famille | Action et résultat |
|---|---|---|
| `chat_repository_show` | `chat` | Présenter le checkout Git de la Console dans le Chat, avec référence, branche et ouverture facultative de fichier/diff sous droits. |
| `process_pending` | `process` | Lister les questions et activités Process en attente dans la portée exacte de la conversation, avec contrats et pagination. |
| `process_respond` | `process` | Remettre la réponse humaine choisie, valider ses valeurs/fichiers et enregistrer un reçu idempotent sans relancer le processus. |

### Administrer les agents

Les 34 fonctions exigent la connexion Agent, les permissions courantes et les droits du responsable.

| Fonction | Famille | Action et résultat |
|---|---|---|
| `agent_create` | `agent` | Créer un agent avec responsable explicite et harnais interne. |
| `agent_update` | `agent` | Modifier les champs autorisés, en conservant le code permanent. |
| `agent_delete` | `agent` | Supprimer un agent administrable, sans auto-suppression. |
| `agent_options` | `agent` | Découvrir les valeurs et cibles admissibles pour l’administration. |
| `agent_avatar_set` | `agent` | Enregistrer un avatar depuis une URI canonique autorisée. |
| `agent_avatar_delete` | `agent` | Retirer l’avatar de la cible autorisée. |
| `agent_avatar_generate` | `agent` | Générer avec le modèle image de l’appelant et attendre l’enregistrement. |
| `agent_team_list` | `agent` | Lister les appartenances d’un agent autorisé. |
| `agent_team_set` | `agent` | Remplacer explicitement les appartenances admissibles. |
| `agent_service_list` | `agent` | Lister les Services accessibles pour la cible administrable. |
| `agent_connection_list` | `agent` | Lister les connexions de la cible dans le périmètre délégué. |
| `agent_connection_get` | `agent` | Lire une connexion avec secrets masqués et héritage. |
| `agent_connection_create` | `agent` | Créer une connexion optionnelle admissible. |
| `agent_connection_update` | `agent` | Modifier une connexion sans changer son identité. |
| `agent_connection_delete` | `agent` | Supprimer une connexion optionnelle autorisée. |
| `agent_connection_params_set` | `agent` | Configurer en lot les paramètres locaux admissibles. |
| `agent_connection_param_delete` | `agent` | Retirer une valeur locale de paramètre. |
| `agent_connection_function_list` | `agent` | Lire les modes de fonctions de la connexion. |
| `agent_connection_function_set` | `agent` | Définir une surcharge locale ou rétablir l’héritage. |
| `agent_harness_get` | `agent` | Lire la configuration et les possibilités du harnais. |
| `agent_harness_set` | `agent` | Sélectionner un harnais compatible selon les blocages. |
| `agent_harness_reset` | `agent` | Réinitialiser la configuration du harnais selon son contrat. |
| `agent_harness_status` | `agent` | Consulter l’état courant du harnais de la cible. |
| `agent_harness_action` | `agent` | Exécuter une action de cycle de vie proposée par le harnais. |
| `agent_harness_logs` | `agent` | Lire des logs bornés et expurgés. |
| `agent_harness_blockers` | `agent` | Lister les travaux qui empêchent une opération de harnais. |
| `agent_title_list` | `agent` | Lister les civilités avec pagination. |
| `agent_title_create` | `agent` | Créer une civilité avec droits globaux. |
| `agent_title_update` | `agent` | Modifier une civilité avec droits globaux. |
| `agent_title_delete` | `agent` | Supprimer une civilité non référencée, avec droits globaux. |
| `agent_group_list` | `agent` | Lister les groupes d’agents accessibles. |
| `agent_group_create` | `agent` | Créer un groupe partagé avec droits globaux. |
| `agent_group_update` | `agent` | Modifier un groupe partagé avec droits globaux. |
| `agent_group_delete` | `agent` | Supprimer un groupe en détachant ses liens et accès associés. |

### Administration déléguée des Services

Les 22 fonctions exigent Services. Les définitions intégrées et les délégations humaines restent protégées.

| Fonction | Famille | Action et résultat |
|---|---|---|
| `service_list` | `service` | Lister les Services du catalogue global. |
| `service_get` | `service` | Lire une définition, sa version et ses réglages expurgés. |
| `service_create` | `service` | Créer une définition sans secret ou adopter un candidat humain testé. |
| `service_update` | `service` | Modifier une définition personnalisée à la version attendue. |
| `service_impact` | `service` | Examiner les dépendances directes avant suppression. |
| `service_delete` | `service` | Supprimer une définition sans dépendance, sans cascade implicite. |
| `service_global_params_set` | `service` | Configurer atomiquement les valeurs globales et leur caractère imposé. |
| `service_mcp_test` | `service` | Tester un candidat HTTP/SSE sans sauvegarde ni fonction métier. |
| `service_function_list` | `service` | Lister les fonctions et leur état global. |
| `service_function_get` | `service` | Lire le schéma détaillé et l’état d’une fonction. |
| `service_function_set` | `service` | Configurer le mode global et signaler les surcharges locales. |
| `service_connection_list` | `service` | Lister les connexions avec pagination. |
| `service_connection_get` | `service` | Lire la connexion et ses valeurs masquées. |
| `service_connection_create` | `service` | Créer une connexion initialement inactive. |
| `service_connection_update` | `service` | Modifier la connexion à sa version attendue. |
| `service_connection_delete` | `service` | Supprimer une connexion optionnelle autorisée. |
| `service_connection_params_set` | `service` | Écrire les paramètres locaux en lot atomique. |
| `service_connection_param_delete` | `service` | Retirer explicitement un paramètre local. |
| `service_connection_test` | `service` | Diagnostiquer la connexion, même inactive, sans l’activer. |
| `service_connection_function_list` | `service` | Lister les permissions effectives et la disponibilité locale. |
| `service_connection_function_set` | `service` | Configurer le mode local ou rétablir l’héritage. |
| `service_catalog_refresh` | `service` | Rafraîchir directement les catalogues, avec résultats partiels et reprise ciblée. |

### Analyse documentaire

| Fonction | Famille | Action et résultat |
|---|---|---|
| `document_analyze` | `document` | Lancer une analyse privée reprenable d’une URI, sous budget d’appels. |
| `document_analysis_get` | `document` | Lire progression, réponse et couverture après contrôle de source. |
| `document_analysis_cancel` | `document` | Demander l’arrêt en conservant les lots terminés. |

### Objectifs

| Fonction | Famille | Action et résultat |
|---|---|---|
| `goal_create` | `goal` | Créer un Goal avec agent responsable, référent humain et déclencheur/fréquence. |
| `goal_update` | `goal` | Modifier les champs autorisés d’un Goal avec la révision attendue. |
| `goal_update_suivi` | `goal` | Remplacer le suivi HTML d’un Goal visible sans modifier arbitrairement son état. |
| `goal_pause` | `goal` | Suspendre les prochains cycles. |
| `goal_resume` | `goal` | Reprendre un Goal, y compris redémarrer un objectif terminé en conservant son historique. |
| `goal_complete` | `goal` | Marquer l’objectif terminé et arrêter les cycles futurs. |
| `goal_run_now` | `goal` | Demander un cycle immédiat selon les conditions d’activation et de disponibilité. |
| `goal_ask_referrer` | `goal` | Poser une question corrélée au référent humain, attendre sa réponse et appliquer rappels/pause. |
| `goal_retrospective_evidence` | `goal` | Pendant l’auto-apprentissage, échantillonner ses propres travaux terminées sur une période de la cadence et lire les observations expurgées et références de preuve. |
| `goal_retrospective_learn` | `goal` | Appliquer une amélioration étayée à une compétence personnelle pendant la rétrospective. |
| `goal_retrospective_record` | `goal` | Enregistrer le suivi HTML de la rétrospective active avec la révision attendue. |
| `goal_delete` | `goal` | Supprimer logiquement un Goal lorsque aucun cycle inachevé ne l’empêche. |

La lecture des Goals et cycles utilise aussi `file_list`, `file_search` et `file_read` sur leurs
collections `galaris://`. La gestion de tous les Goals exige la connexion spécialisée ; les actions
ordinaires restent dans le périmètre de l’agent.

### Contacts privés

| Fonction | Famille | Action et résultat |
|---|---|---|
| `contact_list` | `contact` | Rechercher et paginer le carnet privé de l'agent appelant. |
| `contact_get` | `contact` | Lire sa propre fiche Contact, ses identités et coordonnées par UUID. |
| `contact_create` | `contact` | Créer un contact privé avec nom et mail, téléphone ou adresse ; accord demandé par défaut, sans message sortant. |
| `contact_update` | `contact` | Modifier nom et coordonnées du contact propriétaire, sans changer ses identités ; accord demandé par défaut. |

### Mémoire, partage et compétences

| Fonction | Famille | Action et résultat |
|---|---|---|
| `memory_remember` | `memory` | Acquérir un fait atomique structuré rare et important (sujet, propriété, valeur), avec sources et temporalité facultative ; le serveur construit le HTML et Dream extrait les faits ordinaires. |
| `memory_upcoming` | `memory` | Paginer les souvenirs autorisés correspondant à maintenant ou à la fenêtre d’anticipation, indépendamment de la similarité textuelle ; ne programme aucune notification. |
| `memory_forget` | `memory` | Oublier définitivement un souvenir autonome et ses versions admissibles ; les mémoires documentaires ne peuvent pas être oubliées indépendamment du document. |
| `memory_summarize` | `memory` | Synthétiser avec le modèle de l’agent faits attribués, décisions, engagements et questions ouvertes, au maximum 200 messages et 32 000 caractères, sans remplacement des souvenirs existants ni stockage après erreur modèle. |
| `document_sharing` | `document` | Lire partages, destinataires possibles et version de verrouillage ; recherche/filtre/pagination des destinataires. |
| `document_share` | `document` | Partage ciblé pour un document de travail propriétaire. |
| `document_chart` | `document` | Préparer le HTML éditable d’un graphique à partir de 1 à 20 couples libellé/valeur. L’insertion est une écriture distincte. |
| `document_revision_list` | `document` | Paginer les révisions de contenu enregistrées d’un document accessible, de la plus récente à la plus ancienne. |
| `document_revision_compare` | `document` | Comparer deux révisions enregistrées et, pour un format de dessin compatible, les changements de pixels dans une région facultative. |
| `skills_list` | `skills` | Découvrir les compétences dans le périmètre administrable/autorisé. |
| `skill_read` | `skills` | Lire une compétence et ses informations ; fichiers auxiliaires accessibles via la façade de ressources. |
| `skill_update` | `skills` | Modifier le libellé du package avec sa révision attendue. |
| `skill_set_enabled` | `skills` | Activer/désactiver un personnel pour son propriétaire ou un générique pour tous avec administration explicite, portée globale et révision attendue. |
| `skill_delete` | `skills` | Supprimer un package utilisateur et ses fichiers avec contrôle de portée et révision. |
| `skill_set_authorization` | `skills` | Affecter une compétence générique à un agent du périmètre délégué. |
| `skill_set_category_authorization` | `skills` | Régler l'autorisation d'une catégorie générique pour un agent. |
| `skill_release_ownership` | `skills` | Convertir explicitement un personnel en générique, sans activation automatique, avec reçu rejouable. |

### Sujets

| Fonction | Famille | Action et résultat |
|---|---|---|
| `topic_list` | `topic` | Rechercher/lister les sujets globaux. |
| `file_read` | `file_sharing` | Lire un sujet via `galaris://topic/<uuid>`. |
| `topic_items_list` | `topic` | Lister les éléments rattachés avec leur type et leur identifiant exact. |
| `topic_create` | `topic` | Créer un dossier thématique. |
| `topic_update` | `topic` | Modifier ses métadonnées sous contrôle de révision. |
| `topic_item_move` | `topic` | Réaffecter un item identifié par son type vers un autre sujet. |
| `topic_merge` | `topic` | Fusionner les sujets en conservant les contenus et leurs relations admissibles. |
| `topic_split` | `topic` | Créer une séparation à partir des éléments sélectionnés. |

### Fichiers

| Fonction | Famille | Action et résultat |
|---|---|---|
| `file_schemes` | `file_sharing` | Découvrir les schémas, exemples et capacités accessibles à cet agent. |
| `file_list` | `file_sharing` | Lister une collection de fichiers, pièces jointes ou objets projetés. |
| `file_info` | `file_sharing` | Lire les métadonnées et les capacités d’une ressource. |
| `dataset_query` | `file_sharing` | Interroger un document Données autorisé : filtres JSON, projection, tri, pages et agrégats, avec révision attendue. |
| `file_search` | `file_sharing` | Rechercher noms/contenus d’une collection ou passages RAG d’un fichier documentaire exact, avec pages, positions et droits revérifiés ; conserver le rappel hybride et les chemins autorisés pour Memory. |
| `file_read` | `file_sharing` | Lire une page de texte/blocs HTML, le JSON d’un Dataset paginé en caractères ou un binaire borné, avec suite de lecture et révision. |
| `file_to_pdf` | `file_sharing` | Convertir une ressource autorisée en PDF validé, sans modèle ni Console, dans une destination explicite sans écrasement ; restituer pages et avertissements. |
| `file_create` | `file_sharing` | Créer une ressource texte/binaire, une pièce jointe, un Document HTML `document://` ou un Dataset JSON `data://`, avec son contenu complet. |
| `file_write` | `file_sharing` | Remplacer le contenu selon ses préconditions et la révision attendue ; conserver le type du document et valider le JSON d’un Dataset. |
| `file_append` | `file_sharing` | Ajouter du texte ou des blocs HTML à une ressource compatible ; le résultat complet d’un Dataset doit rester du JSON valide. |
| `file_edit` | `file_sharing` | Remplacer une plage de blocs HTML ou de lignes JSON/texte avec contrôle de révision si requis. |
| `file_copy` | `file_sharing` | Copier entre URI, y compris vers une collection conservant le nom source ; une source JSON copiée vers `data://` crée un Dataset. |
| `file_move` | `file_sharing` | Déplacer/renommer si les providers supportent les mutations requises. |
| `file_rename` | `file_sharing` | Renommer selon les capacités du provider ; titres Texte/Données à URI stable avec `expected_lock_version` issu de `file_info`. |
| `file_delete` | `file_sharing` | Supprimer les ressources autorisant la suppression générique ; les objets protégés utilisent leur domaine. |

Les applications dans les documents utilisent le SDK `galaris.datasets` dans leur navigateur,
distinct des outils MCP de l’agent. Les accords personnels application–Dataset se gèrent dans
l’interface humaine et ne sont pas exposés comme fonctions MCP.

### Web et console

| Fonction | Famille | Action et résultat |
|---|---|---|
| `search_web` | `browser` | Interroger SearXNG, restituer les sources et signaler résultats partiels, dégradation ou échec de recherche. |
| `rest_request` | `rest` | Appeler un endpoint relatif au Service et au compte autorisés. Retourner le statut, les en-têtes et le corps. |
| `services_list` | `service` | Consulter les fonctions MCP autorisées et distinguer celles présentes dans l’exécution de celles exigeant un nouveau contexte. |
| `browser_open` | `browser` | Ouvrir une page dans une nouvelle session isolée, avec viewport optionnel. |
| `browser_navigate` | `browser` | Changer d’URL dans la session. |
| `browser_content` | `browser` | Lire contenu accessible et références d’éléments ; poursuivre par offset. |
| `browser_screenshot` | `browser` | Capturer la page actuelle entière en parties bornées. |
| `browser_click` | `browser` | Cliquer sur une référence d’élément observée. |
| `browser_type` | `browser` | Remplacer la valeur d’un champ et éventuellement soumettre. |
| `browser_press` | `browser` | Envoyer une touche ou un raccourci. |
| `browser_scroll` | `browser` | Faire défiler verticalement. |
| `browser_back` | `browser` | Revenir dans l’historique de navigation. |
| `browser_close` | `browser` | Fermer la session et libérer son contexte. |
| `console_status` | `console` | Vérifier SSH, SFTP, home, version/capacités du helper et support des commandes durables et de leur récupération. |
| `console_exec` | `console` | Exécuter une commande en attendant sa fin. |
| `console_start` | `console` | Démarrer une commande durable dans le mode avancé. |
| `console_poll` | `console` | Lire sa nouvelle sortie depuis un curseur. |
| `console_write` | `console` | Écrire sur son entrée standard. |
| `console_stop` | `console` | Arrêter son groupe de processus. |

### Messagerie et voix

| Fonction | Famille | Action et résultat |
|---|---|---|
| `messenger_list_rooms` | `messenger` | Lister les salons accessibles par la connexion résolue. |
| `messenger_room_history` | `messenger` | Lire l’historique paginé avec fichiers dans leur message d’origine. |
| `messenger_search_users` | `messenger` | Chercher des utilisateurs parmi les canaux actifs et restituer leurs identifiants exacts. |
| `messenger_room_send_message` | `messenger` | Envoyer un message Markdown à un salon/conversation. |
| `messenger_send_message_to_user` | `messenger` | Envoyer à un utilisateur résolu, avec canal explicite si nécessaire ; coordonner une demande à un autre agent. |
| `messenger_room_send_file` | `messenger` | Joindre au salon un fichier fourni par URI canonique. |
| `messenger_send_file_to_user` | `messenger` | Livrer un fichier canonique à un utilisateur précis. |
| `messenger_send_audio_message` | `messenger` | Produire une note MP3 avec la TTS de l’agent et la livrer au salon déterminé pour le destinataire. |
| `voice_call_start` | `chat` | Démarrer un appel via le provider vocal de la connexion. |
| `voice_call_stop` | `chat` | Terminer l’appel concerné, avec contrôle du périmètre. |
| `voice_call_list` | `chat` | Lister les appels vocaux accessibles. |
| `voice_turn_get` | `chat` | Lire le dossier administratif complet d’un tour vocal et ses appels corrélés. |

### Médias

| Fonction | Famille | Action et résultat |
|---|---|---|
| `image_generate` | `multimedia` | Générer, modifier ou composer une image avec références et destination ; rendre les dimensions réelles. |
| `image_read` | `multimedia` | Analyser une image par URI et persister sa description : compagnon Memory d’une pièce jointe documentaire active ou mémoire privée du couple agent/URI ; un échec de stockage interdit le succès. |
| `audio_transcribe` | `multimedia` | Transcrire audio/vidéo ou récupérer les sous-titres YouTube, conserver le verbatim et synthétiser les contenus longs. |
| `image_from_pdf` | `multimedia` | Rendre une page physique de PDF en PNG fidèle dans une destination autorisée, sans inférence ni OCR, en conservant l’original. |
| `audio_listen` | `multimedia` | Analyser sons, musique et événements audibles selon une question. |
| `video_read` | `multimedia` | Analyser une vidéo et compléter les images par des sous-titres fournis/intégrés ou une transcription, avec provenance et couverture explicites. |
| `sound_generate` | `multimedia` | Lancer une génération de bruitages. |
| `music_generate` | `multimedia` | Lancer une génération musicale. |
| `video_generate` | `multimedia` | Lancer une génération vidéo. |
| `multimedia_get_run` | `multimedia` | Lire l'état d'une génération et les URI des fichiers finaux. |

### Mail

| Fonction | Famille | Action et résultat |
|---|---|---|
| `mail_connection_status` | `mail` | Vérifier la disponibilité de la connexion courrier. |
| `mail_process` | `mail` | Autoriser le traitement d'un message INBOX avant lecture et admission ; Contacts exacts ou accord humain selon la politique, sans accord d'envoi. |
| `mail_list_mailboxes` | `mail` | Lister les dossiers IMAP. |
| `mail_search` | `mail` | Rechercher des messages avec les critères admis. |
| `mail_get` | `mail` | Lire un message et ses parties accessibles par une référence opaque. |
| `mail_send` | `mail` | Préparer/envoyer un nouveau mail idempotent, avec validation humaine si configurée. |
| `mail_reply` | `mail` | Préparer/envoyer une réponse rattachée au message d’origine. |
| `mail_forward` | `mail` | Préparer/envoyer un transfert avec les éléments prévus. |
| `mail_set_flags` | `mail` | Modifier les indicateurs du message. |
| `mail_move` | `mail` | Déplacer un message vers un dossier. |
| `mail_trash` | `mail` | Mettre un message à la corbeille. |

### Calendrier

| Fonction | Famille | Action et résultat |
|---|---|---|
| `calendar_list` | `calendar` | Découvrir les calendriers de la connexion active. |
| `calendar_events` | `calendar` | Lire les occurrences dans une période. |
| `calendar_event_get` | `calendar` | Lire un événement et sa révision dans la copie locale, avec identité d’occurrence facultative et état de synchronisation distinct. |
| `calendar_actions` | `calendar` | Lister les actions d’assistant configurées pour un événement autorisé. |
| `calendar_action_set` | `calendar` | Créer ou modifier sous révision une action avant/après le début ou la fin d’un événement, sans notification immédiate. |
| `calendar_is_available` | `calendar` | Tester une plage et rendre les conflits. |
| `calendar_find_free_slots` | `calendar` | Rechercher des créneaux libres selon durée, calendriers et préférences. |
| `calendar_create_event` | `calendar` | Ajouter un événement à un calendrier inscriptible. |
| `calendar_update_event` | `calendar` | Modifier un événement précis. |
| `calendar_delete_event` | `calendar` | Supprimer un événement précis. |

### Processus personnels

| Fonction | Famille | Action et résultat |
|---|---|---|
| `file_list` | `file_sharing` | Découvrir les processus via `galaris://processes/`. |
| `file_read` | `file_sharing` | Lire une définition, ses paramètres et son contrat de lancement. |
| `process_start` | `process` | Démarrer un workflow avec entrée, fichiers et suivi durable. |
| `file_list` | `file_sharing` | Lister les exécutions autorisées via `galaris://processes/runs/`. |
| `file_read` | `file_sharing` | Lire statut, sortie, ressources et erreur d’un run. |
| `process_analyze_run` | `process` | Produire/lire une analyse du dossier de run autorisé. |

### Processus natifs : définition, activités et débogage

| Fonction | Famille | Action et résultat |
|---|---|---|
| `file_read` | `file_sharing` | Lire l’avancement opérationnel, les attentes, dernières activités et actions disponibles d’un run autorisé. |
| `file_read` | `file_sharing` | Lire BPMN courant, graphe, instructions et acteurs pour auditer une définition accessible. |
| `process_create` | `process` | Créer un processus BPMN privé depuis un graphe ou XML, avec code immuable. |
| `process_update` | `process` | Modifier une définition avec révision attendue ; les runs actifs gardent leur graphe figé. |
| `process_validate` | `process` | Valider graphe ou BPMN sans sauvegarde ni effet métier. |
| `process_history` | `process` | Lire les sauvegardes paginées de la définition. |
| `process_restore` | `process` | Restaurer une sauvegarde comme nouvelle version courante sous contrôle de révision. |
| `process_archive` | `process` | Archiver ou réactiver une définition sans effacer ses runs. |
| `process_share` | `process` | Accorder/retirer à un agent lecture ou édition en tant que propriétaire. |
| `process_activity_complete` | `process` | Remettre les sorties validées de l’activité Process courante et un message facultatif ; réservé à son travail. |
| `process_activity_question` | `process` | Poser une question corrélée au lanceur humain et suspendre l’activité courante jusqu’à réponse. |
| `file_read` | `file_sharing` | Lire le graphe figé, les données et les événements récents d’un run. |
| `process_run_children` | `process` | Lister les enfants immédiats autorisés, sans plafond de profondeur métier. |
| `process_run_occurrence` | `process` | Inspecter une occurrence exacte : prompts, entrées/sorties, tentatives, travaux et enfants. |
| `process_run_metrics` | `process` | Lire coûts/tokens directs et inclusifs, comptabilité par travail et couverture partielle. |
| `process_run_control` | `process` | Persister pause, reprise, pas ou points d’arrêt avec clé de commande idempotente et révision. |
| `process_run_cancel` | `process` | Demander l’annulation et confirmer la terminaison réelle des activités admises. |
| `process_run_retry` | `process` | Relancer explicitement un run terminal avec ses entrées et la dernière définition ; clé idempotente requise. |

### Administration des moteurs et exécutions

| Fonction | Famille | Action et résultat |
|---|---|---|
| `process_admin_engines` | `process` | Lister les moteurs disponibles et leurs capacités. |
| `process_admin_sync` | `process` | Synchroniser les définitions depuis un moteur. |
| `process_admin_list` | `process` | Lister les définitions de tous les agents dans le périmètre administrateur. |
| `process_admin_get` | `process` | Lire une définition administrative. |
| `process_admin_create` | `process` | Créer une définition et son affectation. |
| `process_admin_update` | `process` | Modifier définition, moteur ou affectation. |
| `process_admin_delete` | `process` | Supprimer une définition autorisée. |
| `process_admin_start` | `process` | Lancer un workflow pour l’agent choisi. |
| `process_admin_list_runs` | `process` | Rechercher les runs de la plateforme. |
| `process_admin_get_run` | `process` | Lire un run et ses informations détaillées. |
| `process_admin_refresh_run` | `process` | Actualiser l’état distant. |
| `process_admin_cancel_run` | `process` | Demander l’annulation selon les capacités du moteur. |
| `process_admin_retry_run` | `process` | Créer la reprise/nouvelle tentative autorisée. |
| `process_admin_analyze_run` | `process` | Analyser le dossier d’une exécution. |
| `process_admin_delete_run` | `process` | Supprimer un run selon les règles de conservation et d’état. |

### Documentation de Galaris

| Fonction | Famille | Action et résultat |
|---|---|---|
| `documentation_catalog` | `galaris` | Découvrir version, langues, domaines et points d’entrée ; son autorisation ouvre aussi la lecture du corpus sous `galaris://documentation/`. |
| `documentation_search` | `galaris` | Rechercher une question dans le corpus installé avec filtres, extraits, URI, sections, statuts et provenance ; repli textuel lorsque la recherche sémantique manque. |

### Lab : campagnes de processus

| Fonction | Famille | Action et résultat |
|---|---|---|
| `lab_process_dataset_create` | `lab` | Créer un Dataset privé d’entrées entièrement synthétiques et de sorties exactes attendues facultatives. |
| `lab_process_dataset_generate` | `lab` | Générer 1 à 20 cas synthétiques depuis le contrat courant du processus avec le modèle Lab. |
| `lab_process_campaign_start` | `lab` | Lancer une campagne de vrais runs depuis le Dataset, sous droits et avec effets externes possibles. |
| `lab_process_campaign_get` | `lab` | Lire les preuves paginées : runs, données, résultats, durées, coûts et contrôles exacts disponibles. |
| `lab_process_campaign_cancel` | `lab` | Annuler la campagne et demander l’arrêt des runs déjà admis. |

### Lab : mécanismes, jeux et cas

Les jeux de tests du Lab sont des expériences propres à un mécanisme ; ils sont distincts des
documents Données JSON possédés par `app.document.data`. Les fonctions ci-dessous
appartiennent toutes au Service optionnel `lab`.

| Fonction | Famille | Action et résultat |
|---|---|---|
| `lab_list` | `lab` | Découvrir les dix mécanismes et savoir si l’inspection des sources réelles est autorisée. |
| `lab_get` | `lab` | Lire les contrats d’entrée, de configuration et de sortie, un exemple et la rubrique de jugement. |
| `lab_models` | `lab` | Lister les modèles candidats et juges compatibles, les défauts et le besoin éventuel de génération hybride, sans credentials. |
| `lab_prompt_defaults` | `lab` | Lire prompts et paramètres effectifs par défaut sans créer de jeu. |
| `lab_dataset_list` | `lab` | Lister les jeux d’un mécanisme avec pagination serveur. |
| `lab_dataset_get` | `lab` | Lire un jeu, sa révision, sa configuration et sa couverture. |
| `lab_dataset_create` | `lab` | Créer une expérience avec une clé d’invocation idempotente. |
| `lab_dataset_update` | `lab` | Modifier les champs choisis à la révision attendue, en conservant les champs omis. |
| `lab_dataset_clone` | `lab` | Copier atomiquement une expérience et ses cas, avec leur provenance pour comparaison. |
| `lab_dataset_delete` | `lab` | Supprimer logiquement une expérience à la révision attendue ; les benchmarks actifs doivent être terminés. |
| `lab_case_list` | `lab` | Lister les cas d’un jeu avec pagination. |
| `lab_case_get` | `lab` | Lire le contenu et la révision d’un cas. |
| `lab_case_create` | `lab` | Créer un cas avec variable, contexte et référence selon le contrat du mécanisme. |
| `lab_case_update` | `lab` | Modifier un cas à la révision attendue et préserver les champs non fournis. |
| `lab_case_duplicate` | `lab` | Dupliquer un cas à partir de sa révision connue. |
| `lab_case_delete` | `lab` | Supprimer un cas à la révision attendue. |
| `lab_case_restore_source` | `lab` | Restaurer un cas depuis sa source ; les écarts de paramètres peuvent demander un jeton de confirmation. |
| `lab_input_preview` | `lab` | Prévisualiser l’entrée résolue et les prompts exacts sans appeler le modèle. |

### Lab : capture de preuves réelles

Ces fonctions exigent également les autorisations d’inspection de Galaris et Chat.

| Fonction | Famille | Action et résultat |
|---|---|---|
| `lab_source_list` | `lab` | Découvrir les sources réelles capturables pour un mécanisme. |
| `lab_case_import` | `lab` | Importer une source typée ; en cas d’écart de paramètres, inspecter puis confirmer explicitement avec le jeton retourné. |
| `lab_topic_agent_list` | `lab` | Lister les agents disposant de sources de capture Topics. |
| `lab_topic_person_list` | `lab` | Lister les interlocuteurs des sources Topics d’un agent. |
| `lab_topic_messages_preview` | `lab` | Prévisualiser une plage bornée de messages réels avant capture. |
| `lab_topic_messages_import` | `lab` | Capturer une plage complète comme cas Topics, en refusant les plages tronquées. |

### Lab : benchmarks, campagnes et comparaison

| Fonction | Famille | Action et résultat |
|---|---|---|
| `lab_run_start` | `lab` | Lancer un benchmark durable en figeant jeu et modèles, avec répétitions et budget éventuel. |
| `lab_run_list` | `lab` | Lister les benchmarks d’un jeu du mécanisme choisi. |
| `lab_run_get` | `lab` | Lire un benchmark, ses paramètres figés, son état et sa progression. |
| `lab_run_results` | `lab` | Lire les résultats conservés d’un benchmark avec pagination. |
| `lab_run_cancel` | `lab` | Demander l’annulation du benchmark en conservant les résultats publiés. |
| `lab_run_resume` | `lab` | Reprendre les items restants d’un benchmark annulé avec ses réglages figés. |
| `lab_run_rejudge` | `lab` | Ouvrir une campagne de jugement des sorties conservées sans rappeler le candidat. |
| `lab_run_delete` | `lab` | Supprimer un benchmark terminal selon ses contrôles d’état. |
| `lab_campaign_list` | `lab` | Lister les campagnes de jugement indépendantes d’un benchmark. |
| `lab_campaign_get` | `lab` | Lire une campagne et ses jugements paginés. |
| `lab_run_compare` | `lab` | Comparer deux runs selon l’axe modèle, prompt ou paramètres ; bilan complet, filtres de régressions et médianes appariées de délai/coût/qualité ; signaler les différences de corpus, contexte, juge et les preuves non appariables. |

### Lab : opérations longues et diagnostics

| Fonction | Famille | Action et résultat |
|---|---|---|
| `lab_dataset_generate` | `lab` | Lancer une génération synthétique de jeu brouillon ; rendre une référence d’opération durable. |
| `lab_expected_generate` | `lab` | Proposer de façon asynchrone une référence pour un cas, sans la valider automatiquement. |
| `lab_run_analyze` | `lab` | Analyser un benchmark terminal dans une opération distincte, facturée hors budget du run. |
| `lab_work_analyze` | `lab` | Diagnostiquer de façon asynchrone un travail inscrite à partir de ses preuves ; accès Admin requis. |
| `lab_operation_get` | `lab` | Consulter l’état d’une opération et relire son résultat complet par pages de caractères. |
| `lab_operation_cancel` | `lab` | Annuler une opération en attente ou demander l’arrêt du travail engagé, sans présumer de l’arrêt du fournisseur. |
| `lab_work_candidates` | `lab` | Découvrir les travaux disponibles pour diagnostic, avec recherche et pagination ; accès Admin requis. |
| `lab_work_list` | `lab` | Lister les travaux déjà inscrites au Lab ; accès Admin requis. |
| `lab_work_add` | `lab` | Inscrire un travail existant sans l’exécuter, avec restitution de son URI canonique ; accès Admin requis. |
| `lab_work_remove` | `lab` | Retirer la référence Lab tout en conservant le travail canonique et ses diagnostics ; accès Admin requis. |
| `lab_work_diagnoses` | `lab` | Lister les diagnostics immuables d’un travail ; accès Admin requis. |

### Lab : appréciations et contenus volumineux

| Fonction | Famille | Action et résultat |
|---|---|---|
| `lab_review_list` | `lab` | Lister les appréciations attribuées aux agents et distinguer les revues humaines. |
| `lab_review_get` | `lab` | Lire la sortie et sa rubrique pour évaluation indépendante ; masquer le jugement automatique jusqu’au dépôt de l’avis de cet agent. |
| `lab_review_submit` | `lab` | Enregistrer une revue immuable attribuée à l’agent, sans écrire de revue humaine ni modifier le juge. |
| `lab_content_read` | `lab` | Lire par pages de caractères les grands objets JSON du Lab, avec empreinte pour vérifier la continuité de la lecture. |

### Inspection des modèles

| Fonction | Famille | Action et résultat |
|---|---|---|
| `llm_calls` | `galaris` | Obtenir les identifiants des appels récents dans une période horodatée. |
| `llm_call` | `galaris` | Inspecter un appel par UUID ou préfixe unique : requête, réponse, outils, usage, coût, erreurs et contexte associé. |

### Journal des incidents

| Fonction | Famille | Action et résultat |
|---|---|---|
| `incidents_list` | `galaris` | Lister les défaillances LLM/outils avec filtres, dates et pagination dans la portée administrative courante, sans charger les traces. |
| `incident_get` | `galaris` | Lire les corrélations et la trace expurgée d’un incident autorisé ; aucun rejeu, nettoyage ni changement de statut. |

<a id="couverture"></a>
## 31. Couverture des modules et sources

### Comment ce catalogue est établi

La revue croise les déclarations `back/modules.py` et `front/modules.ts`, la cartographie générée,
les routers HTTP/WebSocket, les schémas et contrats, les déclarations MCP, les services des parcours,
les tests métier, les catalogues d’interface et les guides. Une route de compatibilité ou une table
ne devient pas artificiellement une nouvelle fonctionnalité : les capacités sont regroupées par
intention utilisateur et mécanisme.

Les inventaires ci-dessous permettent de vérifier qu’un domaine n’est pas absent du catalogue.
La présence d’un nom dans une table ne remplace pas l’examen de ses comportements. Les références
techniques détaillées restent la [cartographie générée](../architecture/generated/project-map.md),
les [garanties fonctionnelles testées](../dev/functional-tests.md) et les sources de chaque section.

### Modules backend déclarés

Les **80 modules déclarés** sont tous rattachés à une ou plusieurs sections. Les conditions
d’activation et de configuration restent celles du runtime.

| Module | Fonction couverte / section |
|---|---|
| `core.user` | [Comptes, sessions, MFA, tokens, profil](#comptes) |
| `core.team` | [Équipes mixtes, membres et ordre](#comptes) |
| `core.authorize` | [Privilèges, rôles, affectations et accès](#comptes) |
| `core.params` | [Réglages persistants et défauts gouvernés](#exploitation) |
| `core.dbadmin` | [Convergence de schéma, datasets et mises à jour](#exploitation) |
| `core.storage` | [Registre des octets, alias, noms, empreintes et purges récupérables](#fichiers), [stockage et migrations](#exploitation) |
| `app.incident` | [Journal de défaillances et suivi des correctifs](#supervision) |
| `app.services` | [Catalogue, intégrations, recherche et restrictions de fonctions](#outils) |
| `app.documentation` | [Corpus produit installé, provenance, recherche hybride et accès agentique](#outils), [actualisation de l’index partagé](#exploitation) |
| `app.plugin` | [Installation, activation et retrait de bundles signés](../dev/plugin-bundles.md), [API Plugins](../dev/plugin-api.md) |
| `app.agent` | [Identité, administration déléguée et portraits](#agents), [organisation adaptative, portée, plans et preuves de livraison](#taches), [API agents et Janus](#modeles) |
| `app.share` | [Partage commun, droits exclusifs par ressource, groupes et révocation](#documents) |
| `app.harness` | [Exécution interne Pydantic AI](#harnais) |
| `app.harnesses` | [Catalogue, sélection et cycle de vie des harnais](#harnais) |
| `app.connection` | [Connexions par agent et paramètres](#outils) |
| `app.skill` | [Bibliothèque et autorisations](#skills), [apprentissage](#dream) |
| `app.webhook` | [Module sans endpoint générique actif ; entrées externes via les intégrations dédiées](#processus) |
| `app.llm` | [Modèles, profils, passerelles, crédits et inférences durables](#modeles), [lecture et analyses documentaires](#harnais), [traces et coûts](#supervision) |
| `app.topic` | [Dossiers thématiques et classement](#sujets) |
| `app.document` | [Documents Texte, Données et Carte mentale, résumés courants, versions, applications, droits et classement](#documents), [rédaction et conversation contextuelle](#chat) |
| `app.memory` | [Souvenirs privés par agent, rappel, graphe et références documentaires facultatives](#memoire) |
| `app.dataset` | [Compatibilité vers `app.document.data` : URI et API JSON historiques](#documents) |
| `app.contact` | [Contacts et identités multicanaux](#messageries) |
| `app.dream` | [Extraction, réutilisation des preuves acquises, classement et entretien de fond](#dream) |
| `app.work` | [Travail durable, jalons, portée, remplacement coordonné, scheduler, tentatives, commandes et budgets](#taches) |
| `app.goal` | [Objectifs, cycles, référents et suivi](#objectifs) |
| `app.dashboard` | [Indicateurs mensuels et répartition de charge](#supervision) |
| `app.lab` | [Jeux synthétiques contextualisés, benchmarks texte/décision, jugements, revues humaines et agents, pilotage MCP](#lab) |
| `app.messenger` | [Journal, canaux, transport et répertoire](#messageries) |
| `app.chat` | [Discussion, non-lus, fichiers, push](#chat), [appels natifs](#voix) |
| `app.conversation` | [Rounds, admission, commandes et retours de travaux](#chat) |
| `app.browser` | [Navigation interactive et captures](#web) |
| `app.image` | [Génération, édition et analyse d’image](#medias) |
| `app.audio` | [Transcription et résumés longs](#medias) |
| `app.onboarding` | [Première configuration guidée](#interface) |
| `app.voice` | [Conversations vocales et historique des tours](#voix) |
| `app.file_share` | [Façade des ressources, fichiers, catalogue privé, indexation et transferts](#fichiers) |
| `app.console` | [SSH, SFTP, terminal et commandes durables](#console) |
| `app.code` | [Dépôts SSH, découverte Git, sessions VS Code, droits et reprise](#console) |
| `app.process` | [Catalogue, BPMN natif, variables, activités humaines/IA/MCP/REST/code, runs, débogage et moteurs externes](#processus) |
| `app.multimedia` | [Analyse audio/vidéo et générations durables propres au domaine](#medias) |
| `app.mcp` | [Serveur unifié et tokens par agent](#outils) |
| `bridge.harness` | [Accès au manager, diagnostics et infrastructure des harnais](#harnais) |
| `bridge.claude_agent` | [Transition des anciennes instances Claude](../components/claude-agent.md) |
| `bridge.codex` | [Runtime Codex et credentials gérés](#harnais) |
| `bridge.deepseek_harness` | [Runtime DSH](#harnais) |
| `bridge.n8n` | [Workflows externes](#processus) |
| `bridge.code_server` | [Runtime VS Code OSS, sessions, profils et maintenance des éditeurs](#console) |
| `bridge.mail` | [IMAP, SMTP, validation humaine et historique](#mail) |
| `app.calendar` | [Agendas personnels, sources et suivi des rappels](#calendrier) |
| `bridge.calendar` | [CalDAV, Google Agenda, Microsoft 365, Apple iCloud et abonnements iCalendar HTTPS](#calendrier) |
| `bridge.hermes` | [Runtime et configuration Hermès](#harnais) |
| `bridge.one_bot` | [Adaptateur OneBot v11](#messageries) |
| `bridge.matrix` | [Messages Matrix](#messageries), [appels](#voix) |
| `bridge.nextcloud` | [Talk](#messageries), [fichiers](#fichiers), [appels](#voix) |
| `bridge.samba` | [Partages réseau Samba / SMB 2–3 via les fonctions génériques de fichiers](#fichiers) |
| `bridge.telegram` | [Bot Telegram et médias](#messageries) |
| `bridge.whatsapp` | [WhatsApp Business et webhooks](#messageries) |
| `bridge.openrouter` | [Fournisseur multi-modèles](#modeles), [médias](#medias) |
| `bridge.mammouth` | [Fournisseur Mammouth](#modeles), [médias](#medias) |
| `bridge.openai` | [API, abonnement personnel et temps réel](#modeles) |
| `bridge.anthropic` | [Fournisseur Anthropic](#modeles) |
| `bridge.deepseek` | [Fournisseur DeepSeek](#modeles) |
| `bridge.fireworks` | [Fournisseur Fireworks](#modeles) |
| `bridge.groq` | [Fournisseur Groq et transcription](#modeles) |
| `bridge.mistral` | [Fournisseur Mistral](#modeles) |
| `bridge.models_dev` | [Métadonnées de modèles](#modeles) |
| `bridge.together` | [Fournisseur Together](#modeles) |
| `bridge.cerebras` | [Fournisseur Cerebras](#modeles) |
| `bridge.google` | [Gemini et Google Cloud TTS](#modeles) |
| `bridge.xai` | [Fournisseur xAI](#modeles) |
| `bridge.nvidia` | [Fournisseur NVIDIA](#modeles) |
| `bridge.huggingface` | [Fournisseur Hugging Face](#modeles) |
| `bridge.cohere` | [Fournisseur Cohere](#modeles) |
| `bridge.perplexity` | [Fournisseur Perplexity](#modeles) |
| `bridge.elevenlabs` | [Voix](#voix), [transcription, musique et sons](#medias) |
| `bridge.sunoapi` | [Musique et sons via SunoAPI.org](#medias) |
| `bridge.byteplus` | [Génération vidéo BytePlus LAS](#medias) |
| `bridge.azure_speech` | [Synthèse vocale Azure](#modeles) |
| `bridge.ollama` | [Modèles locaux et gestion](#modeles) |

### Modules frontend déclarés

Les **41 modules frontend** suivants sont couverts. Les contributions de bridge ajoutent généralement
des formulaires/guides aux écrans communs, plutôt qu’une application indépendante.

| Module | Écrans ou contribution |
|---|---|
| `core/user` | Connexion, inscription, utilisateurs, tokens, préférences du compte et acquittements des aides |
| `core/team` | Équipes et composition des membres |
| `core/authorize` | Rôles, privilèges, affectations et profil |
| `core/params` | Préférences par rubrique, harnais et indexation des fichiers |
| `app/index` | Accueil, bienvenue, dashboard, pages composites Agents/Services/Activité, À propos, crédits, licence et page inconnue |
| `app/agent` | Fiches, avatars, équipes, civilités et configuration des agents |
| `app/harnesses` | Catalogue de harnais, détails, Compose et diagnostic du manager |
| `app/services` | Catalogue, édition, import/export, paramètres et fonctions |
| `app/browser` | Préférences des sessions, actions, lectures et captures du navigateur |
| `app/connection` | Configuration des connexions et page Mails |
| `app/skill` | Bibliothèque, catégories, autorisations, fichiers et procédures apprises |
| `app/llm` | Fournisseurs, ressources et filtres, quotas d’abonnement, profils texte/décision, configurations de clients externes, préférences et appels |
| `app/work` | Activité, travaux, détails, arborescences, commandes et budgets |
| `app/conversation` | Historique des rounds, détails d’exécution communs et résolution de livraison |
| `app/share` | Formulaire de partage commun et sélection des propriétaires/destinataires |
| `app/file_share` | Explorateur par agent, URI, aperçus, téléchargements, renommage, suppression et indexation |
| `app/dataset` | Composants JSON et redirection des anciens liens vers la bibliothèque Documents commune |
| `app/chat` | Discussion, salons, éditeur de messages, aperçus, espace documentaire adaptatif, travaux/documents/processus liés |
| `app/voice` | Historique des appels et détail des tours vocaux |
| `app/dream` | Suivi, historique et actions immédiates sur les nœuds Memory ; indexation administrée dans Préférences → Fichiers |
| `app/topic` | Liste, détail et réorganisation des sujets |
| `app/goal` | Objectifs, arbre, cycles, référents, horaires et suivi |
| `app/document` | Bibliothèque et éditeurs Texte, Données et Carte mentale, résumés courants, rédaction avec conversation, applications, droits, dossiers personnels, miniatures et partage |
| `app/plugin` | Administration des plugins, import de bundles, activation et retrait |
| `app/memory` | Souvenirs privés, liste/recherche, temporalité et simulation, graphe à branches repliables, fichiers, emplacements et contacts |
| `app/lab` | Analyse de travaux, jeux synthétiques contextualisés, évaluation par mécanisme, cohérence et revues attribuées |
| `app/incident` | Incidents, familles et revue |
| `app/process` | Définitions, exécutions, diagnostic et administration |
| `app/console` | Terminal et gestion de l’exécuteur |
| `bridge/nextcloud` | Configuration et guide Nextcloud/Talk |
| `bridge/matrix` | Configuration et guide Matrix |
| `bridge/telegram` | Configuration et guide Telegram |
| `bridge/whatsapp` | Configuration et guide WhatsApp |
| `bridge/one_bot` | Configuration et guide OneBot |
| `bridge/n8n` | Configuration et guide n8n |
| `app/calendar` | Agendas personnels et calendriers connectés |
| `bridge/claude_agent` | Contribution au catalogue/configuration de harnais |
| `bridge/codex` | Contribution au catalogue/configuration de harnais |
| `bridge/deepseek_harness` | Contribution au catalogue/configuration de harnais |
| `bridge/hermes` | Configuration, fichiers et intégration du harnais Hermès |
| `bridge/ollama` | Configuration et gestion des ressources Ollama |

### Surfaces transversales et composants de support

Les fonctions communes ne sont pas toutes des modules activables :

- `front/core/util` : édition riche et mobile, portions interactives préservées dans le HTML enregistré,
  capture statique du rendu pour impression/PDF, liens, fichiers et visionneuses, dont Markdown,
  code et 3D ;
- `front/core/api.ts`, navigation, thème, i18n et WebSocket : session, transports et shell commun ;
- `front/app/onboarding` : blocs d’initialisation utilisés par l’accueil ;
- `back/core/preview` : aperçus, miniatures, PDF et point d’extension de conversion ;
- `back/core/runtime.py`, API, database, observability et util : supervision, santé, stockage et
  contrats communs de sécurité/ressources ;
- `bridge.youtube` : support de sous-titres appelé par Audio, sans module autonome à activer ;
- services `browser-executor`, `ssh-executor`, recherche SearXNG et TURN : infrastructure des
  capacités navigateur, console, recherche et voix ;
- `bridge/harness_manager` : service de gestion des instances de harnais, distinct du bridge API ;
- `desktop/` : client Electron, sélection du serveur HTTPS, sessions isolées, onglets,
  orthographe, paquets Windows/Linux et mises à jour du client ;
- outils de construction, tests, sauvegarde et qualification exposés par le `Makefile`.

### Mettre le catalogue à jour

À chaque ajout ou retrait fonctionnel : mettre à jour la section métier, ses conditions d’accès,
les fonctions MCP concernées et la ligne de module dans les deux langues. Vérifier ensuite les déclarations, les routes,
les composants et les tests du parcours. Régénérer la cartographie lorsque les surfaces de code
changent, puis contrôler les liens et la cohérence des statuts. La date de revue doit évoluer avec
une nouvelle vérification du périmètre, pas seulement avec une correction typographique.
