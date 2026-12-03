//! Catalog evidence and admission rules for replacing an existing public ENUM.

use galaris_database::{PgConnection, PgDatabaseError, Row, Settings, query, query_scalar};

pub(crate) struct EnumColumn {
    pub(crate) table: String,
    pub(crate) name: String,
    pub(crate) has_default: bool,
    pub(crate) default_value: Option<String>,
}

pub(crate) struct Grant {
    pub(crate) role: Option<String>,
    pub(crate) option: bool,
}

pub(crate) struct Replacement {
    pub(crate) columns: Vec<EnumColumn>,
    pub(crate) owner: String,
    pub(crate) grants: Vec<Grant>,
    pub(crate) comment: Option<String>,
}

#[track_caller]
pub(crate) fn diagnostic(db: &Settings, stage: &str, error: &galaris_database::Error) -> String {
    let cause = db.diagnostic(error);
    let location = std::panic::Location::caller();
    match error.as_database_error().and_then(|error| error.try_downcast_ref::<PgDatabaseError>()) {
        Some(postgres) => format!("{stage} at {location}: SQLSTATE {}: {cause}", postgres.code()),
        None => format!("{stage} at {location}: {cause}"),
    }
}

pub(crate) async fn safe_labels(
    conn: &mut PgConnection,
    db: &Settings,
    name: &str,
) -> Result<Vec<String>, String> {
    let info = query(
        "SELECT current_user::text AS actor, pg_get_userbyid(t.typowner)::text AS owner,
                pg_has_role(current_user, t.typowner, 'USAGE') AS can_alter,
                ARRAY(SELECT e.enumlabel::text FROM pg_enum e
                      WHERE e.enumtypid = t.oid ORDER BY e.enumsortorder) AS labels
         FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace
         WHERE n.nspname = 'public' AND t.typtype = 'e' AND t.typname = $1::text",
    )
    .bind(name)
    .fetch_optional(conn)
    .await
    .map_err(|error| diagnostic(db, "read ENUM ownership and labels", &error))?
    .ok_or_else(|| format!("Enum ownership preflight failed: public.{name} disappeared after inspection"))?;
    if !info.get::<bool, _>("can_alter") {
        let actor: String = info.get("actor");
        let owner: String = info.get("owner");
        return Err(format!(
            "Enum ownership preflight failed: role {actor:?} cannot alter enum public.{name} owned by {owner:?}. +             ALTER TYPE requires ownership, including inherited owner privileges or a superuser. +             Granting USAGE on the type alone is insufficient."
        ));
    }
    Ok(info.get("labels"))
}

