<p align="right"><strong>Français</strong> · <a href="../../en/user/work.md">English</a></p>

# Confier et suivre un travail

Un travail enregistre une demande confiée à un agent, son avancement et son résultat. Ce guide explique le choix
de méthode, les jalons, les plans, les questions et la reprise. Pour créer votre première
demande, suivre le [guide utilisateur](README.md) ; pour trouver les commandes, consulter
les [menus et parcours](navigation.md).

Pour retrouver un travail lancé depuis le Chat, ouvrez le travail depuis la discussion ou dans **Superviser → Activité → Travaux**. Comparez la demande initiale au résultat. Pour un envoi, consultez le reçu de livraison lorsqu’il est disponible. Pour un document, ouvrez le lien et vérifiez le contenu avec votre compte.

Dans le texte enregistré d’une réponse de l’agent, les liens reconnus vers les ressources
de cette installation utilisent leur URI native, comme `file://…` ou `galaris://work/…`.
À l’affichage, le lecteur Markdown peut convertir ces références en liens de navigation
vers cette installation. Les adresses externes et les droits d’accès restent inchangés.

| Ce que vous voyez | Action |
|---|---|
| L’agent attend une précision | Utilisez **Répondre** sur la [question du travail](#reply-to-work). |
| Une opération attend votre accord | [Examinez l’action](#action-approval) et ses arguments avant de décider. |
| Un e-mail a déclenché le travail | Dans [Mails](#mail-journal), ouvrez le message reçu puis **Opérations agentiques**. |
| Le travail est terminé et vous ne trouvez pas le document | Consultez le bilan puis [recherchez le document et vérifiez son partage](documents.md#find-deliverable). |
| Un jalon reste bloqué ou une tentative a échoué | [Lisez l’état et le bilan du travail](#work-status) avant de choisir une reprise. |

Les onglets d’**Activités** sont indépendants : les travaux utilisent `WORK_ACCESS`/`WORK_EDIT`,
les conversations texte `CONVERSATION_ACCESS`/`CONVERSATION_CONTROL`, la voix
`VOICE_HISTORY_ACCESS`/`VOICE_HISTORY_CONTROL`, les appels LLM `LLM_CALL_ACCESS`/`LLM_CALL_CONTROL`
et les processus `PROCESS_READ`/`PROCESS_ADMIN`. L’écran ouvre un onglet autorisé et adapte
ses commandes au rôle actif. Consulter une activité ne donne pas accès aux autres historiques.

Sur une instance de développement en mode Rust, les droits équivalents sont
`WORK_ACCESS` et `WORK_EDIT`. L’onglet affiche aussi les travaux migrés depuis
Python et leur dernière tentative. Les références copiées utilisent `galaris://work/`.
Consulter une ancienne tentative ne la relance pas.

En mode Rust, le budget d’un travail comptabilise également les appels de sa
lignée archivés dans le journal. Si le budget empêche de démarrer la phase
suivante, le travail attend sans relancer la décision de dispatch. La suppression
définitive des travaux traités nécessite `WORK_PURGE` et conserve les résultats
encore nécessaires à un autre travail.

Le suivi d’un travail repris depuis Python affiche les jalons historiques et la
durée des appels effectivement journalisés. Si aucun jalon n’a été enregistré,
le suivi ne remplace pas l’information manquante par une estimation.

Après la purge d’une trace LLM, le détail de l’appel affiche jusqu’à 500 caractères de son prompt.
L’archivage manuel retire l’appel du journal. Son coût continue de compter dans les totaux
d’**Activité → Appels LLM** et dans le bilan du travail.

Un lien vers l'onglet Travaux ou un travail conserve sa cible pendant la vérification de vos
droits. Le contenu s'ouvre lorsque l'accès est confirmé ; les onglets non autorisés restent absents.

En conversation texte ou vocale, l'agent peut lancer un travail lorsque les outils du dialogue
ne suffisent pas. Le travail peut explorer la méthode et les moyens disponibles : cette incertitude
ne vous oblige pas à réaliser vous-même le traitement. Son lancement confirme la prise en charge,
pas la réussite du résultat. Les droits et accords nécessaires restent applicables ; une préférence
humaine indispensable doit être précisée avant le travail.

## Consulter les coûts enregistrés

Dans le détail d'un travail, ouvrir **Détails**, puis **Bilan des coûts** dans la zone
de consommation. Le bilan charge à la demande les appels de ce travail et de ses
descendants autorisés, une seule fois par appel physique, avec une ventilation par usage.
Il conserve les échecs et reprises ; les totaux des travaux parents ne sont pas additionnés.

Les montants déclarés, estimés et inconnus sont distingués. **—** indique une information
absente, pas un coût nul. Sur abonnement, la facturation par appel est nulle ; la valeur
d'inférence reste séparée. Les nouveaux montants survivent à la suppression des traces
détaillées. Les anciennes données déjà supprimées et les opérations non tracées ne sont
pas reconstituées. **Actualiser** relit les preuves ; changer de travail efface l'ancien bilan.
Un statut réussi ne suffit pas à prouver un résultat métier, donc aucun coût par réussite
métier n'est déduit de ce statut.

## Mémoire utile au travail

Dream peut retenir des faits durables issus des travaux réussies, de leurs travaux délégués
et des cycles de Goal. Les instructions préparées par un agent restent attribuées
à l'IA ; elles ne constituent pas une déclaration personnelle de l'utilisateur.
Une exclusion de capture sur un travail s'applique aussi à ses descendants.

Les souvenirs sont privés à chaque agent. Les Documents et leurs résumés partagés,
les Datasets et les définitions de Process conservent leurs propres droits et contenus.
Les procédures apprises relèvent des Skills. Une ressemblance entre deux souvenirs
ne suffit pas à supprimer un complément ; un désaccord explicite conserve les deux faits.

Le contexte automatique réserve jusqu'à la moitié des places aux souvenirs ordinaires
lorsqu'un calendrier chargé remplit les autres places. Des résultats proches ne prouvent pas que
l'agent connaît la réponse : il doit vérifier les sources et signaler les informations
manquantes. Un conflit rappelé porte ses sources et dates ; le fait le plus récent
n'est pas automatiquement considéré comme vrai.

## Standard et high

Le niveau d’effort ne désigne pas deux architectures différentes. Le même driver exécute la
travail, mais Galaris peut sélectionner un modèle plus puissant. La méthode de travail et
le choix de coordonner plusieurs travaux sont des décisions distinctes du niveau d’effort.

| Niveau | À privilégier pour | Effet attendu |
|---|---|---|
| `standard` | conversation, recherche simple, opération bornée et déterministe, y compris une action destructive explicitement autorisée | réponse rapide et économique ; garde-fous ordinaires inchangés |
| `high` | ambiguïté réelle, contexte substantiel à reconstruire, diagnostic ou récupération complexe, décisions fortement couplées, création technique ou créative exigeante | modèle d’exécution plus robuste |

Le risque opérationnel ne détermine pas à lui seul l'effort : supprimer un fichier précisément
identifié ou réinitialiser un dépôt exact après autorisation explicite peut rester `standard`. Les
contrôles de portée, confirmations et protections contre les effets destructifs restent applicables
quel que soit le niveau.

Vous pouvez laisser Galaris choisir. Les directives `@standard` et `@high` forcent le niveau
lorsqu’elles sont disponibles dans votre canal. `@exec` et `@plan` forcent la route, mais un
driver qui interdit le planner ne peut pas être contraint à l’utiliser.

Pour un document unique, ses recherches, chapitres et relectures restent dans une même exécution
afin de conserver leur cohérence. Un ensemble de livrables pouvant être validés et repris
séparément peut passer par `PLAN`, même s'ils doivent être traités dans l'ordre et partagent un
suivi commun. Un petit lot mécanique ne nécessite pas à lui seul un plan.

Dans le Chat natif, `@work` placé n’importe où dans le message crée immédiatement un travail durable
avec le texte restant comme objectif, sans appel au LLM de conversation. Pour le harnais interne
Galaris, `@plan` suffit lui aussi à créer le travail et à forcer sa planification, sans ajouter `@work`.
Ces directives se combinent, sans ordre imposé, avec `@standard` et `@high`. `@approve` ne donne
aucun accord. Les actions sensibles utilisent [les autorisations](../admin/service-administration.md). Le Chat
conserve le round et publie aussitôt une confirmation déterministe
dans la room ; le résultat du travail y sera publié à sa terminaison. Le bouton `@` du composeur
affiche uniquement les directives compatibles avec le driver de l’agent sélectionné.

Le résultat revient automatiquement dans la discussion, même si un outil ou une pièce jointe
a échoué. Si l’agent a déjà envoyé ce même résultat dans cette discussion, Galaris ne le renvoie
pas. Une pièce jointe indisponible n’empêche pas la publication du texte.

Après un accord humain sur une action d'un harnais géré, le même travail reprend le même
appel lorsque son exécuteur a repris la main. L'accord reste enregistré pendant cette
attente ; ne créez pas une autre travail pour contourner un refus de reprise et ne répétez
pas l'action. Une pause manuelle reste prioritaire.

Un travail peut continuer pendant plusieurs heures tant qu'elle progresse et respecte les
limites de durée, de requêtes et d'outils configurées par l'administrateur.

## Modifier une consigne pendant les contributions

Lorsqu’un Travail lancé depuis le Chat demande une contribution à un autre
agent, son état passe en attente. L’autre agent reçoit la consigne à traiter.
Le résultat final revient dans la conversation d’origine. Si le droit de
consulter la contribution est retiré pendant l’échange ou la synthèse,
Galaris interrompt ce parcours sans publier son contenu.

Dans la même discussion, précisez ce qui change et ce qui reste valable, par exemple :
« Le budget passe à 6 800 EUR ; les engagements restent de 6 300 EUR. »
Lorsque l'agent accepte cette modification pour le travail en cours, elle peut rester en attente
pendant que ses collègues terminent leurs contributions. Le responsable doit ensuite reprendre
la synthèse avec la nouvelle contrainte et conserver les informations toujours valables.
Une confirmation de mise en attente ne signifie pas que le livrable est déjà corrigé.
Une pause manuelle reste prioritaire ; un travail terminé n'est pas rouverte par cette voie.

## Ce qui se passe après l’envoi

Une demande qui poursuit un travail peut réutiliser son document de suivi sans recopier
son URI dans le dernier message. Galaris résout cette référence depuis le contexte et
conserve la justification de sa mise à jour. Cela n'autorise pas à modifier les autres
documents cités dans la discussion ; leurs droits d'accès restent applicables.

1. La demande créée dans cet écran devient un travail durable.
2. Le Dispatcher choisit la route, l’effort et l’organisation du travail.
3. Une précision manquante peut suspendre la demande ; le planner prépare les travaux décomposables.
4. Le driver exécute l’agent avec ses outils autorisés.
5. Galaris enregistre la trace et le résultat, puis reprend les parents éventuels.

Les conversations texte et voix suivent leur propre contrôleur et leur exécuteur configuré. Elles
ne passent pas par le Dispatcher de travaux ; lorsqu’elles ont besoin d’un travail durable, elles
créent un travail explicitement liée.

En mode voix native, vous pouvez reprendre la parole pendant une consultation lente.
L'agent coupe sa réponse et ne reprend pas automatiquement l'ancienne phrase lorsque le
résultat arrive. Les actions déjà effectuées restent enregistrées.

Le contexte de conversation présente les travaux et processus réellement actifs de l’agent,
y compris ceux lancés dans une autre discussion : travail en file, en cours ou en attente,
avec la question ou la dépendance connue. Une attente ancienne reste visible tant qu’elle
n’est pas résolue. Les éléments terminés, en cours d’annulation ou mis en pause manuellement
sont exclus. Vous pouvez ainsi répondre à une question ou envoyer le fichier attendu dans
la conversation : l’agent dispose du contexte pour reconnaître cette contribution. Si plusieurs
attentes correspondent, il doit demander une précision ; la réponse reste soumise aux droits
et à la validation du mécanisme de reprise concerné.

Si le profil de l'agent configure un modèle Décision, le dispatcher de conversation aide à
rattacher votre message à une attente ou à un travail en cours et à choisir un nouveau processus
à lancer. L'agent réalise ensuite l'action avec les contrôles habituels. Sans ce modèle ou si
l'analyse ne peut pas conclure, il doit faire lui-même cette recherche et lancer le processus
adapté si nécessaire. Une demande de suivi ne débloque pas une question en attente.

La même projection est disponible pour la supervision via
`GET /api/conversations/agents/{agent_id}/active-work?page=1&page_size=50`.
Elle réunit les travaux et les exécutions de processus internes et externes, avec leur état
opérationnel, leurs attentes et leurs références. La réponse contient `items`, `total`,
`page`, `page_size` et `observed_at` ; `kind` distingue `work` de `process`, et `engine_code`
identifie le moteur d’un processus. L’accès exige `WORK_ACCESS`, `PROCESS_READ` et la gestion
de l’agent ; les droits de lecture des processus restent appliqués. La pagination accepte
jusqu’à 500 éléments par page.

## Terminer un travail de force

**Terminer de force** rend le travail terminale en erreur et révoque son bail d’exécution,
même si sa révision a changé depuis l’ouverture du détail. Une tentative active est annulée
sans attendre la coopération du harnais. Un worker tardif ne peut plus enregistrer son résultat.
Les droits de modification et la portée de gestion de l’agent restent requis.

L’arrêt est enregistré avant la clôture du cycle d’objectif et les notifications. Ces traitements
ont une attente bornée : leur échec est journalisé et ne remet pas l’arrêt en cause. Répéter la
commande conserve l’état terminal et retente la clôture d’un cycle encore ouvert. Les effets
déjà envoyés à un système externe ne sont pas annulés rétroactivement.

## Une méthode adaptée au travail

Une action bornée, comme renommer un fichier précisément identifié, reste directe.
Une mission longue ou complexe peut conserver un suivi par jalons dans le même travail :
préparation, critères d’acceptation, résultats observés, ressources et prochaine action.
Ce suivi aide à reprendre le travail sans perdre son contexte ni répéter des effets déjà acquis.
Il ne crée pas de travaux délégués pour chaque phase d’un même livrable.

Dans une conversation, une relance comme « et sa limite ? » peut reprendre le sujet humain
récent pour rechercher les souvenirs, même si la recherche vectorielle est indisponible.
« Autre sujet » écarte cet ancien sujet de la recherche automatique. Les droits et la portée
du contact continuent de s'appliquer ; un sujet d'historique ne constitue pas une preuve.

Le détail de travail permet d’inspecter l’activité, les outils et les résultats. L’agent retrouve
le suivi enregistré avec `work_get` et envoie les changements de son travail actif à
`work_update`. Il indique la clé du jalon et les champs à modifier. Le serveur conserve
le reste du suivi et remet l’ancien jalon actif en attente quand l’agent en active un autre.
Le reçu confirme le suivi enregistré et explique les changements écartés.
Le contrôle de révision est disponible pour corriger ou remplacer intentionnellement le plan.
Le suivi conserve au plus vingt jalons. Un jalon terminé exprime l’avancement déclaré par
l’agent. Les ressources et les reçus d’action établissent la réalisation et la livraison.
Si l'exécution se termine normalement avec un jalon obligatoire bloqué, le travail affiche
**Terminée · objectif non atteint**. Le libellé du jalon bloqué et le bilan partiel restent
consultables, ainsi que le motif et la prochaine action lorsque l’agent les a indiqués.
Une attente déjà ouverte conserve le travail en attente. Les étapes d'un plan
qui dépendent du résultat manquant sont écartées. **Réessayer** relance le travail bloqué et
préserve les étapes déjà réussies.
Dans la conversation, demandez à l’agent de poursuivre le même travail. `work_resume` choisit
la reprise d’une pause utilisateur ou une nouvelle tentative selon l’état enregistré.
Le reçu `resumed` signale la levée de la pause et `retried` la mise en file d’une
nouvelle tentative. Consultez le Travail pour voir le résultat de l’exécution.
Un second appel ne crée pas de doublon. Le reçu `unchanged` en indique le motif,
par exemple une clarification attendue ou une action dont le résultat reste incertain.

Pour reprendre une ancienne exécution Rig liée à une tâche de projet, vérifiez que
la tâche est active et que votre rôle permet de modifier le travail et la tâche.
Si vous perdez cet accès après avoir demandé la reprise, le travail revient en pause
avant tout nouvel appel au modèle. Une fois l’accès rétabli, demandez à nouveau
la reprise sur le même travail. Une relance après échec reste en erreur si cet accès
manque au moment du départ.

Un complément facultatif indisponible, par exemple une note documentaire conditionnelle,
ne fait pas échouer la réponse principale. L'agent explique son omission dans le bilan ;
ce complément est exclu des jalons applicables dans la progression, sans être déclaré réalisé.
Les autorisations d'écriture restent nécessaires.
Un travail terminé ne peut plus être amendée : pour autoriser les cibles encore hors périmètre,
formulez une nouvelle demande explicite en référençant le travail déjà réalisé.

Pour actualiser les documents d’un dossier déjà identifié dans l’échange, vous pouvez désigner
ce dossier sans répéter chaque document. Galaris vérifie l’appartenance au dossier et les droits
à chaque édition ; cette demande n’autorise pas leur suppression ni leur envoi ailleurs.

Dans le Chat, le nom des outils apparaît à côté de **Détails**. Ouvrez **Étapes de réflexion**
puis l’outil pour voir son état. Si vous avez accès aux appels LLM et que le reçu est encore
accessible, vous pouvez consulter les paramètres et le retour, même après reconnexion.
Les aperçus sont limités et les secrets masqués. Un appel refusé conserve sa trace sans
révéler les paramètres rejetés.

Pour retrouver le travail créé par `work_run`, ouvrez **Appels LLM** dans la réponse du Chat
et dépliez l’appel qui a lancé l’outil. Le champ `resource_uri` du retour identifie le travail.
Pour comprendre le choix de l’exécutant, ouvrez **Détails** sur ce travail puis
**Résultat de l’exécution → Appels LLM**. Chaque décision de routage possède sa propre entrée
avec le modèle, la demande et la réponse, y compris pendant une attente de précision.

Quand l'agent amende un travail en cours, sa trace conserve les appels déjà effectués. L'agent
reprend avec la consigne révisée et les résultats consignés dans son checkpoint.

Pendant une réflexion longue, les sauvegardes intermédiaires sont espacées pour laisser
l'exécution avancer. Les résultats d'outils, erreurs et fins de blocs restent enregistrés
immédiatement ; rouvrir le travail retrouve le dernier suivi sauvegardé.

Si le périmètre ou la profondeur attendue change sensiblement le travail, Galaris peut poser
une question avant de commencer. Répondez dans la conversation liée à la demande. Une inconnue
technique que l’agent peut résoudre par inspection autorisée relève de sa préparation.

## Planner : décomposer un travail coordonné

Dans le suivi détaillé de travail et le panneau de travaux de la discussion, une alerte apparaît
après deux minutes sans activité reçue : réflexion, texte, génération d'arguments ou résultat
d'outil. Elle disparaît dès que l'activité reprend et n'annule ni l'appel ni le travail. Une
réflexion longue reste donc autorisée. Les pauses et attentes déclarées ne déclenchent pas
cette alerte ; une connexion indisponible est signalée séparément.

Pour un travail exécutée par le harnais interne, le bouton **Interrompre l’appel et reprendre**
permet aux utilisateurs autorisés à modifier le travail de demander une reprise guidée.
Le moteur ferme l’appel de génération courant puis poursuit le même travail avec ses résultats
d’outils et son budget conservés. Il refuse l’interruption si un outil est en cours ou si son
effet est incertain. La demande, son acceptation ou son refus apparaissent dans le suivi ;
une réponse tardive après un changement de travail ou de tentative ne modifie pas le suivi courant.

Si l'agent interne répète son raisonnement sans progresser, Galaris interrompt cette
génération et lui demande de changer d'approche, en conservant les résultats d'outils acquis.
La récupération est bornée : une boucle persistante laisse le travail inachevée avec un diagnostic.
La relance d'un plan en échec repart de sa première étape inachevée, y compris dans les groupes
imbriqués, sans rejouer les éléments réussis. Un document qui demande encore des contrôles ou
une mise à jour du suivi reste dans l'inventaire de travail.

Le planner découpe uniquement un objectif qui exige plusieurs blocs de travail coordonnés.
Chaque feuille du plan est une vraie travail. Une étape n’est pas censée « réfléchir » ou
« rédiger la réponse finale » : elle doit produire une partie vérifiable du résultat.

Le découpage privilégié répète le même traitement complet sur des éléments indépendants :
un fichier à traiter donne un travail qui le lit, le transforme, le vérifie et enregistre son
résultat. Un travail unique, même complexe, reste entière : ses phases de recherche,
construction et validation ne deviennent pas des travaux délégués. Cela vaut aussi avec `@plan`,
qui choisit l'orchestration sans remplacer le travail demandé par la rédaction d'un plan.

Pour un traitement répété sur de nombreux documents ou enregistrements, le planner peut créer
une collection : Galaris identifie les éléments depuis l'inventaire, puis crée un travail par
élément, par vagues. « Un workspace après l'autre » conserve cet ordre tout en séparant les
documents. Le total de progression se précise à la découverte de chaque collection. En cas
d'erreur, **Réessayer** sur le plan reprend le travail en échec et conserve les éléments réussis.
Les plans déjà enregistrés ne sont pas redécoupés automatiquement.

Si vous avez demandé un bilan à enregistrer même en cas d’échec, une clôture indépendante
peut le produire après les travaux échoués. Les autres étapes dépendantes sont écartées.
Un bilan réussi conserve l’erreur du plan ; un réessai manuel reprend le travail inachevé
et actualise ce bilan, en préservant les autres réussites.

Pour les harnais réseau gérés, **Réessayer** lance une nouvelle inférence avec les mêmes
paramètres de travail. Le travail et ses tentatives précédentes restent disponibles ; aucune
modale de nouveau travail n'est nécessaire, même si l'ancien runtime n'a plus d'état reprenable.
Galaris retire l'ancienne opération et attribue une nouvelle identité et une nouvelle autorité
runtime. Les reçus d'outils précédents restent disponibles pour vérifier les effets déjà produits.
La récupération automatique après interruption observe toujours l'opération existante.

Un petit lot mécanique d'au plus cinq éléments connus peut rester une seule travail, par
exemple renommer trois documents avec les noms fournis. Lire, transformer et vérifier chaque
document reste un traitement par document, même pour un petit lot. Plusieurs cibles ne
suffisent pas, à elles seules, à déclencher le planner.


Ces aides sont activées par driver. Dans la configuration actuelle :

| Driver | Planner |
|---|---:|
| Interne (Rig Core) | oui |
| Hermès | non |

Hermès conserve ainsi ses capacités propres sans être enfermé dans un second harnais.

<a id="reply-to-work"></a>
## Quand Galaris pose une question

Une information essentielle peut manquer : destinataire, fichier, période, autorisation ou
choix irréversible. L’agent doit alors poser une question courte et attendre au lieu de
deviner. Une question est un résultat valide du tour en cours ; répondez dans la même
conversation pour continuer.

Dans le Chat privé, si la question du travail ou sa relance est le dernier message
et qu’une seule réponse est attendue, écrivez directement votre réponse. Cela fonctionne
aussi pour une deuxième précision. Si plusieurs questions sont en attente ou si la
discussion a continué, utilisez **Répondre** sur la bonne question ou sa relance,
ou indiquez sa référence `#…` avec votre réponse. Une réponse ambiguë reste dans le
brouillon pour vous permettre de préciser sa destination.
Les nouvelles demandes de clarification du Planner sont relancées dans la même conversation
après environ 4 heures puis 24 heures et expirent au bout de trois jours.
Lorsqu’un travail de Process pose une question en cours d’activité, les deux relances sont
espacées davantage, après environ un jour puis trois jours. Les relances portent la référence
de la question initiale et cessent dès que la réponse est enregistrée.

Le travail conserve vos réponses. Le Chat affiche directement la question rédigée par
le modèle. Si une information essentielle manque encore, le modèle peut poser une
question différente. Le serveur ne fournit aucune question par défaut.
Une ancienne réponse ne résout pas la nouvelle question. Une question impossible à transmettre
ou expirée sans réponse termine le travail en erreur, sans travail ni réessai automatique.
Un réessai explicite repasse par le routage. Pour le cadrage d’un
plan déjà choisi, le Planner peut demander une unique série de précisions et reprendre à
l’expiration avec des hypothèses explicites. Aucune expiration ne donne une autorisation
d’action sensible.

Si une étape signale qu'un document est hors du périmètre autorisé, changer d'outil ou
réessayer ne donne pas le droit de le modifier. Pour autoriser cette modification, précisez
l'URI exacte du document dans un amendement du travail racine. L'agent reçoit un diagnostic
distinct d'une erreur d'arguments ; ce refus ne crée pas automatiquement une demande
d'autorisation ni une mise en attente.

Quand la suite dépend de la réponse d'un collègue, l'agent peut demander une attente immédiate :
il termine les appels d'outils déjà engagés puis reprend avec la réponse, sans renvoyer la demande.
Par défaut, il peut continuer son travail indépendant et solliciter d'autres collègues avant
la fin du tour. Les délégations conservent ce fonctionnement.
Un effet dont le résultat reste incertain doit d'abord être réconcilié.

<a id="action-approval"></a>
## Examiner une demande d’autorisation

Dans **Superviser → Permissions**, sélectionnez l’agent et ouvrez sa demande en attente. Vérifiez l’action demandée et la ressource concernée. Pour décider uniquement de cette exécution, autorisez ou refusez l’action. Les options « Toujours » s’appliquent aussi aux demandes futures dans le périmètre indiqué.

Quand une fonction comme `image_generate` demande votre accord, le Work affiche
**En attente** et **Autorisation attendue**. Cette attente ne déclenche aucune alerte
d’inactivité. La demande arrive dans la discussion privée à l’origine du Work si elle
vous réunit encore avec l’agent. Sinon, Galaris réutilise votre discussion privée active
la plus récente avec lui ou en ouvre une si nécessaire.

Dans le Chat, **Autoriser une fois** et **Refuser une fois** concernent l’appel affiché.
**Toujours autoriser** et **Toujours interdire** modifient la règle de cette fonction
sur cette connexion, y compris pour de futurs paramètres. Une personne chargée de
valider un envoi pour le compte d’un tiers peut seulement décider de cet envoi.
Vous pouvez rouvrir le Chat pendant l’attente. Une fois la décision enregistrée,
le message indique le choix retenu.

Pour créer puis compléter un document, l’agent peut demander un accord de création et
confier la suite à un travail de fond sur le même document. Si l’écriture est **Sur demande**,
un second accord porte sur la modification préparée. Vous pouvez fermer puis rouvrir le Chat
pendant l’attente. Refuser la création ne crée aucun document ; refuser la modification
conserve le contenu déjà créé. Un accord ponctuel ne change pas la règle des appels suivants.

Dans les **Autorisations des fonctions MCP**, **Global (tous)** propose **Activé**,
**Sur demande** ou **Désactivé** sous forme de boutons accolés : coche verte, point
d’interrogation jaune et croix rouge. Le bouton sélectionné apparaît sur fond plein ;
chaque bouton décrit son effet dans une infobulle. Sans règle globale enregistrée, cette colonne affiche
la valeur définie par le logiciel lorsque la connexion en hérite. Sélectionner un bouton
dans **Cette connexion** définit une exception : les boutons globaux de cette ligne
apparaissent tous non cochés et restent cliquables. Cliquer sur un bouton **Global (tous)**
enregistre cette règle et remet cette connexion en héritage ; ses boutons locaux deviennent
tous non cochés. Les exceptions des autres connexions sont conservées.
La sélection change immédiatement et les boutons restent cliquables pendant la sauvegarde.
Les choix successifs d’une même capacité sont enregistrés dans l’ordre. En cas d’échec,
un message vous prévient et Galaris recharge les règles enregistrées.

Si une action du Navigateur attend votre accord, le travail conserve sa session
privée et peut reprendre sur la page déjà ouverte. Le délai d’inactivité du
Navigateur continue de s’appliquer. La fin du travail libère la session.

Pour la navigation web, **Sites publics autorisés** est le choix initial des nouvelles installations du Navigateur,
globalement ou pour un agent : les nouveaux sites publics ne
déclenchent alors plus de demandes réseau par site. Les instances existantes gardent leur
comportement ; **Autorisation par site** reste disponible.
Localhost et les réseaux privés restent bloqués par défaut ; les filtres et refus explicites
restent actifs. Voir [l’administration du Navigateur](../admin/service-administration.md).

<a id="mail-journal"></a>
## Consulter et rédiger des mails

Dans **Connaissances → Mails**, le sélecteur regroupe vos boîtes sous **Moi**
et celles des agents que vous gérez sous **Agents**. La liste affiche l’avatar
du propriétaire ou ses initiales. Même si vous administrez les connexions
d’autres personnes, leurs boîtes restent absentes du sélecteur.

Galaris conserve temporairement en base les listes et messages consultés sous
forme chiffrée. Les pièces jointes restent chez le fournisseur. En revenant
dans un dossier, vous pouvez lire la dernière liste disponible pendant sa
synchronisation. **Actualiser** demande immédiatement les dernières données
au fournisseur. Si la synchronisation échoue, un avertissement signale que
la liste peut être ancienne. Les éléments reçus en partage sont vérifiés en direct.

Quand vous consultez votre boîte de réception ou celle d’un agent que vous
gérez, Galaris écoute les changements si le serveur accepte IMAP IDLE et
qu’une écoute est disponible. La vérification toutes les 30 secondes peut
alors confirmer que rien n’a changé sans interroger le fournisseur. Les
vérifications du navigateur s’arrêtent quand l’onglet est masqué et reprennent
à son retour. Plusieurs onglets partagent la même écoute.

Après fermeture, Galaris actualise la première page de la boîte de réception
consultée toutes les 15 minutes. Après un jour sans consultation, le délai
passe à une heure, puis à six heures après trois jours. Cette actualisation
ne marque aucun message comme lu et ne lance aucun travail pour un agent.

Sur un petit écran, la flèche de retour ramène à la liste. La recherche
porte sur le dossier sélectionné. Dans les filtres, activez **Tous les dossiers de la boîte**
pour étendre la recherche aux dossiers accessibles. Par exemple, saisissez
`from:alex subject:"ordre du jour" is:unread has:attachment`. Les critères
`after:2026-03-01` et `before:2026-04-01` délimitent une période.
Le lecteur affiche le HTML filtré, permet de passer au texte brut et de télécharger
les pièces jointes. Les images distantes restent bloquées par défaut. Les afficher
peut révéler à l’expéditeur que vous avez ouvert son message.
Vous pouvez marquer le message comme lu, lui ajouter une étoile ou le déplacer.
Pour agir sur plusieurs mails, cochez les messages ou la page entière, puis choisissez une action.
L’archivage dépend des dossiers disponibles chez le fournisseur.

Dans **Préférences de la boîte**, choisissez la densité, le regroupement des échanges
de la page, les raccourcis et le délai de lecture automatique. Par défaut, ouvrir un message
ne le marque pas comme lu. La mise en attente masque un message dans votre vue jusqu’à
l’heure choisie. Retrouvez-le dans **En attente**. Les étiquettes colorées utilisent les
mots-clés IMAP du serveur. Un déplacement peut être annulé si le fournisseur renvoie
la référence de destination. Maj et Ctrl (Cmd sur Mac) permettent de sélectionner
plusieurs lignes avant de les glisser vers un dossier accessible en écriture.

**Réponse rapide** ouvre l’éditeur sous le message. Définissez votre signature et vos
modèles dans les préférences. Pour différer un envoi, choisissez une date et une heure
ou activez le délai d’annulation. Avant la prise en charge par le serveur, utilisez
**Annuler** dans la notification ou **Annuler l’envoi** dans les brouillons.
Un changement de droits ou de compte peut suspendre l’envoi. En cas de livraison
incertaine, vérifiez la boîte d’envoi avant de renvoyer le message.

Dans une boîte personnelle ou celle d’un agent géré, ouvrez **…** dans le lecteur.
Selon vos droits, vous pouvez ajouter l’expéditeur aux contacts, préparer un événement
ou une tâche, créer un document personnel ou copier une pièce jointe dans les fichiers
d’un agent. Vérifiez le calendrier, la date, le destinataire et le texte proposé avant
d’enregistrer. Les longs messages peuvent être abrégés, ce que signale une ellipse.

Pour déléguer, résumer, extraire des informations ou préparer une réponse, relisez
l’objectif du Work et choisissez l’agent. Vous pouvez aussi lancer un processus avec
des données JSON modifiables. Ces actions transmettent une copie des données validées.
Elles ne donnent aucun droit supplémentaire sur la boîte. Pour donner accès au message
original, utilisez les règles de partage. Retrouvez le suivi sous **Opérations agentiques**.

Sur ordinateur, faites glisser les deux poignées entre les dossiers, les messages et le lecteur.
Au clavier, sélectionnez une poignée avec Tab puis utilisez les flèches gauche et droite.
Un clic droit ou le bouton **…** ouvre les actions du dossier ou du message.
Dans une boîte que vous gérez sans restriction de dossiers, utilisez **Nouveau dossier**
ou créez un sous-dossier depuis son parent. Vous pouvez renommer ou déplacer un dossier
personnel avec son contenu. Les partages directs suivent le déplacement et les droits
hérités dépendent du nouveau parent. Les dossiers spéciaux sont protégés. La suppression
d’un dossier sans sous-dossier efface définitivement ses messages et leurs partages.

Si vous gérez la boîte, ouvrez **…** sur le dossier désigné par le serveur IMAP puis
choisissez **Vider la corbeille** ou **Vider les spams**. Vérifiez la boîte et le dossier
avant de confirmer. La suppression est définitive et inclut les messages masqués par
les filtres. Les sous-dossiers et les règles de partage du dossier restent en place.
Cette opération nécessite un serveur compatible avec la suppression ciblée par UID.

**Nouveau message**, **Répondre**, **Répondre à tous** et **Transférer** ouvrent l’éditeur
HTML avec sa barre d’outils. Ajoutez vos fichiers comme dans une tâche de projet.
Vérifiez le compte expéditeur avant l’envoi. Le transfert reprend les pièces jointes.
Pour reprendre une rédaction, choisissez **Brouillons** dans la même boîte. Galaris enregistre
automatiquement et chiffre le texte et les fichiers pour votre usage personnel, même sur une
boîte d’agent. Ces brouillons restent dans Galaris. Le dossier **Brouillons IMAP** présente
les messages conservés chez le fournisseur. En cas d’envoi incertain, vérifiez les messages
envoyés avant de réessayer. Un envoi accepté peut avoir échoué à enregistrer sa copie IMAP.

Dans votre boîte personnelle, ouvrez **… → Règles de partage** pour partager un dossier,
ses messages et ses sous-dossiers. Vous pouvez aussi ouvrir les règles d’un dossier parent
pour modifier les droits hérités à leur source. Choisissez **Partager le message** pour
limiter l’accès à un mail. Les droits accordés à une personne, un agent ou une équipe
ne permettent ni d’envoyer depuis votre adresse ni de vider la corbeille ou les spams.
Pour consulter les dossiers ou messages reçus en partage, ouvrez **Partagés avec moi**
avec l’icône de dossier partagé, puis choisissez la source. Cette action est disponible
même sans boîte personnelle. **Règles de partage** indique votre niveau d’accès au dossier.

### Suivre les opérations agentiques

Dans un message de la boîte d’un agent, dépliez
**Opérations agentiques**. Ouvrez un travail de traitement, un travail délégué ou une
exécution de processus pour en consulter le détail. La liste dépend des liens enregistrés
pour ce message et de vos droits sur chaque ressource. La rubrique peut donc être vide.
Consulter le mail vous-même ne donne aucun accord de traitement à l’agent.

Avec le droit de consulter les travaux, ouvrez le travail dans **Opérations agentiques**
pour voir son avancement, son résultat ou son erreur. Le travail reçoit le compte et la
référence exacts du mail. Dream peut retenir les faits durables issus d'un traitement
réussi. Si vous demandez un état récent, comme la livraison d'un colis, l'agent peut
lancer un travail de vérification dans la boîte source depuis le Chat.

La synchronisation du Webmail actualise la boîte affichée. Elle ne lance pas de travail
lorsqu’un nouveau mail arrive. Pour déclencher un travail à partir d’une réception autorisée,
le propriétaire de l’agent doit disposer des droits `MAIL_EDIT` et `WORK_EDIT` et appeler
`POST /api/mail/inbound/{receipt_id}/admit` avec `{"paused":false}`.
Une nouvelle demande pour la même réception renvoie le travail existant.

Par défaut, une adresse mail présente dans les **Contacts** de cet agent autorise directement
le traitement. Un nom affiché, une autre adresse ou le carnet d’un autre agent ne suffit pas.
Un expéditeur inconnu déclenche une autorisation commune auprès du responsable de l’agent,
dans le Chat privé et dans **Permissions**.
Un refus ou une expiration ne déclenche aucune lecture ni travail. L’accord permet à l’agent
de reprendre la lecture demandée.

La fonction **mail_process** utilise les mêmes règles globales et locales que les autres fonctions :
**Actif** permet de traiter tous les expéditeurs ; **Sur demande** impose un accord pour chaque mail,
y compris ceux des contacts ; **Bloqué** interdit le traitement. Sans règle explicite, les contacts
sont admis et les inconnus demandent un accord. **Toujours traiter les mails** active cette fonction
uniquement pour la connexion de cet agent. **Toujours interdire le traitement des mails** la
bloque pour tous les expéditeurs de cette connexion, sans lire les mails suivants ni créer
de travail. Modifiez ou retirez l’une ou l’autre décision dans le tableau de bord **Permissions** de l’agent.
Les autorisations d’envoi restent indépendantes du droit de lire et traiter le mail.
Pour un agent, seuls les mails de la boîte de réception (`INBOX`) peuvent être traités, lus ou admis en travail,
y compris leurs pièces jointes. Une recherche dans Envoyés, Corbeille, Archives ou un sous-dossier
peut retourner des en-têtes, mais ne crée aucune réception ni demande de traitement.
Les anciennes entrées hors INBOX ne peuvent plus reprendre leur traitement. Le journal couvre
les mails INBOX retrouvés par les outils de l’agent.
La consultation humaine des dossiers IMAP depuis [Fichiers](files.md) reste indépendante :
elle permet de lire les autres dossiers sans donner d’autorisation à l’agent.

Si une connexion Mail exige une validation humaine, son responsable désigné reçoit une demande
privée dans le Chat pour chaque mail préparé. Vérifiez les destinataires, l’objet, l’aperçu du
contenu et la liste des pièces jointes, puis autorisez ou refusez l'action.
Vous pouvez aussi répondre à la demande dans **Permissions**.
L’accord concerne uniquement ce mail et permet au travail de reprendre l'appel préparé :
« accord enregistré » ne signifie pas encore « envoyé ». Sans réponse, le mail reste non envoyé ;
une autorisation expirée exige une nouvelle demande.

Après acceptation du mail par SMTP, Galaris en conserve une copie dans le dossier « Envoyés »
configuré ou annoncé par votre serveur. Si cette copie échoue, le reçu le précise sans
annuler l'envoi réel. Une reprise avec la même clé et le même contenu répare la copie
sans envoyer un second mail.

<a id="work-status"></a>
## Lire l’état d’un travail

Le texte du Chat continue d'apparaître pendant la génération. La supervision des appels
LLM se rafraîchit au plus quatre fois par seconde ; une mise à jour manquée est récupérée
automatiquement. La réponse finale et les coûts conservés restent complets.

| État affiché | Signification pratique |
|---|---|
| Création / dispatch | la demande est en cours de routage |
| Exécution | l’agent travaille ou appelle des outils |
| Plan | Galaris crée ou avance dans les étapes |
| En attente | le travail attend une réponse, une autorisation, un collègue ou une étape ; ouvrez le détail pour identifier ce qui la retient |
| En pause | le travail a été mise en pause ; utilisez la reprise lorsque vous souhaitez poursuivre |
| Terminée | l’exécution s’est terminée et aucun blocage obligatoire n’est signalé |
| Terminée · objectif non atteint | l’exécution s’est terminée et un jalon obligatoire reste bloqué |
| Erreur | la tentative a échoué ou a été interrompue après les reprises autorisées |

Les onglets **Conversations textuelles** et **Appels téléphoniques** utilisent leurs propres états.
« À jour » signifie que tous les messages connus ont été traités ; « En attente » qu’un nouveau
round peut être réclamé ; « En cours » qu’un contrôleur répond actuellement.

Un succès technique ne garantit pas que le contenu est parfait. Pour une action importante,
vérifiez le livrable, la destination et les outils appelés.

La pause conserve le travail ; la reprise poursuit selon les preuves disponibles.
Un remplacement explicite attend l’arrêt confirmé de l’ancienne travail, de ses descendants
et des processus associés. Une demande d’arrêt reçue, une erreur réseau ou une fin logique
ne prouvent pas toujours l’arrêt distant. Les Goals et attentes non pris en charge restent
refusés par ce parcours ; les autres travaux indépendants sont conservés.

## Écrire une demande fiable

Une bonne demande contient quatre éléments :

1. le résultat final : « produire un CSV », « répondre à Paul », « corriger le document » ;
2. les entrées exactes : période, fichiers, URL, identifiants et destinataires ;
3. les contraintes : langue, format, limites, éléments à ne pas modifier ;
4. le contrôle attendu : totaux vérifiés, fichier partagé, réponse confirmée.

Préférez :

> Analyse les factures de juin dans `nextcloud://compta/2026-06/`, crée `synthese.csv` avec les colonnes
> fournisseur, HT, TVA et TTC, vérifie que HT + TVA = TTC, puis partage le fichier dans le
> salon Comptabilité. Ne modifie pas les fichiers sources.

À :

> Occupe-toi des factures.

## En cas de résultat surprenant

- Vérifiez que le bon agent et le bon salon ont été utilisés.
- Ouvrez le détail du travail et regardez les outils réellement appelés.
- Reformulez la cible exacte plutôt que d’ajouter « fais attention ».
- Si l’action peut avoir un effet de bord, demandez une vérification avant répétition.
- Transmettez à l’administrateur l’identifiant de travail visible dans l’interface ; il permet
  de retrouver les traces sans partager vos secrets.

Ne recopiez jamais une clé API ou un mot de passe dans une conversation. Les secrets se
configurent dans l’administration ou dans l’environnement prévu à cet effet.
