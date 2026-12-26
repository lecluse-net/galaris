<p align="right"><strong>Français</strong> · <a href="../../en/dev/memory-text-storage.md">English</a></p>

# Contenus textuels en base de données

Les textes natifs sont conservés directement dans les tables qui possèdent leur état
et leurs révisions. Contenu, métadonnées et historique sont enregistrés dans une même
transaction PostgreSQL ; les nouvelles écritures textuelles ne créent pas de fichier.

| Table et colonne | Contenu |
|---|---|
| `memory_items.content` | Souvenir privé courant |
| `documents.content` | Contenu courant d’un document Texte ou Données |
| `memory_revisions.content` | Historique des souvenirs privés |
| `document_revisions.content` | Historique documentaire |
| `documents.summary_content` | Résumé partagé courant |
| `goals.description` | Description HTML courante d’un objectif, sans historique de texte |

Les résumés et mots-clés documentaires sont courants, sans historique propre.
Restaurer le contenu d'un document conserve ces métadonnées. Les anciennes versions
de résumés sont archivées avant le retrait de leur table, avec vérification d'empreinte
et conservation des références de fichiers. Voir les [contrats Données](datasets.md)
pour la migration des anciens Datasets et leur stockage commun avec les Textes.

Les colonnes sont de type `TEXT`, sans normalisation des retours à la ligne. `NULL`
reste possible pour les ressources binaires ou fournies par un provider externe.
Les listes de métadonnées et les pages d’historique excluent les contenus complets.
URI, droits et conflits de modification conservent leurs règles actuelles.

Les contacts font exception : `memory_items.content` et leurs
`memory_revisions.content` restent `NULL`. Chaque lecture reconstruit le JSON depuis
les métadonnées et identités canoniques du carnet privé, même lorsqu’une ancienne
révision Memory est demandée. Les index de recherche restent des projections ; ils
ne servent pas de contenu à la lecture. Le reconciler DbAdmin `app.memory.live_contacts`
retire les anciennes copies sans modifier les identités ni les souvenirs liés.

## Mise à jour des anciennes installations

Sauvegardez la base complète et les volumes ensemble avant la mise à jour.
La synchronisation supprime le schéma `galaris_migration`, y compris les
copies historiques des textes. Les contenus actifs et les révisions restent
dans leurs tables métier. Les fichiers sources de `/data/memory` restent sur
disque. Les opérations d’oubli consultent les références actives pour
protéger les fichiers partagés.

Voir les [contenus riches](../user/rich-content.md) et la
[décision 0188](../../../_bmad-output/decisions/0188-inline-memory-and-document-text.md).
