use crate::modules::Module;

mod catalog;

pub(crate) use catalog::{CATALOG, Catalog, model};

pub(crate) const MODULE: Module = Module::new("bridge.models_dev");

pub(crate) mod llm;
