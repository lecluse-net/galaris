use super::contact_reference;

#[test]
fn direct_lookup_excludes_an_address_book_and_unrelated_numbers() {
    for query in ["mon numéro de dossier", "mon numéro d’ordre", "my address book", "my number of slots"] {
        assert_eq!(contact_reference(query), (false, false), "{query}");
    }
    assert_eq!(contact_reference("Donne-moi mon numéro de téléphone et celui de Luc"), (true, false));
    assert_eq!(contact_reference("Connais-tu mes coordonnées ?"), (true, true));
    assert_eq!(contact_reference("What is my personal email?"), (true, true));
}
