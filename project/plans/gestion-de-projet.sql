-- Gestion de projet • brouillon de discussion PostgreSQL 17
-- Plan associé : gestion-de-projet.md
-- Ce fichier ne constitue pas une migration DbAdmin. Le ROLLBACK final permet
-- une répétition sur une base jetable contenant les tables Galaris référencées.
-- Les règles transactionnelles signalées en commentaires restent à implémenter.

BEGIN;

-- 1. Nomenclatures communes ---------------------------------------------------

-- Initialisation et traduction de toutes les nomenclatures (états, trackers,
-- catégories et futures listes). Les données de base stockent dans label une
-- clé fournie dans chaque langue du frontend. Pour les couples code/label
-- livrés, traduire la clé si disponible. Sinon afficher label tel quel, y
-- compris pour tout libellé personnalisé ou renommé. Aucun champ i18n dédié.
-- Exemple : task_status.in_progress donne « En cours » en français.
-- L'identité est indépendante du libellé et de l'ordre des colonnes du Kanban.
-- Les codes sont stables. Un état archivé reste lisible sur les anciennes fiches.
-- La façade vérifiera la plage de progression à chaque changement de fiche.
CREATE TABLE project_task_status (
    id              integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    code            varchar(60) NOT NULL UNIQUE CHECK (btrim(code) <> ''),
    label           varchar(150) NOT NULL CHECK (btrim(label) <> ''),
    description     text,
    position        integer NOT NULL,
    is_default      boolean NOT NULL DEFAULT false,
    min_progress    smallint NOT NULL CHECK (min_progress BETWEEN 0 AND 100),
    max_progress    smallint NOT NULL CHECK (max_progress BETWEEN min_progress AND 100),
    archived_at     timestamptz,
    CHECK (NOT is_default OR (archived_at IS NULL AND min_progress = 0))
);

CREATE UNIQUE INDEX uq_project_task_status_default ON project_task_status (is_default)
    WHERE is_default;

INSERT INTO project_task_status (code, label, position, is_default, min_progress, max_progress)
VALUES
    ('NEW',         'task_status.new',         10, true,    0,   0),
    ('IN_PROGRESS', 'task_status.in_progress', 20, false,   0,  99),
    ('DONE',        'task_status.done',        30, false, 100, 100),
    ('CLOSED',      'task_status.closed',      40, false, 100, 100);

CREATE TABLE project_trackers (
    id              integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    code            varchar(60) NOT NULL UNIQUE CHECK (btrim(code) <> ''),
    label           varchar(150) NOT NULL CHECK (btrim(label) <> ''),
    description     text,
    position        integer NOT NULL,
    is_default      boolean NOT NULL DEFAULT false,
    archived_at     timestamptz,
    CHECK (NOT is_default OR archived_at IS NULL)
);

CREATE UNIQUE INDEX uq_project_trackers_default ON project_trackers (is_default)
    WHERE is_default;

-- Exemples de départ. Le service maintient un état et un tracker par défaut.
INSERT INTO project_trackers (code, label, position, is_default)
VALUES
    ('task',    'task_tracker.task',    10, true),
    ('support', 'task_tracker.support', 20, false),
    ('bug',     'task_tracker.bug',     30, false),
    ('feature', 'task_tracker.feature', 40, false);

CREATE TABLE project_categories (
    id              integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    code            varchar(60) NOT NULL UNIQUE CHECK (btrim(code) <> ''),
    label           varchar(150) NOT NULL CHECK (btrim(label) <> ''),
    description     text,
    position        integer NOT NULL,
    archived_at     timestamptz
);

-- 2. Projets, préférence individuelle et arborescence ------------------------

-- Cible après reprise des anciennes configurations de partage des tâches.
-- Pendant la reprise, accepter les deux types jusqu'au contrôle des droits.
ALTER TABLE share_configs DROP CONSTRAINT ck_share_configs_kind;
ALTER TABLE share_configs ADD CONSTRAINT ck_share_configs_kind
    CHECK (resource_kind IN ('document', 'dataset', 'process', 'project'));

