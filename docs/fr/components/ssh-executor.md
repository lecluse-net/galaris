<p align="right"><strong>Français</strong> · <a href="../../en/components/ssh-executor.md">English</a></p>

# Exécuteur SSH embarqué

Ce service fournit un environnement Linux persistant aux agents utilisant le harnais
interne ou Claude Agent embarqué.
Il n'expose aucun port sur l'hôte : le backend y accède via le réseau Docker privé pour SSH/SFTP
et via un socket Unix privé pour les seules opérations de management autorisées.

Le volume applicatif unique `galaris_data` est monté dans `/data` par le backend et cet exécuteur.
Les données de la Console embarquée sont regroupées sans montage supplémentaire :

- `/data/ssh-executor/home` conserve les homes et les dépôts Git des agents ;
- `/data/ssh-executor/state` conserve le registre des UID, les clés hôte et les clés publiques ;
- `/data/ssh-executor/run` porte le socket privé partagé avec le backend.

Le montage `/data` de ce service est déclaré avec celui du backend dans `compose.override.yaml`.
La Console locale est activée par défaut. Pour utiliser uniquement des serveurs SSH
externes, réglez `SSH_EXECUTOR_ENABLED=false` dans `.env` en suivant le
[guide d’installation](../admin/installation.md). Les données locales sont conservées.

Quand le service est activé, Galaris tente de créer un compte à la création d’un agent
compatible. Vous pouvez également activer sa Console locale dans **Connexions**.
Son identifiant correspond exactement à `Agent.code`. Un code incompatible avec le
système est refusé sans transformation.
Les mots de passe SSH sont désactivés et les clés publiques, contrôlées par root, restent hors du
home. La clé privée correspondante demeure chiffrée dans Galaris.

Commandes usuelles :

```sh
bash bin/maintenance.sh status-executor
make log SERVICE=ssh-executor
docker compose exec ssh-executor bash
make restart-service SERVICE=ssh-executor
bash bin/maintenance.sh backup-executor
```

Pour utiliser une autre machine, il suffit de créer ou modifier la connexion `console` de l'agent
avec ses paramètres SSH, SFTP et sa clé hôte épinglée. Aucun composant du driver ne change.
Le mode est détecté automatiquement : une cible reste en mode standard tant qu'un
`galaris-exec --version` fonctionnel n'est pas trouvé. Après un test SSH réussi,
l'interface peut installer ou mettre à jour le helper versionné dans
`~/.galaris/bin/galaris-exec`, sans droit root, puis vérifier la capacité de reprise
`operation_recovery_available`. Le bouton reste disponible pour un helper v1, même en mode
enhanced. La détection préfère un helper v2 disponible à une installation utilisateur v1.
La cible externe doit fournir `/bin/bash` et Python 3.11 ou ultérieur ; le helper conserve
cette compatibilité indépendamment de la version Python du backend.

Les commandes courtes utilisent `console_exec`. Séparer les modifications des suites de tests
ou compilations longues, lancées par `console_start` et suivies avec `console_poll` sur le même
identifiant. À la reprise, un reçu `running` confirme le lancement de `console_start`, mais ne
termine pas un `console_exec` interrompu. Une issue inconnue reste bloquée ; la mise à jour du
helper ne peut pas recréer les reçus absents des anciennes opérations.

Les agents Rig Core et Claude Agent embarqué peuvent recevoir une Console par défaut.
Quand la Console signale la perte d’un reçu, la tentative s’arrête avant une nouvelle inférence.
Pour reprendre un travail embarquée après la perte d’un reçu, Galaris relit l’opération par son
identifiant sur la connexion et le compte SSH d’origine. Galaris revérifie la connexion et les
droits après la lecture. Le reçu confirmé figure dans le détail du travail et le modèle le reçoit
avant son prochain appel. Une nouvelle proposition de la même commande dans le même répertoire
ne déclenche pas une seconde exécution quand elle change seulement l’outil ou son délai d’attente.
Une connexion modifiée, une fonction désactivée ou un reçu indisponible bloque la reprise.
