<p align="right"><strong>Français</strong> · <a href="../en/features.md">English</a></p>

# Découvrir ce que l’on peut faire avec Galaris

Galaris réunit une équipe d’agents IA et un espace de travail commun. Ce tour présente les usages
et la manière dont ils se combinent : de la discussion quotidienne à un travail collectif suivi
sur plusieurs semaines. Les procédures appartiennent aux guides ; l’inventaire exhaustif, destiné
notamment à préparer le site web, reste dans le [catalogue fonctionnel](reference/functional-catalogue.md).

## Commencer par une conversation, élargir ensuite

Après l’installation et la saisie du token OpenRouter, l’agent Galaris et ses modèles sont déjà
préconfigurés. On peut commencer à discuter, puis ajouter progressivement des agents, des outils
et des intégrations depuis l’interface graphique. Il n’est pas nécessaire de construire une équipe
ou un workflow pour poser sa première question.

Après la configuration, Welcome propose une première mission guidée : choisir un exemple
modifiable, lancer la demande puis retrouver son document. Le suivi distingue la fin de la
travail de la disponibilité du livrable ; l'utilisateur garde la revue de son contenu.

L’application s’utilise sur ordinateur et mobile, avec une interface française, anglaise ou chinoise simplifiée,
un thème clair ou sombre et une installation possible comme PWA. La navigation, la recherche,
les notifications et les écrans de suivi gardent les opérations courantes accessibles.

Un [client Windows et Linux](user/desktop.md) ouvre le même serveur dans une fenêtre dédiée,
avec onglets et vérification orthographique français/anglais. Il conserve sa propre session ;
Windows et l'AppImage proposent les mises à jour du client, indépendamment de celles du serveur.

Pour les commandes d’installation et de mise à jour, suivre le [guide d’installation](admin/installation.md).

## Discuter avec un agent qui peut poursuivre le travail

Une conversation peut rester un échange simple ou devenir le point de départ d’une recherche,
d’une analyse ou d’une production. On y joint des fichiers, utilise la dictée, envoie une note
vocale et retrouve les documents, travaux et processus qui en sont issus. Un travail long peut
continuer pendant que la discussion reprend.

Cette séparation forme deux boucles complémentaires : la boucle conversationnelle entretient
l’échange et son contexte ; la boucle de travail confie les travaux aux harnais d’exécution.
Un traitement déjà défini peut aussi partir vers un moteur de processus, comme n8n.

Le texte n’est pas le seul canal : des appels vocaux sont possibles avec les ressources adaptées.
Matrix, Nextcloud Talk, Telegram, WhatsApp et OneBot permettent également de rejoindre des canaux
externes configurés. Les possibilités de fichiers, d’historique et de voix dépendent du canal.

## Constituer une équipe et déléguer réellement

Chaque agent possède une identité durable, une mission, une personnalité, des compétences et des
moyens d’action. On peut organiser des spécialistes dans des équipes réunissant humains et agents,
puis leur donner les accès utiles à leur rôle.
Les outils optionnels **Agent** et **Services** permettent aussi de déléguer leur
configuration : Agent respecte les droits du responsable humain ; Services administre
le catalogue global selon les fonctions accordées. Les secrets restent côté serveur et les
délégations administratives restent attribuées par les humains.

Pour préparer une étude, un agent peut solliciter un collègue chargé d’une recherche ou d’une revue.
La contribution devient un travail identifiable : on voit qui travaille, ce qui est attendu,
les dépendances, les questions en suspens et le résultat. Une mission longue peut conserver des
jalons dans une seule travail ; un plan coordonne les résultats indépendamment vérifiables et
reprenables. Une ambiguïté sur le périmètre peut demander une précision avant l’exécution.

Les documents partagés forment le support commun de cette collaboration. Les agents ne doivent
pas se contenter d’échanger des résumés successifs d’un livrable que personne ne peut retrouver.

## Écrire avec les agents, puis réutiliser le savoir