-- Une icône commune au projet, choisie avec le sélecteur des documents.
-- NULL affiche l'icône par défaut. Le texte est la référence de l'icône.
-- Le propriétaire gère le partage. Il est indépendant des assignés des tâches.
CREATE TABLE projects (
    id              serial PRIMARY KEY,
    label           varchar(150) NOT NULL CHECK (btrim(label) <> ''),
    icon            text CHECK (btrim(icon) <> ''),
    description     text NOT NULL DEFAULT '',
    owner_user_id   integer REFERENCES users(id),
    owner_agent_id  integer REFERENCES agents(id),
    share_id        uuid NOT NULL UNIQUE,
    share_kind      varchar(30) NOT NULL DEFAULT 'project' CHECK (share_kind = 'project'),
    created_at      timestamptz NOT NULL DEFAULT now(),
    created_by      integer REFERENCES users(id),
    updated_at      timestamptz,
    updated_by      integer REFERENCES users(id),
    deleted_at      timestamptz,
    deleted_by      integer REFERENCES users(id),
    CHECK (num_nonnulls(owner_user_id, owner_agent_id) = 1),
    FOREIGN KEY (share_id, share_kind) REFERENCES share_configs(id, resource_kind)
);

CREATE INDEX ix_projects_user ON projects (owner_user_id) WHERE deleted_at IS NULL;
CREATE INDEX ix_projects_agent ON projects (owner_agent_id) WHERE deleted_at IS NULL;

-- Une seule sélection par utilisateur, commune à Liste, Kanban et Gantt.
-- L'absence de ligne indique qu'aucun choix n'a encore été mémorisé.
-- Vérifier le droit de lecture à l'écriture et à la restauration. Ignorer
-- une préférence devenue inaccessible, y compris après suppression logique.
CREATE TABLE user_project_preferences (
    user_id             integer PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    current_project_id  integer NOT NULL REFERENCES projects(id) ON DELETE CASCADE
);
CREATE INDEX ix_user_project_preferences_project ON user_project_preferences (current_project_id);

CREATE TYPE project_task_priority AS ENUM ('LOW', 'NORMAL', 'HIGH');

-- Une tâche appartient à un seul projet. Le parent peut relever d'un autre
-- projet. Ni l'assignation ni le lien parent/enfant ne confèrent de droits.
-- Le projet par défaut d'une sous-tâche est celui du parent, modifiable.
-- L'identifiant sert aussi de numéro de tâche et reste stable après déplacement.
-- Exemple : tâche #4517, /project/4517, galaris://project_task/4517.
CREATE TABLE project_tasks (
    id              serial PRIMARY KEY,
    project_id      integer NOT NULL REFERENCES projects(id),
    parent_id       integer REFERENCES project_tasks(id),
    title           varchar(400) NOT NULL CHECK (btrim(title) <> ''),
    description     text NOT NULL DEFAULT '',
    tracker_id      integer NOT NULL REFERENCES project_trackers(id),
    category_id     integer REFERENCES project_categories(id),
    owner_user_id   integer REFERENCES users(id),
    owner_agent_id  integer REFERENCES agents(id),
    status_id       integer NOT NULL REFERENCES project_task_status(id),
    priority        project_task_priority NOT NULL DEFAULT 'NORMAL',
    progress        smallint NOT NULL DEFAULT 0 CHECK (progress BETWEEN 0 AND 100),
    start_date      date,
    due_date        date,
    completed_at    timestamptz,
    closed_at       timestamptz,
    archived_at     timestamptz,
    lock_version    integer NOT NULL DEFAULT 1 CHECK (lock_version > 0),
    created_at      timestamptz NOT NULL DEFAULT now(),
    created_by      integer REFERENCES users(id),
    updated_at      timestamptz,
    updated_by      integer REFERENCES users(id),
    deleted_at      timestamptz,
    deleted_by      integer REFERENCES users(id),
    CHECK (num_nonnulls(owner_user_id, owner_agent_id) = 1),
    CHECK (parent_id <> id),
    CHECK (start_date <= due_date),
    CHECK (completed_at IS NULL OR progress = 100),
    CHECK (closed_at IS NULL OR (completed_at IS NOT NULL AND completed_at <= closed_at))
);

