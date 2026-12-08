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
indiquer `PILOT_BACK_IMAGE` (runtime Rust) et `PILOT_FRONT_IMAGE` (frontal construit
avec `VITE_BACK_MODE=rust`) avant de lancer `start`. Les IDs des images et les
identifiants du pilote sont ensuite conservés dans `pilot-rust/.local/`, ignoré par
Git. Pour remplacer seulement l’image backend du pilote, exécuter
`PILOT_BACK_IMAGE=<image-locale> bash pilot-rust/pilot.sh start`.
