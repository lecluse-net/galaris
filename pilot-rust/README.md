# Premier parcours Rust dans dbadmin-rust2

Ouvrir [Galaris Rust](http://localhost:8489/user/login) et utiliser le compte
`pilote@example.invalid`. Depuis `dbadmin-rust2`, afficher son mot de passe
généré localement avec `bash pilot-rust/pilot.sh credentials`.

- **Tableau de bord** pour ouvrir une session et consulter les données du pilote.
- **Chat** pour écrire à « Assistant pilote », dans « Conversation de démonstration ».
  Rig exécute le parcours avec un fournisseur local qui renvoie une réponse fixe.
  Aucune inférence distante ni clé de fournisseur ne sont nécessaires.
- **Documents** pour créer un document Texte privé à la racine, le modifier et le
  rouvrir, modifier son résumé, créer et renommer un dossier, et consulter les
  informations de partage et de pièces jointes. La recette Chromium se connecte aussi avec un compte
  lecteur distinct et vérifie le refus d’accès à ce document.
- **Contacts** pour ajouter un correspondant à l’agent, modifier son nom et
  retrouver sa fiche après rechargement. Le compte sans privilège Contact
  ne peut pas ouvrir la fiche.

Le backend est Rust et DbAdmin prépare PostgreSQL sans Atlas. Tout appartient au
projet Docker `galaris-rust-pilot` de cet artefact. Le port est publié uniquement
sur la boucle locale. Le pilote ne lit ni la base ni les fichiers de `dev`.
Il ne qualifie pas la parité complète ni les autres formats de document.

```bash
bash pilot-rust/pilot.sh start       # (Re)démarre le pilote sans effacer ses données
bash pilot-rust/pilot.sh check       # Rejoue la recette Chromium avec des données synthétiques
bash pilot-rust/pilot.sh status
bash pilot-rust/pilot.sh stop        # Conserve le volume PostgreSQL du pilote
```

Le premier démarrage utilise les images locales de qualification. On peut
indiquer `PILOT_BACK_IMAGE` (runtime Rust) et `PILOT_FRONT_IMAGE` (frontal)
avant de lancer `start`. Les IDs des images et les
identifiants du pilote sont ensuite conservés dans `pilot-rust/.local/`, ignoré par
Git. Pour remplacer seulement l’image backend du pilote, exécuter
`PILOT_BACK_IMAGE=<image-locale> bash pilot-rust/pilot.sh start`.

## Coexistence Python/Rust — pilote isolé

`compose.coexist.yaml` est autonome : l’utiliser avec un nom de projet unique,
une nouvelle base PostgreSQL embarquée et un fichier d’environnement dédié. Ne
pas le superposer au Compose normal ni lui fournir les accès d’une instance
existante. PostgreSQL et les deux API ne publient aucun port ; seul Nginx est
exposé sur la boucle locale.

| Périmètre | Backend dans ce pilote |
| --- | --- |
| `GET /api/dashboard` (avec ou sans query string) | Rust, unique route d’`app.dashboard`, activée dans `routes/dashboard.conf` |
| `GET /api/onboarding/overview` (avec ou sans query string) | Rust, unique route de `app.onboarding`, activée dans `routes/onboarding.conf` |
| Les routes HTTP de lecture, de traitement et de purge sous `/api/incidents` | Rust, filtre activé dans `routes/incidents.conf` |
| `GET /api/n8n/settings` et `POST /api/n8n/test` | Rust, filtre activé dans `routes/n8n.conf` |
| `GET /api/health`, `GET /api/health/live`, `GET /api/health/ready` | Rust, filtre activé dans `routes/health.conf` |
| Autres méthodes, chemins voisins, authentification, WebSockets, téléversements, autres modules | Python |
| Workers métier | Python uniquement |
| Schéma et données de référence | DbAdmin Rust, `dbadmin synchronize --python-coexist` |

Utiliser des images locales identifiées (`COEXIST_RUST_IMAGE`,
`COEXIST_PYTHON_IMAGE`, `COEXIST_FRONT_IMAGE`), un port libre (`COEXIST_PORT`) et
un mot de passe PostgreSQL dédié (`COEXIST_DB_PASSWORD`). Les trois services de
backend doivent utiliser la même clé de chiffrement (`COEXIST_MASTER_KEY`) et
la même base. Sur une copie isolée préexistante, conserver la clé de cette
copie ainsi que les valeurs de signature et Web Push en base. Python continue
à émettre, renouveler et révoquer les sessions. Le catalogue hybride conserve
exactement les colonnes et index fournisseurs requis par Python, sans activer
les API ni les workers Rust de ce domaine.

Le pilote lance directement Uvicorn, y compris avec une ancienne image Python. Compose
attend PostgreSQL, puis le succès de DbAdmin, puis la disponibilité des deux
serveurs HTTP avant de démarrer Nginx. Utiliser un projet et des volumes dédiés :

```bash
docker compose --env-file /chemin/pilote.env -p pilote-hybride \
  -f pilot-rust/compose.coexist.yaml up -d --wait
```

La configuration chargée par Nginx, et non le frontend, décide de l’activation.
Monter une copie du répertoire `routes/` avec `COEXIST_ROUTES_DIR`. En cas de
panne Rust, Nginx ne rejoue pas vers Python. Pour revenir à Python, commenter
toutes les règles du fichier du module concerné. Valider avec
`docker compose … exec frontend nginx -t`, recharger avec
`docker compose … exec frontend nginx -s reload` (mêmes options Compose que
ci-dessus), puis vérifier sur une nouvelle requête avec une session existante.
Seuls les compteurs HTTP du Dashboard basculent. L’authentification et le
transport du widget d’activité en direct conservent leur chemin Python.
Onboarding exige une image `serve-pilot` qui expose
`GET /api/onboarding/overview`. Activer sa règle ne déplace ni la connexion ni
la confirmation personnelle de Welcome, qui restent dans le module Auth.
Le Journal des incidents exige une image qui monte le routeur `app.incident`.
Ses lectures, la revue des motifs et la purge passent par Rust avec leurs
privilèges distincts. La capture par les services Python, la rétention et les
outils MCP conservent leur chemin actuel sur le journal PostgreSQL commun.
Réserver tout essai de purge à un journal entièrement synthétique et jetable.
Le diagnostic n8n lit les réglages partagés et interroge le catalogue distant
en lecture seule. Son délai Rust borne le parcours complet du catalogue paginé,
alors que Python applique le délai à chaque page. La sauvegarde des préférences,
la découverte via Process, l’exécution et les callbacks ne changent pas de backend.
Les sondes publiques de vie ne dépendent que de Rust. La sonde publique de
disponibilité conserve les contrôles Python, ajoute ceux de Rust et renvoie
`503` si l’un des deux backends n’est pas prêt. Une dégradation optionnelle
reste en `200`. Les sondes locales des conteneurs restent indépendantes.
La sonde interne Python est bornée à trois secondes. Rust partage son dernier
résultat pendant une seconde et regroupe les sondes simultanées pour préserver
le quota HTTP Python. Les sondes PostgreSQL et de vie ne sont pas mises en cache.
Ce retour HTTP n’annule aucune évolution de schéma ; ne pas relancer Atlas et
ne pas remplacer le catalogue hybride par le catalogue Rust seul sur la même
base. Avant toute évolution ultérieure, arrêter les backends, sauvegarder et
répéter la convergence sur une copie isolée avant de redémarrer les API.

Cette recette ne remplace ni `make update` ni le Compose standard. Atlas n’est
utilisé que dans les anciennes images des fixtures. Avant production, qualifier
le couple exact d’images, une copie représentative, les services annexes, le
TLS et les cookies `Secure`, ainsi que sauvegarde/restauration. Pour toutes les
routes pilotes, qualifier aussi la limite HTTP par IP et la langue des erreurs
anonymes. Onboarding ne qualifie pas les anciens fournisseurs LLM des plugins signés : Rust
ne compte pas un fournisseur dont la déclaration signée n’est plus effective.
Conserver chaque implémentation Python tant qu’une route, un worker ou un autre
module en dépend.
