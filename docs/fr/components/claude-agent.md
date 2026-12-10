<p align="right"><strong>Français</strong> · <a href="../../en/components/claude-agent.md">English</a></p>

# Claude Agent Harness

## Claude Agent embarqué

Le backend installe le SDK Python et lance son exécutable local. **Claude Agent** est
le harnais présélectionné dans **Fiche Agent → Général → Harnais** à la création d'un agent.
L'API et l'outil MCP `agent_create` appliquent le même défaut. Vous pouvez sélectionner
Pydantic AI pour les travaux. Les agents existants conservent leur affectation.

Les appels passent par la passerelle locale de Galaris. Le journal LLM permet de retrouver
la tentative de travail. Les outils MCP externes utilisent les connexions du Service et ses
fonctions autorisées pour le travail. Les demandes d’accord se traitent dans l’interface habituelle. Voir le
[flux d’exécution](../architecture/flows/agent-execution.md).

Le SDK reçoit les messages littéralement. Il transmet les commandes et mentions
de fichiers propres à Claude Code comme du texte. L’identifiant reconnu par le CLI
reste interne au transport. La passerelle appelle le modèle admis dans Galaris.

La passerelle traduit les requêtes Anthropic vers Chat Completions et applique les
options de raisonnement et de cache prises en charge par le fournisseur. Elle
conserve les marqueurs de cache texte pour les modèles Claude via OpenRouter et
restitue les compteurs de cache disponibles. Les extensions natives Anthropic,
dont les résumés de raisonnement, dépendent du transport du fournisseur.

### Routage des conversations

Chat en mode standard et la voix par tours utilisent Pydantic AI. `@deep` ouvre une
session directe avec le harnais de l’agent, y compris Claude Agent. La voix audio vers
audio utilise le fournisseur temps réel sélectionné. Les anciens échanges restent
consultables. Un tour standard sans effet enregistré peut repartir avec Pydantic AI.

Si le worker d’un travail Claude disparaît avant le premier effet d’un outil, le scheduler
peut relancer l’exécution en conservant son identité et son budget d’appels. Si le résultat
final est déjà enregistré dans le checkpoint, le worker suivant le récupère sans appel au modèle.
Le réglage du plafond de requêtes s’applique aux nouveaux travaux. Une reprise conserve le
plafond enregistré et compte les appels des tentatives précédentes.

Un travail embarquée interrompue après la création d’un document peut reprendre à partir
du reçu enregistré. Galaris vérifie que l’outil reste autorisé et que l’agent peut
toujours lire le document. La reprise utilise le reçu existant sans répéter la création.
Si le reçu manque ou que ces vérifications échouent, la reprise s’arrête avant un nouvel
appel au modèle. Elle conserve le plafond d’outils admis pour l’exécution et tient compte
des opérations déjà enregistrées.

L’enregistrement d’une demande d’autorisation suspend la boucle avant le prochain
appel au modèle. Si le transcript du SDK est indisponible, Galaris reprend avec
le message d’origine et les reçus enregistrés. Un travail qui atteint le plafond de requêtes
conserve un diagnostic avec les effets enregistrés.

Les fichiers de travail du CLI sont isolés par exécution dans un volume temporaire
de 256 Mio. Le volume disparaît à l’arrêt du conteneur. Si un worker est tué,
son CLI s’arrête et l’exécution suivante retire son répertoire abandonné. Le journal
du backend indique l’exécution, la tentative, la phase, le code de sortie disponible
et des catégories de diagnostic prédéfinies. Le texte brut du CLI reste privé.
Les travaux et les sessions `@deep` partagent `CLAUDE_MAX_PROCESSES` dans chaque conteneur
backend. Le plafond par défaut est de quatre processus. Les exécutions excédentaires
attendent une place avant de charger les pièces jointes, de restaurer le transcript
sur disque et de démarrer le CLI. Un tour annulé dans la file ne matérialise aucune
pièce jointe. La résolution d’une autorisation qui ne requiert plus d’inférence
reste possible sans obtenir une place.

### Mémoire et Console

Avec une Console SSH active, les travaux et Deep restaurent les notes Claude
depuis un instantané chiffré sous `console://.claude/memory/`. Ce stockage
utilise la connexion Console existante de l'agent. Le même demandeur retrouve
les notes dans une nouvelle session. Les notes destinées aux méthodes de
travail ont une portée privée par agent et demandeur ou contact.

La Mémoire Galaris fournit également un rappel des faits pertinents pour les
travaux et les tours Deep. Claude peut rechercher ses souvenirs autorisés et
enregistrer une préférence ou une décision avec `memory_remember`. La Console
peut être indisponible pendant que Claude utilise la Mémoire Galaris.

### Continuité des conversations Deep

Deep lit le `CLAUDE.md` UTF-8 situé à la racine du checkout Console lié, jusqu’à
32 000 octets, via Partage de fichiers. Galaris vérifie les droits sur le checkout
avant de lire le fichier. Les instructions du dépôt restent soumises aux autorisations
de l’agent.

`@steer` suivi d’une consigne demande au SDK d’interrompre le tour actif. La
consigne est traitée au prochain tour de la même session. Une branche ouverte depuis
une réponse terminée démarre une session SDK indépendante au point choisi lorsque la
transcription native est disponible. Les réponses plus anciennes sans transcription
utilisent l’historique des échanges recopiés, limité aux 50 dernières soumissions
terminées avant le point de branchement, point choisi inclus.

### Qualification de l’image backend

Avec `EMBEDDED_HARNESS_LOAD_ROOMS=8`, la même commande lance en parallèle huit travaux
Claude et huit sessions `@deep` avec le fournisseur synthétique. Une session supplémentaire
est interrompue pendant le flux. La sonde vérifie la déconnexion du fournisseur et la
fermeture des processus Claude. Le nombre de travaux et de sessions menées à terme peut
aller de 2 à 24 par groupe. Le rapport mesure l’attente jusqu’au premier appel fournisseur,
l’attente d’une place auprès du CLI et du fournisseur, le pic de processus et leur mémoire
résidente cumulée. Il rapproche les appels avec leurs reçus.

La qualification de livraison exécute systématiquement cinq travaux et cinq sessions Deep,
avec une session supplémentaire interrompue et un plafond de quatre processus.

La sonde tue aussi un worker backend avec `SIGKILL` alors qu’un tour attend encore
le fournisseur et qu’un autre vient d’enregistrer sa réponse dans Messenger.
Un nouveau worker démarre sur la même base PostgreSQL isolée. Il rattache la réponse
existante sans nouvel appel pour ce tour et traite le message suivant. Pour le flux
interrompu, la sonde vérifie la déconnexion du fournisseur, la fermeture du CLI et
la libération de la place lorsque sa réservation expire. En cas d’échec, elle conserve
aussi le journal PostgreSQL de l’instance de test.

Un autre `SIGKILL` tue le worker après la création d’un document par `file_create`,
avant que Claude reçoive le résultat de l’outil. Le scheduler reprend le travail
après l’expiration de son bail. La sonde vérifie que la nouvelle tentative retrouve
le document d’origine, restitue son reçu et termine le travail sans doublon.

## Transition depuis un ancien conteneur Claude

L’ancien harnais Claude conteneurisé est retiré. Voir le [comportement à la mise à niveau](../admin/README.md).
