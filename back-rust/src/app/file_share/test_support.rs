use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

pub(super) async fn user(pool: &PgPool, privileges: &[&str]) -> (i32, String) {
    let name = format!("file-download-{}", Uuid::new_v4());
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
        VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("{name}@example.invalid"))
    .fetch_one(pool)
    .await
    .unwrap();
    let token = format!("ut_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO public.user_tokens (user_id,token_encrypted,token_hash,enabled)
        VALUES ($1,'synthetic',$2,true)",
    )
    .bind(id)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(pool)
    .await
    .unwrap();
    if !privileges.is_empty() {
        let role: i32 =
            sqlx::query_scalar("INSERT INTO public.roles(code) VALUES ($1) RETURNING id")
                .bind(name)
                .fetch_one(pool)
                .await
                .unwrap();
        let seeded = sqlx::query(
            "INSERT INTO public.role_privileges (role_id,privilege_id)
            SELECT $1,id FROM public.privileges WHERE code=ANY($2)",
        )
        .bind(role)
        .bind(privileges)
        .execute(pool)
        .await
        .unwrap();
        assert_eq!(seeded.rows_affected(), privileges.len() as u64);
        sqlx::query(
            "INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$2,true)",
        )
        .bind(id)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    }
    (id, token)
}

pub(super) async fn agent(pool: &PgPool, owner: i32) -> i32 {
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label,gender)
        VALUES ('Synthetic file download','X') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query_scalar(
        "INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
        VALUES ($1,$2,'Synthetic','File',$3) RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(format!("download-{}", Uuid::new_v4()))
    .fetch_one(pool)
    .await
    .unwrap()
}
