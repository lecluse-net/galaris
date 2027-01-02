pub(super) use super::phone::{country, normalize};

use super::keys::{KeyError, PhoneValidator};

pub(super) struct NativePhone;

impl PhoneValidator for NativePhone {
    fn possible_international_phone(
        &self,
        value: &str,
        region: Option<&str>,
    ) -> Result<String, KeyError> {
        normalize(value, region).ok_or(KeyError::Invalid)
    }
}
