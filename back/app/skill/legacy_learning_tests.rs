use std::{fs, os::unix::fs::MetadataExt};

use super::{KEY, register};
use galaris_database::{PgConnection, Settings, query_scalar, raw_sql};
use galaris_dbadmin::native_action::{Catalogue, run_command};
use serde_json::{Value, json};

const DATABASE: &str = "dbadmin_skill_learning_probe";
const SEED: &str = "
    INSERT INTO public.users (id,email,hashed_password,is_active)
      VALUES(81,'synthetic-skill-editor@example.invalid','not-a-password-hash',true);
    INSERT INTO public.titles (id,label,gender) VALUES(82,'Synthetic learning owner','N');
    INSERT INTO public.agents (id,user_id,title_id,first_name,last_name,code)
      VALUES(83,81,82,'Synthetic','Learning','synthetic-learning');
    CREATE TABLE public.learned_skills (
      id uuid PRIMARY KEY, agent_id integer NOT NULL REFERENCES public.agents(id),
      code varchar(100) NOT NULL, label varchar(255) NOT NULL, markdown text NOT NULL,
      revision integer NOT NULL DEFAULT 2, positive_weight double precision NOT NULL DEFAULT 3,
      negative_weight double precision NOT NULL DEFAULT 0, evidence_count integer NOT NULL DEFAULT 3,
      score double precision NOT NULL DEFAULT 0.8, suspended boolean NOT NULL DEFAULT false,
      last_evidence_at timestamptz, created_at timestamptz NOT NULL DEFAULT now(),
      created_by integer, updated_at timestamptz, updated_by integer, deleted_at timestamptz, deleted_by integer
    );
    CREATE TABLE public.learned_skill_evidences (
      id uuid PRIMARY KEY, learned_skill_id uuid NOT NULL REFERENCES public.learned_skills(id),
      source_ref varchar(300) NOT NULL, source_fingerprint varchar(64) NOT NULL,
      operation varchar(20) NOT NULL, polarity varchar(10) NOT NULL,
      weight double precision NOT NULL, confidence double precision NOT NULL,
      evidence_refs jsonb NOT NULL, rationale text NOT NULL, instruction_digest varchar(64) NOT NULL,
      created_at timestamptz NOT NULL DEFAULT now()
    );
    INSERT INTO public.learned_skills(id,agent_id,code,label,markdown,suspended,last_evidence_at,created_by)
      SELECT lpad(to_hex(n),32,'0')::uuid,83,'fixture-'||n,'Historical synthetic instructions',
             format(E'---\nname: fixture-%s\ndescription: Synthetic metadata.\n---\nOriginal instructions.\n',n),
             n=1,'2024-01-03T08:30:00Z',81
      FROM generate_series(1,513) n;
    UPDATE public.learned_skills SET markdown=replace(markdown,'---' || chr(10) || 'Original',
      'flags: !!set {example: null, archived: null, prior-name: null}' || chr(10) || '---' || chr(10) || 'Original')
      WHERE code='fixture-1';
    UPDATE public.learned_skills SET markdown='Synthetic malformed final row' WHERE code='fixture-513';
    INSERT INTO public.skills (owner_agent_id,creator_agent_id,code,label)
      VALUES(83,83,'fixture-1','Synthetic administrator package');
    INSERT INTO public.learned_skill_evidences(
       id,learned_skill_id,source_ref,source_fingerprint,operation,polarity,weight,confidence,
       evidence_refs,rationale,instruction_digest)
      VALUES('00000000-0000-0000-0001-000000000001','00000000-0000-0000-0000-000000000001',
             'galaris://task/synthetic','synthetic-proof','CREATE','positive',1.75,0.875,
             '[\"tool:0:synthetic\"]','Synthetic archived evidence',repeat('a',64));
    CREATE FUNCTION public.reject_synthetic_skill_evidence() RETURNS trigger LANGUAGE plpgsql
      AS $$ BEGIN RAISE SQLSTATE 'P7827' USING MESSAGE='synthetic confidential witness'; END; $$;
    CREATE TRIGGER reject_synthetic_skill_evidence BEFORE INSERT ON public.skill_learning_evidences
      FOR EACH ROW EXECUTE FUNCTION public.reject_synthetic_skill_evidence()";

fn action(catalogue: &Catalogue, database: &Value, initial: bool) -> Value {
    let delta = if initial { json!({"removed_tables":["learned_skills","learned_skill_evidences"]}) } else { json!({}) };
    let request = json!({"database":database,"key":KEY,"phase":"after_expand","delta":delta});
    let mut output = Vec::new();
    run_command(catalogue, &mut format!("{request}\n").as_bytes(), &mut output).unwrap();
    serde_json::from_slice(&output).unwrap()
}

async fn flag(conn: &mut PgConnection, sql: &str) -> bool {
    query_scalar(sql).fetch_one(conn).await.unwrap()
}