-- Option à discuter, non activée dans le brouillon :
-- ALTER TABLE project_tasks ADD COLUMN estimated_minutes integer CHECK (estimated_minutes >= 0);

-- Contrôler les cycles et les dépendances même entre projets. Changer de
-- parent ne change pas le projet. Un transfert de projet exige les droits
-- d'écriture sur les deux projets et ne déplace pas les descendants.
-- Les parents suivent les enfants directs actifs pour l'état et toutes les
-- feuilles actives pour la moyenne. Le dernier retrait préserve l'état acquis.
CREATE INDEX ix_project_tasks_parent ON project_tasks (parent_id);
CREATE INDEX ix_project_tasks_project_parent ON project_tasks (project_id, parent_id, id);
CREATE INDEX ix_project_tasks_user ON project_tasks (owner_user_id, status_id, due_date)
    WHERE deleted_at IS NULL AND archived_at IS NULL;
CREATE INDEX ix_project_tasks_agent ON project_tasks (owner_agent_id, status_id, due_date)
    WHERE deleted_at IS NULL AND archived_at IS NULL;

-- 3. Journal et versions des propriétés de la fiche --------------------------

-- Journal en ajout seul. Une modification de fiche enregistre sa lock_version
-- et ses propriétés après modification. Une saisie de temps laisse les deux
-- champs version et snapshot à NULL.
-- Seule project_tasks.description conserve le texte courant. La façade
-- signale une modification dans changes avec {"description_changed": true}
-- sans conserver le HTML, même sous forme de différence.
-- La cause d'une transition peut être une action sur une sous-tâche.
-- Une transition automatique conserve l'acteur à l'origine de l'opération.
CREATE TABLE project_task_events (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    task_id         integer NOT NULL REFERENCES project_tasks(id),
    version         integer CHECK (version > 0),
    snapshot        jsonb CHECK (jsonb_typeof(snapshot) = 'object'),
    event_type      varchar(60) NOT NULL CHECK (btrim(event_type) <> ''),
    actor_user_id   integer REFERENCES users(id),
    actor_agent_id  integer REFERENCES agents(id),
    cause_event_id  uuid REFERENCES project_task_events(id),
    changes         jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(changes) = 'object'),
    occurred_at     timestamptz NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (task_id, version),
    CHECK ((version IS NULL) = (snapshot IS NULL)),
    CHECK (NOT (snapshot @? '$.**.description')),
    CHECK (NOT (changes @? '$.**.description')),
    CHECK (NOT (changes ? 'description_changed') OR changes @> '{"description_changed": true}'),
    CHECK (num_nonnulls(actor_user_id, actor_agent_id) = 1),
    CHECK (cause_event_id <> id)
);

CREATE INDEX ix_project_task_events_history ON project_task_events (task_id, occurred_at, id);

-- 4. Discussion et références File Share -------------------------------------

CREATE TABLE project_task_comments (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    task_id         integer NOT NULL REFERENCES project_tasks(id),
    content         text NOT NULL,
    author_user_id  integer REFERENCES users(id),
    author_agent_id integer REFERENCES agents(id),
    created_at      timestamptz NOT NULL DEFAULT now(),
    created_by      integer REFERENCES users(id),
    updated_at      timestamptz,
    updated_by      integer REFERENCES users(id),
    deleted_at      timestamptz,
    deleted_by      integer REFERENCES users(id),
    CHECK (num_nonnulls(author_user_id, author_agent_id) = 1),
    UNIQUE (task_id, id)
);

