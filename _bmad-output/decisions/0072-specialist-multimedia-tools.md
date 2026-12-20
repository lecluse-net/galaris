# 0072 — Outils multimédias spécialisés et générations persistantes

Statut : accepté — 2026-09-06

## Décision

Le service intégré de `app.multimedia` analyse les sons avec `audio_listen` et les vidéos avec
`video_read`. Il produit des sons avec `sound_generate` et de la musique avec `music_generate`.
La vidéo est une modalité d’entrée. La voix, la transcription, les images et le texte conservent
leurs usages et services existants.

Le profil effectif fournit les quatre ressources. Une ressource doit avoir la bonne capacité,
un fournisseur actif, une clé et un adaptateur compatible. Le catalogue MCP est filtré à
chaque interrogation ; l'exécution revérifie les droits et la configuration. Les anciennes
ressources de chat avec entrée audio/vidéo restent compatibles avec la compréhension.

Les bridges implémentent les contrats publics du domaine LLM. OpenRouter couvre l’analyse
et la génération musicale avec Lyria. ElevenLabs fournit Eleven Music et les effets sonores.
SunoAPI.org est un intermédiaire distinct de Suno Platform.
Les ressources peuvent être des modèles ou des services : `sound:V5` distingue le service
de bruitages SunoAPI de son moteur musical `V5`, comme les voix ElevenLabs sont distinctes
de leur moteur de synthèse. Aucun endpoint officiel Suno n'est supposé.

La création de sons et de musique appartient à `app.multimedia`.
`MediaGeneration` fige le modèle, le fournisseur,
l'opération et la destination. Une clé d'invocation explicite déduplique les retries ; deux
commandes identiques sans cette clé produisent deux générations. Une réclamation persistante
et atomique précède toute soumission facturable : une réponse perdue ne provoque pas de resoumission.

Les tools MCP Multimedia lancent ces opérations et `multimedia_get_run` expose leur suivi.
Un worker du domaine porte les autorisations différées et les leases.

Le callback SunoAPI accuse réception avec un secret propre au run. Il ne consomme ni le statut
ni les URL reçus : le polling authentifié fait autorité. Les refus explicites et les résultats
inconnus restent distincts. Un fournisseur dont le modèle ou la connexion a changé ne peut pas
être remplacé silencieusement pour un run existant.

Les sorties transitent par des reçus privés PostgreSQL, bornés à quatre fichiers de 100 Mo.
Ces octets ne constituent pas un nouveau stockage adressable par les agents. Ils sont effacés
après création du fichier dans sa destination canonique via `app.file_share`. La génération devient
`success` après réception des URI finales. Une interruption pendant une création distante laisse
un état `unknown` à vérifier, sans création répétée aveuglément. Les reçus suivent la rétention
de la génération par clé étrangère avec suppression en cascade.

Les analyses matérialisent temporairement les URI, avec une limite de 32 Mo et 20 minutes.
FFprobe vérifie le type de piste et la durée ; les données binaires et URL temporaires ne sont
pas ajoutées aux traces LLM. Les coûts absents des réponses sont indiqués comme inconnus dans
les résultats, sans tarif inventé.

`audio_listen` remplace `audio_read` sans alias MCP. DbAdmin transfère les politiques globales
et par connexion vers le nouveau nom, sans reconduire les accords individuels en attente ou émis
pour l’ancien nom. L’écoute convertit la première piste en MP3 à 96 kbit/s et préserve la stéréo.
`audio_transcribe` reste la fonction dédiée aux paroles et conserve sa normalisation mono.

## Mise à jour des installations existantes

DbAdmin archive les anciens réglages de sortie vidéo, retire des profils les références
aux modèles dédiés à cette sortie et conserve les modèles mixtes pour leurs autres usages.
Le worker clôt localement les anciennes demandes en attente sans soumettre
de requête, interroger le fournisseur ni publier de fichier. Il conserve les résultats déjà
acquis et signale une issue inconnue pour les appels en cours. Les autorisations différées
restent liées à la demande signée d’origine.

## Validation et limites

Les tests couvrent le catalogue MCP dynamique, les refus après reconfiguration, l'activation
préservée, les reprises, la livraison, les identités d'invocation et les contrats fournisseurs
avec transports simulés. L'accès commercial et les générations facturées nécessitent les clés
de l'installation. Les annulations distantes ne sont pas annoncées tant que leur confirmation
n'est pas implémentée. La création de personas, les références multimodales de génération,
les remixes et les plans de composition ElevenLabs restent des extensions distinctes.
