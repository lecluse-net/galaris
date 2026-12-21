# Images d’exécution du 21 décembre 2026

Les identifiants courts ci-dessous désignent les images locales contrôlées
sur Linux amd64. Les rapports Trivy complets conservent leur SHA-256 dans
`Metadata.ImageID`. Les constructions ont eu lieu sur des instantanés distincts
du checkout en cours de modification. Ce relevé ne qualifie aucune livraison.

| Image | ID Docker | Paquets système | HIGH et CRITICAL brutes | Actives après OpenVEX |
|---|---|---:|---:|---:|
| Serveur Rust | `0193ae0c6669` | 430 | 0 | 0 |
| Nginx | `e61a4c85ce6f` | 71 | 0 | 0 |
| Code | `c6fa81d1755b` | 145 | 0 | 0 |
| Navigateur | `65808b174f03` | 360 | 0 | 0 |
| SSH | `1eab719af7f3` | 217 | 510 | 0 |

Les inventaires locaux utilisent dpkg ou apk. Le navigateur comptait 502
paquets avant le retrait de Git, du client SSH et des greffons multimédias
inutilisés avec leurs dépendances orphelines. Les 25 tests Node passent dans
l’image réduite. Firefox et WebKit sont absents du système de fichiers final.
Les couches héritées conservent leurs octets.

Le serveur contient libxml2 `2.15.2+dfsg-0.1ubuntu0.3` et LMDB
`0.9.31-1build2`. Code et SSH emploient OpenSSH `1:10.2p1-2ubuntu3.8`.
Aucune exclusion ne porte sur ces paquets. Les tests Code couvrent les
montages, l’éditeur, Git et une forge SSH jetable sans SYS_ADMIN ni NET_ADMIN.
Le serveur SSH de cette forge nécessite SYS_CHROOT.

Les 510 couples CVE et PURL du rapport SSH correspondent exactement aux
[avis OpenVEX](../../security/ssh-kernel-headers.openvex.json) pour
`linux-libc-dev` version `7.0.0-48.48` sur Ubuntu 26.04 amd64.
La preuve recense 1 039 en-têtes et aucun noyau embarqué. Révision au plus
tard le 20 janvier 2027. Le noyau hôte, les autres architectures et les images
externes restent hors de ce périmètre. Refaire le contrôle sur chaque nouvelle
image avec [la procédure de qualification](../../docs/fr/dev/security-validation.md).

## Répétition de la migration hors ligne

Le test de mise à jour a utilisé le serveur Python `9d41762d8`, PostgreSQL 17
externe et l’image Rust `d4ff0f81e365` construite sur l’instantané local du début
de la répétition. Le contrôle des images ci-dessus porte sur le second essai pour le serveur Rust.

La restauration sur une base et des volumes distincts a réussi avec l’ancien
serveur. Le test a vérifié le refus sur site actif et sur base vide, puis
la reprise après contention du verrou DbAdmin et deux interruptions, avant
et après le retrait du serveur Python. Les deux erreurs injectées ont conservé
le code 73 dans le journal. La seconde mise à jour n’a pas modifié le schéma.

Les lectures par la passerelle ont conservé les sessions, documents, révisions,
pièces jointes et restrictions d’accès. Les paramètres chiffrés et les clés
des exécuteurs sont restés utilisables. Le travail terminé est resté terminé.
Le travail en phase EXEC suspendu par son utilisateur a conservé sa phase et
son motif de pause.

La seconde répétition a utilisé Python `0.3.1`, PostgreSQL embarqué et le
serveur Rust `0193ae0c6669`. Elle a refusé une clé différente avant de démarrer
la base. Elle a vérifié la restauration indépendante, les deux interruptions,
le passage de PostgreSQL 17 à 19, la conservation du travail terminé et des
accès ainsi que la deuxième mise à jour.

Ces essais ne démontrent pas la reprise d’une tentative Python en train de
produire un effet externe. Aucun accès à la production.

Deux tests PostgreSQL distincts de [reprise Work](../../back/app/work/legacy_recovery/tests.rs)
ont réussi. Ils vérifient la remise en file des prises en charge signées avant
admission, la concurrence entre deux reprises et la conservation des effets
externes incertains sans répéter une écriture. Ils utilisent des états
synthétiques et ne lancent aucun fournisseur réel.
