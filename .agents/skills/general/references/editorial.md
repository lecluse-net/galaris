# Respecter les formats éditoriaux

Lire `docs/fr/dev/editorial-html.md` pour tout champ éditorial. Documents HTML, contenus Memory,
objectifs Work, description/suivi Goal et personnalité/fiche de poste Agent utilisent des
fragments HTML et leur profil versionné. Les prompts, exemples d'outils et tests doivent porter
ce contrat. Ne pas généraliser la conversion aux titres, messages de transport, JSON, code,
fichiers Markdown ou `SKILL.md`. Pour les agents connectés, maintenir aussi
`back/assets/system_skills/galaris/SKILL.md`.

`app.document` possède les documents Texte (HTML) et Données (JSON), leurs métadonnées,
droits, classements et révisions communs. Les sous-modules `app.document.text` et
`app.document.data` fournissent le comportement de contenu ; `app.dataset` est un relais
de compatibilité. `data://` reste l'URI des Données, avec le même UUID documentaire.
Le JSON UTF-8 reste libre et ne devient jamais du HTML. Le codec typé partagé avec Process
reste public ; les définitions et données de run Process ne deviennent pas des documents.
La migration DbAdmin conserve les sources historiques et ne rejoue pas les droits révoqués.
Voir `docs/fr/dev/datasets.md` et la décision 0252.

Les documents HTML acceptent directement formulaires, CSS et JavaScript. La barre d'outils
et l'édition normales restent présentes. Les documents n'ont pas de vue Source ; celle-ci
reste réservée aux champs `rich-text` hors documents. Ne pas ajouter
de mode lecture/édition, de manifeste à rédiger ou d'assistant de formulaire. Lire
`docs/fr/dev/document-apps.md` pour l'isolation interne, le pont Dataset et les lecteurs inertes.
L'accès applicatif aux Datasets exige un accord personnel côté serveur pour la révision
courante, distinct des ACL et du HTML généré. L'icône et la modale de permissions ont été retirées ;
ne pas orienter le lecteur vers cette interface. Le SDK et MCP ne peuvent pas accorder cet accès.
Les quotas d'écriture serveur sont partagés entre applications.

Les documents et leurs résumés partagés appartiennent à `app.document`. Ils existent sans
souvenir Memory. Les souvenirs personnels sont privés par agent, sans grants ; le graphe
natif ne conserve que des références facultatives soumises aux droits de leur source.

Lorsqu'un résultat appelle un contenu rédigé durable à conserver, réviser ou partager,
les documents Galaris en sont le support canonique. Une Work ne nécessite pas à elle seule
un document ; les échanges restent dans la conversation et l'état dans la ressource métier.
Privilégier le document pertinent existant :
une URI `document://` stable, enrichie au fil du travail, plutôt que des fichiers Markdown
ou HTML concurrents. Galaris, Chat, Documents, Memory, Partage de fichiers, Agenda, Contact et Travaux sont des services système
obligatoires dont les connexions restent actives. Leurs fonctions ont les mêmes modes
Actif/Bloqué/Sur demande et héritage global/local que les autres Services ; seules leurs
définitions sont protégées. Les ACL des ressources et les restrictions de contexte restent
applicables après tout accord. Le contrat complet est dans
la section « Documents comme pivot de l'information » de `docs/fr/dev/editorial-html.md`.
