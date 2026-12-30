use super::*;
#[test]
fn roles_and_aliases_require_the_right_subject() {
    for (query, title, body, expected) in [
        (
            "What is Romy Dune's role?",
            "",
            "Romy Dune is an archivist.",
            true,
        ),
        (
            "Quel est le rôle de Romy Dune ?",
            "Romy Dune",
            "Fonction : accessoiriste.",
            true,
        ),
        (
            "Quel est le rôle de Romy Dune ?",
            "",
            "Si Romy Dune dirige la projection, préviens-nous.",
            false,
        ),
        (
            "Quel est le rôle de Alix ?",
            "",
            "Alix Doran a confirmé la visite et Lise Noro dirige la billetterie.",
            false,
        ),
        (
            "What is the alias of Romy Dune?",
            "Romy Dune",
            "Nickname: Iris",
            true,
        ),
        (
            "What is the alias of Romy Dune?",
            "",
            "Romy Dune says Lise Oran goes by Iris.",
            false,
        ),
        (
            "What is the codename of the Quartz project?",
            "",
            "Le projet Quartz, surnommé « Iris », démarre mardi.",
            true,
        ),
        (
            "What is the codename of the Quartz project?",
            "",
            "In the Quartz project, Romy Dune goes by Iris.",
            false,
        ),
        (
            "What was the nickname of Ocre Studio's old project?",
            "",
            "Le surnom de l'ancien projet de Ocre Studio était Vesper.",
            true,
        ),
        (
            "What was the nickname of Ocre Studio's old project?",
            "",
            "The nickname of Ocre Studio's new project is Vesper.",
            false,
        ),
    ] {
        assert_eq!(
            parse(query).unwrap().supports(title, body),
            expected,
            "{query} {body}"
        );
    }
    for query in [
        "How do I change the alias of Romy Dune?",
        "What is Romy Dune's role or nickname?",
        "What is role-based authorization in Quartz?",
    ] {
        assert!(parse(query).is_none());
    }
}

#[test]
fn contacts_need_an_explicit_assignment_to_the_whole_topic() {
    for query in [
        "Who should we speak with about project Amber Lake?",
        "Amber Lake, je dois en parler à qui ?",
        "Qui est notre contact pour le projet Amber Lake ?",
    ] {
        let contact = parse(query).unwrap();
        for (title, body, expected) in [
            (
                "",
                "For project Amber Lake, our point of contact is Mira Selin.",
                true,
            ),
            (
                "",
                "Mira Selin est la référente du projet Amber Lake.",
                true,
            ),
            ("Amber Lake", "Contact: Mira Selin", true),
            ("Amber Lake", "Contact: TBD", false),
            ("", "Mira Selin is the contact for Amber Lake North.", false),
            ("", "Is Mira Selin the contact for Amber Lake?", false),
            (
                "",
                "If Mira Selin is our contact for Amber Lake, ask for a date.",
                false,
            ),
        ] {
            assert_eq!(contact.supports(title, body), expected, "{query} {body}");
        }
    }
}