Rapports, notes, analyses et brouillons vivent dans une bibliothèque documentaire commune.
L’humain peut ouvrir un document à côté du chat, le corriger et demander à l’agent d’enrichir
le même contenu. Les sauvegardes et les versions permettent de suivre les contributions,
de comparer les changements et de restaurer un état antérieur. Les conflits de modification
restent explicites ; il ne s’agit pas d’une fusion des frappes en temps réel.

Le texte enrichi accueille tableaux, encadrés, images, pièces jointes et liens vers d’autres
ressources. Dictée, lecture vocale, impression, PDF et archive HTML facilitent son utilisation
au-delà du chat. Chacun classe les documents dans ses propres dossiers et choisit ses icônes,
sans imposer ce rangement aux autres lecteurs.

La bibliothèque Documents peut aussi ouvrir sa propre conversation avec un agent, avec
sélection de passage, sauvegarde avant envoi et rappel du dernier fil choisi. Le panneau
reste fermé à l'ouverture du document ; l'utilisateur choisit quand reprendre l'échange.

Ces documents sont aussi une **base de connaissance** : leur contenu, leurs références et leurs
pièces jointes peuvent être retrouvés dans les recherches autorisées. Partager avec une personne,
un agent ou une équipe rend le travail commun accessible sans le recopier partout.

Un agent peut interroger un Service, afficher les lignes dans le Chat et vous laisser insérer le tableau filtré dans un document. Pour présenter les résultats, insérez un graphique à barres, une courbe ou des secteurs. Vous pouvez modifier ses valeurs dans le document ou dans un nœud de carte mentale. [Tableaux et graphiques éditables](user/documents.md)

## Organiser un projet en carte mentale

Une **carte mentale** est un document à part entière dans **Connaissances → Documents**,
avec ses droits de partage et son historique. Ses nœuds accueillent du texte enrichi,
des notes, des images et des cases à cocher. Les ressources compatibles peuvent s’afficher
en lien, en carte ou en contenu intégré, selon leur type.

Sélectionnez plusieurs branches pour les déplacer par glisser-déposer ou agir dessus en une fois.
Déposez des documents ou des fichiers sur un nœud, ou collez une liste pour créer un enfant par
ligne. La carte propose aussi la recherche et le remplacement, le plein écran, des thèmes et une
couleur de fond personnalisable. Importez ou exportez l’arborescence en FreeMind/Freeplane, OPML,
XMind récent ou au format Galaris. Exportez le diagramme entier en PNG ou imprimez-le.

Un agent peut choisir de créer une carte quand le résultat se prête à une arborescence. Les outils
du service Document lui permettent aussi de lire et de modifier les branches selon ses droits
et les approbations requises. Le Chat interne peut lui indiquer quelle carte est ouverte.
Pour cibler un nœud, indiquez son titre ou son chemin dans la carte.
[Utiliser les cartes mentales](user/documents.md)

## Faire d’un document un outil utilisable

Un document peut contenir un formulaire, un calculateur, un graphique ou une petite application.
L’agent écrit le HTML ; l’humain conserve un texte explicatif éditable et utilise directement
les formulaires. L’éditeur de documents ne propose pas de vue Source.
On peut ainsi conserver une méthode et son outil de calcul dans le même espace documentaire.

Les documents **Données** (`data://`, aussi appelés Datasets) stockent le JSON dans
**Connaissances → Documents**, aux côtés des documents **Texte**. Chaque document conserve
ses droits et son historique. Plusieurs pages peuvent partager
un référentiel, recueillir des réponses ou consulter les mêmes résultats. Par exemple, une équipe
peut utiliser une page de saisie et une page de suivi autour d’un jeu de données commun.

Les droits sur la page, ceux sur les données et l’accord personnel autorisant l’application sont
distincts. Les exports conservent une représentation statique du résultat affiché, utile pour
transmettre ou archiver un état du travail.

## Retrouver le contexte au fil du temps

