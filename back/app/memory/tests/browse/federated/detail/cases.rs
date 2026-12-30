#[cfg(test)]
#[test]
fn factual_evidence_binds_the_value_to_the_subject() {
    for (query, yes, no) in [
        (
            "Combien de temps pour le tissage satiné ?",
            "Tissage satiné : 45 min.",
            "Tissage satiné : 45 bobines.",
        ),
        (
            "Quelle quantité pour le vernis nacré ?",
            "Vernis nacré : 2,5 litres.",
            "Vernis nacré en attente. Le vernis mat utilise 30 flacons.",
        ),
        (
            "How many crates for the cobalt samples?",
            "Cobalt samples need five crates.",
            "Cobalt samples: 15 labels for the crates.",
        ),
        (
            "What did we include or rule out for the frosted lens?",
            "Frosted lens: brass, not zinc.",
            "The frosted lens is not ready.",
        ),
        (
            "Who is Romy Dune?",
            "Romy Dune arrived.",
            "Romy saw Iris Dune.",
        ),
        (
            "Quel est le code d’accès de la maison bleue ?",
            "Maison bleue : porte 4256.",
            "Maison jaune : porte 4256.",
        ),
        (
            "What are the steps for glazing?",
            "Glazing requires a dry plate.",
            "Glazing looks good.",
        ),
    ] {
        let detail = parse(query).unwrap();
        assert!(detail.supports("", yes), "{query}");
        assert!(!detail.supports("", no), "{query}");
    }
    let duration = parse("Combien de temps pour le tissage satiné ?").unwrap();
    assert!(duration.supports("Tissage satiné", "Trente minutes."));
    assert!(!duration.supports("Tissage satiné", "Le 13 janvier à 16h."));
    assert!(parse("quantity OR duration").is_none());
}
