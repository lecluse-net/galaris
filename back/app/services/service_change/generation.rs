use super::*;
use crate::app::services::providers::multimedia::contracts::Request as MediaRequest;
#[cfg(test)]
use crate::app::services::providers::multimedia::contracts::Operation;

impl Request {
    pub(crate) fn generation(&self) -> Result<(MediaRequest, Option<String>), InferenceError> {
        let Op::Generation(operation) = self.op else {
            return Err(DENIED);
        };
        if self.work.is_some() {
            return Err(DENIED);
        }
        media_tools::decode(operation, &self.args).ok_or(INVALID)
    }
}

#[cfg(test)]
#[path = "../tests/service_change/generation/mod.rs"]
mod tests;
