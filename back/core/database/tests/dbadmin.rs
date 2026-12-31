// Compile the same engine inline for the server tests that exercise its internals.
include!("../../dbadmin/mod.rs");

#[cfg(test)]
use crate::{core::settings::Settings, modules::{ACTIVE, database::{catalogue, synchronize_catalogue, synchronize_modules}}};

#[cfg(test)]
#[path = "dbadmin/contraction_tests.rs"]
mod contraction_tests;
#[cfg(test)]
#[path = "dbadmin/model_objects_tests.rs"]
mod model_objects_tests;
#[cfg(test)]
#[path = "dbadmin/row_security_tests.rs"]
mod row_security_tests;
#[cfg(test)]
#[path = "dbadmin/dataset_schedule/mod.rs"]
mod dataset_tests;
#[cfg(test)]
#[path = "dbadmin/dataset_schedule/recovery_tests.rs"]
mod recovery_tests;
#[cfg(test)]
#[path = "dbadmin/reference/mod.rs"]
mod reference_tests;