pub(crate) async fn inspect_replacement(
    conn: &mut PgConnection,
    db: &Settings,
    name: &str,
    injective: bool,
) -> Result<Replacement, String> {
    let info = query(
        "SELECT t.oid::bigint AS oid, t.typarray::bigint AS array_oid,
                pg_get_userbyid(t.typowner)::text AS owner,
                (has_schema_privilege(current_user, n.oid, 'CREATE') AND
                 has_schema_privilege(current_user, n.oid, 'USAGE')) AS can_create,
                pg_has_role(current_user, t.typowner, 'SET') AS can_restore_owner,
                (has_schema_privilege(t.typowner, n.oid, 'CREATE') OR
                 EXISTS (SELECT 1 FROM pg_roles WHERE rolname=current_user AND rolsuper)) AS owner_can_create,
                obj_description(t.oid, 'pg_type') AS comment
         FROM pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace
         WHERE n.nspname='public' AND t.typname=$1::text AND t.typtype='e'",
    )
    .bind(name)
    .fetch_optional(&mut *conn)
    .await
    .map_err(|error| diagnostic(db, "read ENUM replacement authority", &error))?
    .ok_or_else(|| format!("Enum public.{name} changed since inspection; recompute the upgrade plan"))?;
    let owner: String = info.get("owner");
    if !["can_create", "can_restore_owner", "owner_can_create"].into_iter()
        .all(|column| info.get::<bool, _>(column))
    {
        return Err(format!(
            "Enum public.{name} replacement requires CREATE on public and the ability to +             restore owner {owner:?} (SET ROLE and owner schema CREATE)."
        ));
    }
    let oid: i64 = info.get("oid");
    let array_oid: i64 = info.get("array_oid");

    // The automatic array type is allowed, but none of its consumers are.
    // Reject unsupported ownership graphs before any domain action can commit.
    let blocked: Vec<String> = query_scalar(
        "SELECT pg_describe_object(d.classid,d.objid,d.objsubid)
         FROM pg_depend d
         LEFT JOIN pg_class c ON d.classid='pg_class'::regclass AND c.oid=d.objid
         LEFT JOIN pg_namespace n ON n.oid=c.relnamespace
         LEFT JOIN pg_attribute a ON a.attrelid=c.oid AND a.attnum=d.objsubid
         LEFT JOIN pg_attrdef ad ON d.classid='pg_attrdef'::regclass AND ad.oid=d.objid
         LEFT JOIN pg_attribute da ON da.attrelid=ad.adrelid AND da.attnum=ad.adnum
         LEFT JOIN pg_class dc ON dc.oid=ad.adrelid
         LEFT JOIN pg_namespace dn ON dn.oid=dc.relnamespace
         WHERE d.refclassid='pg_type'::regclass AND d.refobjid IN ($1::bigint::oid,$2::bigint::oid)
         AND NOT (d.classid='pg_type'::regclass AND d.objid=$2::bigint::oid)
         AND NOT COALESCE((c.relkind='r' AND n.nspname='public' AND a.atttypid=$1::bigint::oid
                           AND a.attnum>0 AND NOT a.attisdropped) OR
                          (dc.relkind='r' AND dn.nspname='public' AND da.atttypid=$1::bigint::oid
                           AND da.attgenerated=''), false)
         ORDER BY 1",
    )
    .bind(oid)
    .bind(array_oid)
    .fetch_all(&mut *conn)
    .await
    .map_err(|error| diagnostic(db, "check ENUM type dependencies", &error))?;
    if !blocked.is_empty() {
        return Err(format!("Enum public.{name} has unsupported dependency: {}", blocked.join("; ")));
    }

    // Recognize an exact constant without evaluating arbitrary user-defined defaults.
    let rows = query(
        "SELECT c.relname::text AS table_name, a.attname::text AS column_name,
                pg_has_role(current_user,c.relowner,'USAGE') AS can_alter,
                pg_get_userbyid(c.relowner)::text AS owner, a.attgenerated::text <> '' AS generated,
                EXISTS (SELECT 1 FROM pg_inherits i WHERE i.inhrelid=c.oid OR i.inhparent=c.oid) AS inherited,
                ad.oid IS NOT NULL AS has_default, pg_get_expr(ad.adbin,ad.adrelid) AS expression,
                'NULL::' || format_type(a.atttypid,NULL) AS null_expression,
                (SELECT e.enumlabel::text FROM pg_enum e WHERE e.enumtypid=a.atttypid AND
                 (pg_get_expr(ad.adbin,ad.adrelid)=quote_literal(e.enumlabel)||'::'||format_type(a.atttypid,NULL) OR
                  (current_setting('standard_conforming_strings')='on' AND
                   pg_get_expr(ad.adbin,ad.adrelid)=chr(39)||replace(e.enumlabel,chr(39),chr(39)||chr(39))||chr(39)||
                   '::'||format_type(a.atttypid,NULL)))) AS default_value
         FROM pg_attribute a JOIN pg_class c ON c.oid=a.attrelid
         JOIN pg_namespace n ON n.oid=c.relnamespace
         LEFT JOIN pg_attrdef ad ON ad.adrelid=a.attrelid AND ad.adnum=a.attnum
         WHERE a.atttypid=$1::bigint::oid AND a.attnum>0 AND NOT a.attisdropped
           AND c.relkind='r' AND n.nspname='public'
         ORDER BY c.relname,a.attnum",
    )
    .bind(oid)
    .fetch_all(&mut *conn)
    .await
    .map_err(|error| diagnostic(db, "read ENUM columns and defaults", &error))?;
    let mut columns = Vec::new();
    for row in rows {
        let table: String = row.get("table_name");
        let column: String = row.get("column_name");
        let key = format!("public.{table}.{column}");
        if !row.get::<bool, _>("can_alter") {
            let owner: String = row.get("owner");
            return Err(format!("Enum public.{name}: cannot alter {key}, owned by {owner:?}"));
        }
        if row.get::<bool, _>("inherited") || row.get::<bool, _>("generated") {
            return Err(format!("Enum public.{name}: unsupported inherited/generated dependency {key}"));
        }
        let has_default = row.get("has_default");
        let default_value: Option<String> = row.get("default_value");
        if has_default && default_value.is_none()
            && row.get::<Option<String>, _>("expression") != row.get::<Option<String>, _>("null_expression")
        {
            return Err(format!(
                "Enum public.{name}: unsupported default dependency on {key}; use a constant enum default"
            ));
        }
        columns.push(EnumColumn { table, name: column, has_default, default_value });
    }

    // Views, generated columns and non-injective mappings of unique keys must
    // be rejected even when they do not depend directly on the enum type.
    let blocked: Vec<String> = query_scalar(
        "SELECT DISTINCT pg_describe_object(d.classid,d.objid,d.objsubid)
         FROM pg_attribute a JOIN pg_depend d ON d.refclassid='pg_class'::regclass
           AND d.refobjid=a.attrelid AND d.refobjsubid=a.attnum
         LEFT JOIN pg_index ix ON d.classid='pg_class'::regclass AND ix.indexrelid=d.objid
         LEFT JOIN pg_constraint co ON d.classid='pg_constraint'::regclass AND co.oid=d.objid
         LEFT JOIN pg_attrdef ad ON d.classid='pg_attrdef'::regclass AND ad.oid=d.objid
         WHERE a.atttypid=$1::bigint::oid AND a.attnum>0 AND NOT a.attisdropped
         AND NOT COALESCE((ix.indexrelid IS NOT NULL AND ix.indexprs IS NULL AND ix.indpred IS NULL
                           AND (NOT ix.indisunique OR $2)) OR
                          (co.contype IN ('p','u') AND $2) OR
                          (ad.adrelid=a.attrelid AND ad.adnum=a.attnum AND a.attgenerated=''),false)
         ORDER BY 1",
    )
    .bind(oid)
    .bind(injective)
    .fetch_all(&mut *conn)
    .await
    .map_err(|error| diagnostic(db, "check ENUM column dependencies", &error))?;
    if !blocked.is_empty() {
        return Err(format!("Enum public.{name} has unsupported column dependency: {}", blocked.join("; ")));
    }

    let mut grants = Vec::new();
    for row in query(
        "SELECT CASE WHEN acl.grantee=0 THEN NULL ELSE pg_get_userbyid(acl.grantee)::text END AS role,
                acl.is_grantable, acl.grantor=t.typowner AS owner_grant
         FROM pg_type t, LATERAL aclexplode(COALESCE(t.typacl,acldefault('T',t.typowner))) acl
         WHERE t.oid=$1::bigint::oid",
    )
    .bind(oid)
    .fetch_all(conn)
    .await
    .map_err(|error| diagnostic(db, "read ENUM grants", &error))?
    {
        if !row.get::<bool, _>("owner_grant") {
            return Err(format!(
                "Enum public.{name} has delegated grants; consolidate grants under its owner before replacement"
            ));
        }
        grants.push(Grant { role: row.get("role"), option: row.get("is_grantable") });
    }
    Ok(Replacement { columns, owner, grants, comment: info.get("comment") })
}
