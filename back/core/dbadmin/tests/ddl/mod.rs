use super::check_definition;

#[test]
fn canonical_checks_keep_executable_array_syntax() {
    let original = "CHECK ((code::text = ANY ((ARRAY['first'::character varying, 'second'::character varying])::text[])))";
    let round_trip = "CHECK ((code::text = ANY (ARRAY[('first'::character varying)::text, ('second'::character varying)::text])))";
    assert_eq!(check_definition(original), round_trip);
    assert_eq!(check_definition(round_trip), round_trip);
}

#[test]
fn array_like_text_inside_literals_and_identifiers_is_unchanged() {
    for definition in [
        "CHECK (name = ' ANY ((ARRAY[''first''::character varying])::text[])')",
        "CHECK (name = $value$ ANY ((ARRAY['first'::character varying])::text[])$value$)",
        "CHECK (\" ANY ((ARRAY['first'::character varying])::text[])\" IS NOT NULL)",
    ] {
        assert_eq!(check_definition(definition), definition);
    }
}
