use super::*;

#[test]
fn global_suspension_precedes_specific_override_and_category() {
    assert!(enabled(false, false, Some(false), Some(true)));
    assert!(!enabled(true, true, Some(true), Some(true)));
    assert!(!enabled(false, true, Some(false), None));
    assert!(enabled(false, false, Some(true), None));
    assert!(enabled(false, true, None, None));
    assert!(!enabled(false, false, None, None));
}