-- Sans commentaire, la pièce appartient à la description. Le service source
-- conserve l'autorité sur l'accès à chaque URI, y compris dans les révisions.
CREATE TABLE project_task_attachments (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    task_id         integer NOT NULL REFERENCES project_tasks(id),
    comment_id      uuid,
    resource_uri    text NOT NULL CHECK (btrim(resource_uri) <> ''),
    created_at      timestamptz NOT NULL DEFAULT now(),
    created_by      integer REFERENCES users(id),
    updated_at      timestamptz,
    updated_by      integer REFERENCES users(id),
    deleted_at      timestamptz,
    deleted_by      integer REFERENCES users(id),
    FOREIGN KEY (task_id, comment_id) REFERENCES project_task_comments(task_id, id)
);

CREATE INDEX ix_project_task_attachments_target ON project_task_attachments (task_id, comment_id);

-- 5. Temps déclaré -----------------------------------------------------------

CREATE TABLE project_time_entries (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    task_id         integer NOT NULL REFERENCES project_tasks(id),
    author_user_id  integer REFERENCES users(id),
    author_agent_id integer REFERENCES agents(id),
    spent_on        date NOT NULL,
    duration_minutes integer NOT NULL CHECK (duration_minutes > 0),
    comment         text,
    created_at      timestamptz NOT NULL DEFAULT now(),
    created_by      integer REFERENCES users(id),
    updated_at      timestamptz,
    updated_by      integer REFERENCES users(id),
    deleted_at      timestamptz,
    deleted_by      integer REFERENCES users(id),
    CHECK (num_nonnulls(author_user_id, author_agent_id) = 1)
);

CREATE INDEX ix_project_time_entries_task ON project_time_entries (task_id, spent_on);

-- 6. Relations ---------------------------------------------------------------

-- Les choix inverses permutent les extrémités avant insertion. Pour RELATED,
-- la plus petite clé vient en premier. Vérifier les cycles de précédence et
-- les liens ancêtre-descendant dans la transaction d'ajout ou de déplacement.
CREATE TYPE project_task_relation_type AS ENUM
    ('RELATED', 'DUPLICATES', 'BLOCKS', 'PRECEDES', 'COPIED_TO');

CREATE TABLE project_task_relations (
    id                  uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    source_task_id      integer NOT NULL REFERENCES project_tasks(id),
    target_task_id      integer NOT NULL REFERENCES project_tasks(id),
    relation_type       project_task_relation_type NOT NULL,
    created_at          timestamptz NOT NULL DEFAULT now(),
    created_by          integer REFERENCES users(id),
    updated_at          timestamptz,
    updated_by          integer REFERENCES users(id),
    deleted_at          timestamptz,
    deleted_by          integer REFERENCES users(id),
    created_by_agent_id integer REFERENCES agents(id),
    CHECK (num_nonnulls(created_by, created_by_agent_id) = 1),
    CHECK (source_task_id <> target_task_id),
    CHECK (relation_type <> 'RELATED' OR source_task_id < target_task_id)
);

CREATE UNIQUE INDEX uq_project_task_relations_active
    ON project_task_relations (source_task_id, target_task_id, relation_type)
    WHERE deleted_at IS NULL;

CREATE INDEX ix_project_task_relations_target ON project_task_relations (target_task_id);

-- 7. Sujets et exécutions ----------------------------------------------------

-- Cette association ne conserve que les liens courants. La façade consignera
-- chaque ajout ou retrait dans project_task_events dans la même transaction.
CREATE TABLE project_task_topics (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    task_id         integer NOT NULL REFERENCES project_tasks(id),
    topic_id        uuid NOT NULL REFERENCES topics(id),
    UNIQUE (task_id, topic_id)
);

CREATE INDEX ix_project_task_topics_topic ON project_task_topics (topic_id);

-- L'admission, la délégation et la relance relèvent de Work. Les durées et
-- coûts seront calculés sur les preuves accessibles, sans copie dans la fiche.
ALTER TABLE work ADD COLUMN project_task_id integer REFERENCES project_tasks(id);
CREATE INDEX ix_work_project_task ON work (project_task_id) WHERE project_task_id IS NOT NULL;

ROLLBACK;