La mémoire aide l’agent à retrouver des faits, des décisions et des connaissances utiles à la
demande actuelle. La recherche combine mots, sens et relations entre les ressources, en respectant
les droits et la validité des informations. Les contacts relient les échanges à leurs interlocuteurs ;
les sujets rassemblent une activité dispersée entre conversations, travaux et documents.
Les fichiers rencontrés par les outils peuvent rejoindre un catalogue privé avec leurs
emplacements et leurs miniatures. Dream identifie les copies identiques par agent, prépare
les aperçus et parcourt les providers compatibles, dont Samba / SMB, selon les réglages d’indexation. Le graphe 3D
replie les branches nombreuses et conserve le cadrage pendant l’exploration. Depuis une fiche,
des actions explicites permettent de relancer une description, une miniature ou une synchronisation.

Dream utilise les périodes disponibles pour classer et consolider les connaissances. Il peut
extraire les éléments durables d’un travail terminé, réutiliser les transcriptions et analyses
déjà acquises dans une conversation, repérer doublons ou contradictions et,
si on l’active, décrire des pièces jointes encore sans texte. Chaque agent dispose aussi d’un objectif d’auto-apprentissage. À la cadence choisie, il revoit ses travaux, compare leurs résultats et peut enrichir ses compétences personnelles. [Consulter les preuves d’apprentissage](user/skills.md)

L’utilisateur conserve un regard sur cette mémoire : consultation, correction, historique,
graphe et oubli explicite. Les souvenirs autonomes restent privés à leur agent ; les documents
portent leurs droits de partage et leur résumé courant, indépendamment de la mémoire.

## Confier un objectif qui dure

Un travail vise un résultat ; un Goal organise des cycles de travail autour d’un objectif de fond.
On peut confier une veille ou un suivi régulier, définir des horaires, désigner un référent humain
et consulter les résultats successifs. Le suivi et les documents produits restent liés à l’objectif.

Avec un modèle Décision, Galaris examine chaque résultat pour continuer ou s’arrêter, sans
générer de revue ni réécrire le suivi. Sans ce modèle, ou s'il échoue, le travail continue
selon son planning sans clôture automatique. L’agent peut interroger
son référent lorsqu’une décision manque. L’humain peut suspendre, reprendre, terminer ou demander
un cycle immédiat. Des calendriers peuvent aussi déclencher des travaux ou des processus à partir
d’événements ou d’alarmes.

L'[Agenda](user/calendar.md) rassemble l'agenda personnel de chaque agent, les calendriers
CalDAV, Google, Microsoft ou iCloud, ainsi que les couches Objectifs et Mémoire. Les événements
se lisent localement pendant la synchronisation en arrière-plan. Un événement lance par défaut
un travail à son début ; les réglages conservés de l'agenda peuvent désactiver ces lancements.
Les souvenirs datés restent informatifs et ouvrent leur fiche complète sans programmer de travail.

## Donner des moyens d’action concrets

Le [catalogue de Services](user/services.md) propose des fiches prêtes à configurer et à copier
localement. Un Service réunit plusieurs protocoles ; ses connexions portent les identifiants
de chaque agent. Les exports YAML incluent la définition et son icône, sans les secrets des
connexions. Actualiser le catalogue ne remplace pas les Services déjà configurés.

Les outils couvrent la recherche web, la navigation interactive, les fichiers et, pour les agents
équipés, une console Linux. Un agent peut consulter des sources, manipuler des ressources,
travailler sur un dépôt, lancer une commande longue et vérifier un résultat dans le navigateur.
Les URI permettent de retrouver les mêmes fichiers d’un outil à l’autre.

Les compétences apportent des méthodes réutilisables ; les serveurs MCP connectés étendent les
capacités. À l’inverse, Galaris peut exposer les outils autorisés d’un agent à un client MCP externe.
Les [compétences personnelles](user/skills.md) gardent aussi des packages privés par agent,
avec édition, activation et transfert de propriété ; les méthodes génériques restent distribuables.
Les processus n8n apportent des traitements métier réutilisables, suivis depuis leur lancement
jusqu’à leur résultat.

