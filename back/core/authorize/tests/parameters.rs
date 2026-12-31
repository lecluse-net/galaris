use super::*;
use crate::core::{crypto::Encryption, params::{AUTH_SECRET_KEY, definitions::catalogue}};

const MASTER_KEY: &str = "synthetic legacy master passphrase 01";
const ENGLISH_PROMPT: &str = "ai.topic-continuity-system-prompt";

#[test]
fn embedded_parameter_contract_has_a_unique_policy_and_usable_defaults() {
    let rows = catalogue();
    assert!(rows.windows(2).all(|pair| pair[0].name < pair[1].name));
    for parameter in rows {
        assert!(
            parameter
                .normalize(parameter.default.clone(), false)
                .is_ok(),
            "invalid default for {}",
            parameter.name
        );
    }
    for key in ["ai.planner-system-prompt", "ai.work-objective-system-prompt"] {
        let prompt = find_parameter(key).unwrap();
        let default = prompt.prompt_default().unwrap();
        assert!(!default.trim().is_empty());
        assert_eq!(prompt.display_value(None).as_deref(), Some(default));
        assert_eq!(prompt.normalize(Some(default.into()), false).unwrap(), None);
        let custom = Some("Synthetic custom instructions".to_owned());
        assert_eq!(prompt.normalize(custom.clone(), false).unwrap(), custom);
    }
    let work = find_parameter("WORK_ROOT_RESERVE_TOKENS").unwrap();
    assert_eq!(
        work.privileges(),
        Some(["WORK_CONFIG_ACCESS", "WORK_CONFIG_EDIT"])
    );
    assert_eq!(
        work.normalize(None, false).unwrap().as_deref(),
        Some("30000")
    );
    assert!(work.normalize(Some("0".into()), false).is_err());
    assert!(find_parameter("TASK_ROOT_RESERVE_TOKENS").is_none());
    let private = find_parameter(AUTH_SECRET_KEY).unwrap();
    assert!(private.secret);
    assert!(private.privileges().is_none());
    let default = find_parameter(ENGLISH_PROMPT)
        .unwrap()
        .prompt_default()
        .unwrap();
    assert!(default.contains("weak, revisable evidence"));
    assert_eq!(
        find_parameter(ENGLISH_PROMPT)
            .unwrap()
            .normalize(Some(default.into()), false)
            .unwrap(),
        None
    );
}

#[test]
fn managed_secret_read_preserves_plaintext_legacy_and_rejects_an_unverified_envelope() {
    let encryption = Encryption::from_master_key(Some(MASTER_KEY), false).unwrap();
    let other =
        Encryption::from_master_key(Some("different synthetic master passphrase"), false).unwrap();
    let legacy = "synthetic plaintext smtp credential";
    assert_eq!(reveal_managed_secret(&encryption, legacy).unwrap(), legacy);
    assert_eq!(
        reveal_managed_secret(&encryption, &encryption.encrypt(legacy)).unwrap(),
        legacy
    );
    assert!(reveal_managed_secret(&encryption, &other.encrypt(legacy)).is_err());
}
