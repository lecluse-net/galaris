// Bind service capabilities without registering providers at runtime.
macro_rules! connect_service {
    ($($path:ident)::+) => {
        crate::app::services::providers::$($path)::+::connect!(
            crate::app::services::providers::$($path)::+,
            crate::app::$($path)::+
        );
    };
}

#[cfg(test)]
connect_service!(calendar);
connect_service!(calendar::connection);
connect_service!(calendar::mcp::change);
connect_service!(calendar::tools);
#[cfg(test)]
connect_service!(code::checkout);
#[cfg(test)]
connect_service!(conversation::approval_wait);
#[cfg(test)]
connect_service!(conversation::inference);
connect_service!(document::file_change);
connect_service!(document::mcp_share);
connect_service!(document::tools);
connect_service!(file_share);
connect_service!(file_share::creation);
connect_service!(file_share::tools);
connect_service!(goal::access);
connect_service!(goal::mcp);
connect_service!(goal::mcp::review);
connect_service!(image::generation);
connect_service!(image::generation::delegated);
connect_service!(image::native);
#[cfg(target_os = "linux")]
connect_service!(image::pdf);
#[cfg(target_os = "linux")]
connect_service!(image::pdf::approval);
connect_service!(image::tools);
connect_service!(lab::mcp::change);
connect_service!(lab::mcp::change::generation);
connect_service!(lab::tools);
connect_service!(mcp);
connect_service!(mcp::arguments);
connect_service!(mcp::native);
#[cfg(target_os = "linux")]
connect_service!(mcp::native::audio_message);
connect_service!(mcp::system);
connect_service!(messenger);
connect_service!(messenger::choices);
connect_service!(messenger::mail::approval);
connect_service!(messenger::mail_tools);
connect_service!(messenger::native_input);
connect_service!(messenger::questions);
connect_service!(messenger::service_deleted);
connect_service!(multimedia);
connect_service!(multimedia::contracts);
connect_service!(multimedia::provider);
connect_service!(multimedia::tools);
connect_service!(skill::tools);
connect_service!(skill::change);
connect_service!(skill::change::files);
connect_service!(topic::change);

#[cfg(target_os = "linux")]
mod approved_pdf {
    use crate::app::image::pdf::{Authority, Context, Error, Receipt, Request};
    use crate::app::services::team_directory::approval::dispatch::pdf::Approved;
    use sqlx::{Postgres, Transaction};

    impl Authority for Approved<'_> {
        async fn revalidate(
            &self,
            db: &mut Transaction<'_, Postgres>,
            _: Context<'_>,
            _: Request<'_>,
        ) -> Result<bool, sqlx::Error> {
            self.recheck_authority(db).await
        }

        async fn record(
            &self,
            db: &mut Transaction<'_, Postgres>,
            receipt: &Receipt,
        ) -> Result<(), Error> {
            self.record_receipt(db, receipt).await
        }
    }
}
