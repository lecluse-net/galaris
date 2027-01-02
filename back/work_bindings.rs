//! Bind Work recovery to the domains that own the original records.
crate::app::work::providers::connect!(
    crate::app::work::providers,
    crate::app::document::work_files::data
);
crate::app::work::providers::native_input::connect!(
    crate::app::work::providers::native_input,
    crate::app::messenger::native_input
);

#[cfg(test)]
mod fixture {
    pub(crate) async fn create_receipt(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        agent: i32,
        work: uuid::Uuid,
        operation: uuid::Uuid,
        args: serde_json::Value,
    ) -> serde_json::Value {
        let (receipt, _) = crate::app::document::work_files::data::create(
            tx, agent, work, operation, args,
        ).await.expect("create document for the file link repair test");
        receipt
    }
}

#[cfg(test)]
crate::app::work::file_links::tests::fixture::connect!(
    crate::app::work::file_links::tests::fixture,
    crate::work_bindings::fixture
);
