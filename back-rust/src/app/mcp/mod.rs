use crate::modules::Module;

pub(crate) mod documentation;
mod models;
mod principal;
mod privileges;
mod tools;
mod transport;

#[cfg(test)]
mod tests;

pub(crate) use transport::routes;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.mcp")
};