#[test]
#[ignore = "requires an empty dbadmin_skill_learning_probe database, private Skill root and real Atlas"]
fn real_atlas_skill_learning_resumes_a_large_archive_without_replacing_files() {
    let password = std::env::var("GALARIS_DBADMIN_PROBE_PASSWORD").expect("isolated probe password");
    let root = super::skills_root().unwrap();
    assert!(!root.exists(), "Use a fresh private Skill root");
    let frame = json!({
        "database":{"host":"127.0.0.1","port":5432,"database":DATABASE,"user":"testuser","password":password,
            "statement_timeout_ms":60000,"lock_timeout_ms":10000},
        "lock_timeout_ms":10000,"command_timeout_ms":60000,
    });
    let settings = Settings::new("127.0.0.1".into(), 5432, DATABASE.into(), "testuser".into(), password, 60_000, 10_000);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut conn = runtime.block_on(settings.connect_for_write("galaris-skill-learning-probe")).unwrap();
    assert!(runtime.block_on(flag(&mut conn,
        "SELECT NOT EXISTS(SELECT 1 FROM pg_catalog.pg_tables WHERE schemaname='public')")));
    let mut schema = Vec::new();
    galaris_dbadmin::fresh_schema::run(&mut format!("{frame}\n").as_bytes(), &mut schema).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&schema).unwrap(), json!({"schema":"initialized"}));
    runtime.block_on(raw_sql(SEED).execute(&mut conn)).unwrap();
    let mut catalogue = Catalogue::default();
    register(&mut catalogue).unwrap();

    let malformed = action(&catalogue, &frame["database"], true);
    assert_eq!(malformed["status"], "failed", "{malformed}");
    assert!(malformed["message"].as_str().unwrap().contains("Historical personal Skill source"));
    assert!(!root.exists(), "A malformed last row must prevent the first publication");
    runtime.block_on(raw_sql(r"UPDATE public.learned_skills
        SET markdown=E'---\nname: fixture-513\ndescription: Synthetic metadata.\n---\nFinal instructions.\n'
        WHERE code='fixture-513'").execute(&mut conn)).unwrap();

    let rolled_back = action(&catalogue, &frame["database"], false);
    assert_eq!(rolled_back["status"], "failed", "{rolled_back}");
    assert!(rolled_back["message"].as_str().unwrap().contains("SQLSTATE P7827"), "{rolled_back}");
    assert!(!rolled_back.to_string().contains("synthetic confidential witness"));
    let still_safe = "SELECT (SELECT count(*)=513 FROM public.learned_skills)
        AND (SELECT count(*)=1 FROM public.learned_skill_evidences)
        AND (SELECT count(*)=1 AND bool_and(learning_key IS NULL) FROM public.skills)
        AND (SELECT count(*)=0 FROM public.skill_learning_evidences)";
    assert!(runtime.block_on(flag(&mut conn, still_safe)));
    let target = root.join(".personal/83/fixture-1-00000000000000000000000000000001/SKILL.md");
    let published = fs::read_to_string(&target).unwrap();
    // Simulate an earlier Python SafeDumper iteration order for this set.
    let archive = published.replace(
        "  archived: null\n  example: null\n  prior-name: null",
        "  prior-name: null\n  example: null\n  archived: null");
    assert_ne!(archive, published);
    fs::write(&target, &archive).unwrap();
    let inode = fs::metadata(&target).unwrap().ino();
    runtime.block_on(raw_sql("DROP TRIGGER reject_synthetic_skill_evidence ON public.skill_learning_evidences")
        .execute(&mut conn)).unwrap();
    let resumed = action(&catalogue, &frame["database"], false);
    assert_eq!(resumed["status"], "applied", "{resumed}");
    assert!(runtime.block_on(flag(&mut conn,
        "SELECT (SELECT count(*)=513 AND bool_and(s.owner_agent_id=83 AND s.creator_agent_id=83
                   AND s.revision=2 AND s.learning_score=0.8 AND s.learning_evidence_count=3
                   AND s.learning_last_evidence_at='2024-01-03T08:30:00Z'
                   AND s.created_by=81 AND a.agent_id=83 AND a.active=(s.learning_origin_code<>'fixture-1'))
                 FROM public.skills s JOIN public.agent_skills a ON a.skill_id=s.id WHERE s.learning_key IS NOT NULL)
            AND (SELECT count(*)=1 AND bool_and(s.learning_origin_code='fixture-1'
                    AND e.source_fingerprint='synthetic-proof' AND e.weight=1.75 AND e.confidence=0.875
                    AND e.evidence_refs='[\"tool:0:synthetic\"]'::jsonb AND e.instruction_digest=repeat('a',64))
                 FROM public.skill_learning_evidences e JOIN public.skills s ON s.id=e.skill_id)")));
    let last = root.join(".personal/83/fixture-513/SKILL.md");
    assert!(fs::read_to_string(&last).unwrap().contains("Final instructions."));
    let witness = "SELECT md5(string_agg(xmin::text,',' ORDER BY id)) FROM public.skills";
    let snapshot: String = runtime.block_on(query_scalar(witness).fetch_one(&mut conn)).unwrap();
    let replayed = action(&catalogue, &frame["database"], false);
    assert_eq!(replayed["status"], "skipped", "{replayed}");
    assert_eq!(runtime.block_on(query_scalar::<_, String>(witness).fetch_one(&mut conn)).unwrap(), snapshot);
    assert_eq!(fs::read_to_string(&target).unwrap(), archive);
    assert_eq!(fs::metadata(target).unwrap().ino(), inode);
}
