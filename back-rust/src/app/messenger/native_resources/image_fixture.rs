use std::{fs, path::Path};

use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::app::messenger::native_input::{self, TextInput};

pub(crate) const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGNgAAIAAAUAAen63NgAAAAASUVORK5CYII=";

pub(crate) async fn publish_image(
    pool: &PgPool,
    root: &Path,
    room: Uuid,
    user: i32,
    connection: i32,
) -> String {
    let image = Uuid::new_v4();
    let hex = image.simple().to_string();
    let key = format!("{}/{}/{image}", &hex[..2], &hex[2..4]);
    let bytes = STANDARD.decode(PNG).unwrap();
    let mut db = pool.begin().await.unwrap();
    let target = native_input::lock_target(&mut db, room, user)
        .await
        .unwrap()
        .unwrap();
    let old = native_input::insert(
        &mut db,
        &target,
        &TextInput {
            client_id: Uuid::new_v4(),
            text: "Synthetic published image",
            format: None,
            expected_deep: None,
            reply: None,
            language: "en",
            resource_uris: &[],
            displayed_repository: None,
        },
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let locator: String =
        sqlx::query_scalar("SELECT external_id FROM public.messenger_rooms WHERE id=$1")
            .bind(room)
            .fetch_one(&mut *db)
            .await
            .unwrap();
    let uri = format!("chat://{locator}/{image}");
    sqlx::query("INSERT INTO public.file_stores (id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING")
        .execute(&mut *db).await.unwrap();
    let store: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(&mut *db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.messenger_files (id,connection_id,name,mime_type,kind) VALUES($1,$2,'synthetic.png','image/png','image')")
        .bind(image).bind(connection).execute(&mut *db).await.unwrap();
    sqlx::query("INSERT INTO public.messenger_message_files VALUES ($1,0,$2)")
        .bind(old)
        .bind(image)
        .execute(&mut *db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.files (id,name,media_type,size_bytes,sha256,backend,storage_key)
                 VALUES($1,'synthetic.png','image/png',$2,$3,'disk',$4)",
    )
    .bind(image)
    .bind(bytes.len() as i64)
    .bind(format!("{:x}", Sha256::digest(&bytes)))
    .bind(&key)
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.file_aliases(id,uri,file_id) VALUES(gen_random_uuid(),$1,$2)")
        .bind(&uri)
        .bind(image)
        .execute(&mut *db)
        .await
        .unwrap();
    let file = root.join(key);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(root.join(".store-uuid"), store.to_string()).unwrap();
    fs::write(file, bytes).unwrap();
    db.commit().await.unwrap();
    uri
}
