use super::*;

#[test]
fn normalizes_paragraphs_and_preserves_text_as_text() {
    for (input, expected) in [
        ("Résumé R&D : 2 < 3", "<p>Résumé R&amp;D : 2 &lt; 3</p>"),
        (
            "<P>Un<BR />Deux</P>\r\n<p>Trois</p>",
            "<p>Un<br>Deux</p><p>Trois</p>",
        ),
        (
            "Avant<p>&quot;Et l&#39;après&quot; &amp; fin</p>",
            "<p>Avant</p><p>\"Et l'après\" &amp; fin</p>",
        ),
        (
            "<p>&amp;lt; ne forme pas une balise</p>",
            "<p>&amp;lt; ne forme pas une balise</p>",
        ),
    ] {
        assert_eq!(editorial_html(input).as_deref(), Some(expected));
        assert_eq!(editorial_html(expected).as_deref(), Some(expected));
    }
}

#[test]
fn refuses_unsupported_editorial_content_without_discarding_it() {
    for input in [
        "<p><br>&nbsp;</p>",
        "<p class=\"synthetic\">Texte</p>",
        "<p><p>Texte</p></p>",
        "<p>Texte",
        "<p>Texte<br onmouseover=\"f()\"></p>",
        "<p><script>Texte</script></p>",
        "Texte &copy;",
        "Texte &lt",
        "Texte &#58;",
    ] {
        assert_eq!(editorial_html(input), None, "{input:?}");
    }
}

#[test]
fn text_references_are_data_and_can_round_trip() {
    for input in [
        "Read document://demo",
        "<p>Read galaris://work/demo?x=1&amp;y=2</p>",
        "![image](local)",
    ] {
        let item = paragraph(input).unwrap();
        assert_eq!(paragraph(&item.html).unwrap().visible, item.visible);
    }
}

#[test]
fn large_paragraphs_preserve_the_entire_text() {
    let text = "é".repeat(100_001);
    assert_eq!(paragraph(&text).unwrap().visible, text);
    assert_eq!(editorial_html(&text), Some(format!("<p>{text}</p>")));
}
