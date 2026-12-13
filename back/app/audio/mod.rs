use crate::modules::Module;

pub(crate) mod normalization;
mod privileges;
pub(crate) mod transcription;

pub(crate) const MODULE: Module = Module {
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.audio")
};