Les [processus BPMN internes](user/internal-processes.md) coordonnent aussi agents,
humains, outils et appels REST, avec variables typées, branches, boucles et sous-processus.
Les échanges humains passent par la messagerie ; le suivi présente le graphe du run,
ses données, ses fichiers et ses attentes. Les utilisateurs habilités peuvent créer des
processus internes depuis le catalogue. Les runs gardent leur propre état dans Process.
Une condition IA peut confier un travail à un agent ou demander directement une décision
booléenne à un modèle explicitement choisi, sans outils ni travail auxiliaire.

Le [navigateur de fichiers](user/files.md) explore les emplacements accessibles de chaque
agent. Pour un dépôt Git, l'[éditeur de code conversationnel](user/code-editor.md) permet
à l'humain et à l'agent de travailler sur le même checkout, avec des accès explicites.

Depuis Fichiers, on peut aussi lire les dossiers et messages IMAP sans les marquer comme lus,
ouvrir un dépôt dans l'éditeur de code et consulter ou modifier les Contacts privés de l'agent.
Le carnet accepte mails, téléphones et adresses postales ; insérer une carte Contact dans un
document conserve les droits du lecteur. L'import documentaire copie des fichiers HTML,
Markdown, texte ou JSON, ainsi que des documents existants, dans la bibliothèque commune.
Les PDF, fichiers Office et autres formats convertibles deviennent du texte modifiable avec
leurs illustrations et leur original joint ; le résultat dépend de la qualité de la source
et de la conversion. Voir les [formats d'import pris en charge](user/documents.md).

Le courrier complète ces moyens d’action : lire et rechercher des mails, traiter les pièces jointes,
préparer une réponse et, si la connexion l’exige, attendre que l’humain approuve exactement ce qui
sera envoyé. Les calendriers ajoutent disponibilités, recherche de créneaux et événements.
L’approbation d’un mail est accessible dans le chat privé du valideur comme dans son journal.
À la réception, le journal conserve d'abord les en-têtes : les expéditeurs inconnus demandent
un accord avant lecture du corps et lancement d'un travail, selon la politique `mail_process`.
Les Contacts reconnus appartiennent à cet agent ; un accord de traitement ne permet pas l'envoi.
Pour une fonction d’outil, un accord permanent peut éviter les demandes suivantes sur cette
connexion ; les droits des ressources et leurs versions restent vérifiés.

Pour connecter une API REST, enregistrez son adresse et ses paramètres dans un Service. L’agent l’appelle par son code avec le compte autorisé. Depuis la fiche du Service, vous pouvez aussi faire préparer une compétence générique avec des exemples propres à cette API. [Connecter et utiliser un Service](user/services.md)

Le client Windows/Linux permet de partager un serveur MCP installé sur son poste. Lors d’une discussion texte, vous pouvez également choisir une fenêtre et envoyer sa capture à l’agent après vérification de l’aperçu. [Utiliser les outils du poste](user/desktop.md)

## Travailler avec des contenus multimédias

Un enregistrement de réunion peut devenir un verbatim et une synthèse, puis un compte rendu que
l’on corrige avec l’agent. Une vidéo YouTube disposant de sous-titres publics peut alimenter le même
travail. Les visionneuses permettent d’examiner PDF, images, sons, vidéos, Markdown, code et plusieurs
formats 3D sans transformer chaque consultation en téléchargement externe.
Les documents Office et tableurs peuvent afficher une miniature de leur première page tout
en conservant le téléchargement original. Une grande source peut être analysée par lots
reprenables, avec progression et couverture explicites ; un lot facturable interrompu n’est
pas automatiquement rejoué. La couverture ne certifie pas la justesse de l’interprétation.

Avec les modèles compatibles, les agents peuvent analyser des images, des sons et des vidéos,
générer ou modifier une illustration et lancer une génération de musique, d’effets sonores ou de
vidéo. Les productions longues ont un suivi durable propre au Multimédia ; leurs fichiers restent reliés
au travail d’origine. Chaque fournisseur conserve ses capacités et ses limites.

## Choisir les modèles et les harnais selon le travail

Les profils regroupent les ressources de conversation, d’exécution et les usages spécialisés.
Ils permettent de faire cohabiter plusieurs fournisseurs ou des modèles locaux. Les harnais
sont sélectionnables dans la fiche Agent. Le serveur Rust utilise Rig et Claude Agent. La référence Python utilise Pydantic AI et Claude Agent. Hermès, Codex et DeepSeek Harness disposent de runtimes dédiés. Dans le Chat, `@deep` ouvre une session avec le harnais affecté à l’agent. [Utiliser Claude Agent](components/claude-agent.md)

Certaines décisions bornées — orienter un travail, choisir un sujet, reconnaître une connaissance
déjà couverte — peuvent utiliser un **modèle décisionnel**, comme JEV via OpenRouter. La rédaction
reste confiée à un modèle texte. Cette distinction se retrouve dans les traces et les évaluations ;
elle ne suppose pas qu’un modèle spécialisé soit toujours meilleur ou moins coûteux.

Les profils peuvent également être utilisés depuis des clients de développement compatibles,
avec des identifiants stables et un suivi des appels dans Galaris.

## Comprendre ce qui s’est passé et mesurer les améliorations

Les vues d’activité montrent les travaux, étapes, délégations, appels de modèles et d’outils,
attentes, résultats et erreurs. Elles permettent d’intervenir sur un travail en cours et de
retrouver son historique après reconnexion. Les coûts et consommations restent qualifiés selon
les informations réellement fournies ; les incidents disposent d’un dossier de diagnostic durable.

Le Lab transforme une difficulté observée en cas d’évaluation, ou prépare des cas synthétiques
à relire. On peut comparer modèles, consignes ou paramètres, répéter les essais, séparer candidat
et juge et confronter leurs résultats à une revue humaine. Des agents autorisés peuvent aussi
conduire une campagne et déposer leur propre appréciation, distincte des autres évaluations.

Cela permet de décider d’un changement sur des résultats examinables. Le Lab ne modifie pas
automatiquement les réglages de production et un benchmark ne prouve pas tous les usages possibles.

## Garder la maîtrise de son installation

L’auto-hébergement rassemble comptes, rôles, équipes, connexions et partage des ressources dans
une administration commune. Les travaux et processus conservent leur état ; les mécanismes de
reprise utilisent les preuves disponibles pour éviter de répéter aveuglément un effet externe.
Une opération dont l’issue est inconnue peut nécessiter une décision humaine.

Les fonctions disponibles dépendent donc des droits, connexions et modèles configurés. Choisir
un modèle local ne rend pas automatiquement locaux les autres services utilisés. L’interface
permet de régler les usages et d’en suivre l’activité ; les sauvegardes, mises à jour et contrôles
d’exploitation relèvent de l’administrateur.

Les [privilèges par fonction](admin/privileges.md) séparent consultation, contrôle et réglages :
on peut déléguer Contacts, Fichiers, Permissions, modèles, historiques ou une rubrique de
Préférences sans ouvrir toute l'administration. Les droits des ressources restent applicables.

Pour accueillir un collègue, envoyez-lui une invitation depuis sa fiche et ajoutez-le à une équipe. Son accueil lui indique les agents qu’il peut contacter. Le chef d’équipe peut suivre les limites d’inférence des membres et accorder un crédit temporaire pour la période concernée. [Équipes](user/teams.md) · [Consommation et crédits](user/usage.md#review-credit)

Pour enrichir le catalogue commun, l’administrateur peut vérifier et activer un plugin signé. Chacun peut ensuite configurer une copie des fiches de Service publiées, selon ses droits. [Installer et gérer les plugins](dev/plugin-bundles.md)

## Passer à l’usage

- [Guide utilisateur](user/README.md) : réaliser les actions dans l’interface.
- [Guide administrateur](admin/README.md) : connecter les services et exploiter l’installation.
- [Guide développeur](dev/README.md) : comprendre les contrats et étendre la plateforme.
