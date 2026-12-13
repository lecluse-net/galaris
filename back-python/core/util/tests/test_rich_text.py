from html import escape

import pytest

from core.util.rich_text import (
    RichTextError,
    convert_to_html,
    html_blocks,
    image_references,
    normalize_html,
    repair_html_structure,
    replace_visible_text,
    semantic_hash,
    valid_link,
    visible_text,
)

DOCUMENT = "4e98431c-c16c-4a6e-936e-15a595723340"
ATTACHMENT = "ae6942a7-b8c9-463f-8f08-8494d08ed186"


@pytest.mark.parametrize(
    "text", ["x" * 500_001, "&amp;" * 400_001], ids=["visible-length", "serialized-length"]
)
def test_length_policy_can_preserve_long_rich_text_without_changing_default_caps(text):
    source = f"<p>{text}</p>"
    with pytest.raises(RichTextError, match="exceeds its .* limit"):
        normalize_html(source)
    assert normalize_html(source, limit_length=False) == source


@pytest.mark.parametrize("profile", ["document", "rich-text"])
def test_equations_keep_their_source_and_layout_through_normalization(profile):
    source = '<p>Area <span data-math="inline">x^2 &lt; y</span>.</p><p data-math="block">\\frac{a}{b}</p>'
    normalized = normalize_html(source, profile=profile)
    assert normalized == source
    assert normalize_html(normalized, profile=profile) == source
    assert "x^2 < y" in visible_text(normalized)
    assert "\\frac{a}{b}" in visible_text(normalized)
    assert "".join(html_blocks(normalized)) == normalized


@pytest.mark.parametrize("profile", ["document", "rich-text"])
@pytest.mark.parametrize("source", ['<p data-math="inline">x</p>', '<span data-math="block">x</span>', '<p data-math="unknown">x</p>', '<a data-math="inline">x</a>', '<span data-math="inline"><strong>x</strong></span>', '<p data-math="block">' + 'x' * 10_001 + '</p>'])
def test_equations_reject_invalid_formats(profile, source):
    with pytest.raises(RichTextError):
        normalize_html(source, profile=profile)


@pytest.mark.parametrize("profile", ["document", "rich-text"])
def test_checklist_state_round_trips_in_editable_html(profile):
    source = '<ul class="galaris-checklist"><li data-checked="true"><p>First</p><ul class="galaris-checklist"><li data-checked="false"><p>Nested</p></li></ul></li></ul>'
    normalized = normalize_html(source, profile=profile)
    assert normalized == source
    assert normalize_html(normalized, profile=profile) == source
    assert "First" in visible_text(normalized)
    assert "Nested" in visible_text(normalized)


@pytest.mark.parametrize("profile", ["document", "rich-text"])
@pytest.mark.parametrize("source", [
    '<ul class="galaris-checklist"><li data-checked="yes"><p>Invalid</p></li></ul>',
    '<p data-checked="true">Invalid</p>',
])
def test_checklist_state_rejects_invalid_values_or_elements(profile, source):
    with pytest.raises(RichTextError):
        normalize_html(source, profile=profile)


def test_code_display_options_round_trip_without_changing_semantic_content():
    plain = '<pre><code class="language-python">  print("hello")\n</code></pre>'
    source = plain.replace('<code ', '<code data-code-lines="true" data-code-nowrap="true" ')
    normalized = normalize_html(source, profile='document')
    assert 'data-code-lines="true"' in normalized
    assert 'data-code-nowrap="true"' in normalized
    assert normalize_html(normalized, profile='document') == normalized
    assert visible_text(normalized) == visible_text(plain)
    assert semantic_hash(normalized) == semantic_hash(plain)


@pytest.mark.parametrize('source', [
    '<pre><code data-code-lines="false">x</code></pre>',
    '<pre><code data-code-nowrap="anything">x</code></pre>',
    '<p data-code-lines="true">x</p>',
    '<pre data-code-nowrap="true"><code>x</code></pre>',
])
def test_code_display_options_reject_invalid_values_or_elements(source):
    with pytest.raises(RichTextError):
        normalize_html(source, profile='document')


def test_editor_corpus_round_trip():
    source = '<h2>Été</h2><p style="text-align: center"><u>été</u> <mark data-color="#fff59d" style="background-color: #fff59d">oui</mark></p><ol start="3"><li><p>A</p><ul><li><p>B</p></li></ul></li></ol><table><tbody><tr><th colspan="2" colwidth="120,180"><p>titre</p></th></tr><tr><td><p>A</p></td><td><p>B</p></td></tr></tbody></table><pre><code class="language-html">  &lt;p&gt;\n    a  b\n</code></pre>'
    normalized = normalize_html(source)
    assert normalize_html(normalized) == normalized
    assert "<u>été</u>" in normalized
    assert 'colwidth="120,180"' in normalized
    assert "  &lt;p&gt;\n    a  b\n" in normalized
    assert "A\n\tB" in visible_text(normalized)
    for block in html_blocks(normalized):
        normalize_html(block)


@pytest.mark.parametrize("kind", ["info", "warning", "question", "error", "stop", "forbidden", "search"])
def test_callout_blocks_preserve_content_and_semantic_operations(kind):
    source = f'<blockquote class="galaris-callout galaris-callout-{kind}"><h3>Title</h3><p><strong>Important</strong> text.</p><ul><li>Detail</li></ul></blockquote>'
    normalized = normalize_html(source)
    assert normalize_html(normalized) == normalized
    assert f'galaris-callout-{kind}' in normalized
    assert html_blocks(normalized) == [normalized]
    assert visible_text(normalized) == 'Title\nImportant text.\n• Detail'
    assert '<strong>Updated</strong>' in replace_visible_text(normalized, 'Important', 'Updated')
    with pytest.raises(RichTextError):
        normalize_html(source.replace(f'galaris-callout-{kind}', 'galaris-callout-unknown'))


@pytest.mark.parametrize(
    "source",
    [
        '<a href="javascript:alert(1)">a</a>',
        '<img src="https://example.com/a.png">',
        '<img src="data:image/png;base64,a">',
        '<iframe src="https://example.com"></iframe>',
        "<p><strong>x</p>",
        "<p>x",
        "<!-- hidden -->",
        "<html><body>x</body></html>",
    ],
)
def test_reject_unsupported_input(source):
    with pytest.raises(RichTextError):
        normalize_html(source, profile="document")


@pytest.mark.parametrize("source,expected", [
    ("<p>First &amp; second", "<p>First &amp; second</p>"),
    ("<p><strong>First</p>Second</strong>", "<p><strong>First</strong></p><p>Second</p>"),
    ("<P>Already complete</P>", "<P>Already complete</P>"),
])
def test_repair_editorial_closing_tags_preserves_content_and_complete_input(source, expected):
    assert repair_html_structure(source) == expected


@pytest.mark.parametrize('source', ['<p onclick="alert(1)">a</p>', '<svg><script>x</script></svg>', '<p style="position:fixed">x</p>'])
@pytest.mark.parametrize("limit_length", [False, True])
def test_executable_html_is_reserved_for_documents(source, limit_length):
    assert normalize_html(source, profile='document') == source
    with pytest.raises(RichTextError):
        normalize_html(source, profile='rich-text', limit_length=limit_length)
    with pytest.raises(RichTextError):
        repair_html_structure(source.removesuffix("</p>"))


def test_archived_html_page_is_literal_text_but_cannot_be_written():
    archived = '<pre data-html-page="true"><code class="language-html">&lt;html&gt;&lt;script&gt;run()&lt;/script&gt;&lt;/html&gt;</code></pre>'
    assert visible_text(archived) == '<html><script>run()</script></html>'
    with pytest.raises(RichTextError):
        normalize_html(archived, profile="document")


def test_images_require_document_profile_and_exact_attachment_uri():
    uri = f"document://{DOCUMENT}/attachments/{ATTACHMENT}"
    source = f'<p>Illustration</p><img src="{uri}" alt="été" width="400">'
    with pytest.raises(RichTextError):
        normalize_html(source)
    assert image_references(normalize_html(source, profile="document")) == {uri}


def test_document_scripts_roundtrip_as_source_without_entering_visible_text():
    from core.util import archived_document_html
    source = '<p>Visible needle</p><script type="module">if (1 < 2) alert("a&b");</script>'
    with pytest.raises(RichTextError):
        normalize_html(source, profile="rich-text")
    assert normalize_html(source, profile="document") == source
    assert visible_text(source) == "Visible needle"
    archived = archived_document_html(source)
    assert archived == source
    assert normalize_html(archived, profile="document") == archived


def test_attachment_links_and_static_cards_roundtrip():
    uri = f"document://{DOCUMENT}/attachments/{ATTACHMENT}"
    html = f'<blockquote class="galaris-link-card"><p><a href="{uri}">Scene</a></p></blockquote>'
    assert uri in normalize_html(html, profile="document")


@pytest.mark.parametrize("kind", ["audio", "video", "pdf"])
def test_media_cards_preserve_type_without_persisting_players(kind):
    uri = f"document://{DOCUMENT}/attachments/{ATTACHMENT}"
    html = f'<blockquote class="galaris-link-card galaris-media-{kind}"><p><a href="{uri}">Recording</a></p></blockquote>'
    normalized = normalize_html(html, profile="document")
    assert f"galaris-media-{kind}" in normalized
    assert uri in normalized
    assert normalize_html(normalized, profile="document") == normalized


def test_reference_modes_preserve_attachment_layout_for_reopening():
    uri = f"document://{DOCUMENT}/attachments/{ATTACHMENT}"
    image = f'<figure class="image" style="width: 180px"><img src="{uri}" alt="Sample"><figcaption>Calibration</figcaption></figure>'
    markup = (
        f'<p><a href="{uri}" data-resource-mode="link" data-resource-image="{escape(image, quote=True)}" '
        'data-resource-border="#854CF0" data-resource-shadow="true">Sample</a></p>'
    )
    normalized = normalize_html(markup, profile="document")
    assert normalize_html(normalized, profile="document") == normalized
    assert image_references(normalized) == {uri}
    assert visible_text(normalized) == "Sample"
    for invalid in (
        markup.replace('data-resource-mode="link"', 'data-resource-mode="embed"'),
        markup.replace('#854CF0', 'url(https://example.invalid)'),
        markup.replace('Calibration', '&lt;script&gt;1&lt;/script&gt;'),
    ):
        with pytest.raises(RichTextError, match="Invalid document reference presentation"):
            normalize_html(invalid, profile="document")


def test_reference_dimensions_roundtrip_on_link_card_and_embed():
    uri = f"document://{DOCUMENT}"
    link = f'<a href="{uri}" data-resource-mode="link" data-resource-size="640x360">Sample</a>'
    for markup in (
        f"<p>{link}</p>",
        *(f'<blockquote class="galaris-link-card" data-resource-mode="{mode}" data-resource-size="640x360"><p><a href="{uri}">Sample</a></p></blockquote>'
          for mode in ("card", "embed")),
    ):
        normalized = normalize_html(markup, profile="document")
        assert 'data-resource-size="640x360"' in normalized
        assert normalize_html(normalized, profile="document") == normalized
    for value in ("0x80", "640x4097", "640pxx360", "640x360;color:red"):
        with pytest.raises(RichTextError, match="Invalid document reference presentation"):
            normalize_html(f"<p>{link.replace('640x360', value)}</p>", profile="document")


@pytest.mark.parametrize('source', ['/api/agents', 'https://example.com/a.js', 'https://cdn.jsdelivr.net.evil.invalid/a.js', 'https://cdn.jsdelivr.net:bad/a.js', 'javascript:alert(1)'])
def test_document_script_sources_cannot_target_application_or_arbitrary_hosts(source):
    with pytest.raises(RichTextError):
        normalize_html(f'<script src="{source}"></script>', profile='document')


@pytest.mark.parametrize("content", ["", "<p><br></p>", "<p>&nbsp; </p>"])
def test_structural_empty(content):
    assert normalize_html(content) == ""


def test_declared_format_preserves_literal_code():
    assert convert_to_html("<p>example</p>", "text/plain") == "<p>&lt;p&gt;example&lt;/p&gt;</p>"
    assert "<strong>été</strong>" in convert_to_html("**été**", "text/markdown")
    with pytest.raises(RichTextError):
        convert_to_html("![old](https://example.com/a.png)", "text/markdown")


def test_visible_edit_never_changes_attributes():
    original = '<p><a href="https://example.com/needle">needle</a></p>'
    assert (
        replace_visible_text(original, "needle", "<new>")
        == '<p><a href="https://example.com/needle">&lt;new&gt;</a></p>'
    )
    with pytest.raises(RichTextError):
        replace_visible_text("<p>x x</p>", "x", "y")
    assert semantic_hash("<p><u>Same</u></p>") == semantic_hash("<p>Same</p>")


@pytest.mark.parametrize(
    "uri",
    [
        "javascript:alert(1)",
        "goal://123",
        "//example.com",
        "https://a@b",
        "file:///etc/passwd",
        "chat://room/../private",
        "chat://room/%2e%2e/private",
        "ssh://host/path",
        "chat://room/file?token=secret",
        "chat://room/file#fragment",
        "chat://[invalid",
    ],
)
def test_links_reject_unsupported_identity(uri):
    assert not valid_link(uri)


@pytest.mark.parametrize("profile", ["rich-text", "document"])
@pytest.mark.parametrize("uri", [
    f"chat://chat:direct:7:1:synthetic/{ATTACHMENT}",
    "nextcloud://Shared/Report%20%C3%A9t%C3%A9.pdf", "console://exports/report.pdf",
    f"file://{ATTACHMENT}", "file://", "console://", "nextcloud://Shared/",
    f"data://{DOCUMENT}/attachments/{ATTACHMENT}", f"document://{DOCUMENT}/attachments/",
    "galaris://skill/synthetic-guide/SKILL.md", f"galaris://code/{DOCUMENT}",
    f"galaris://goal/{DOCUMENT}/cycles/", "custom-provider://folder/report.txt",
])
def test_resource_links_survive_normalization_without_copying_the_source(profile, uri):
    from core.util.resource_uri import parse_resource_uri
    assert str(parse_resource_uri(uri, allow_empty=True)) == uri
    source = f'<p>Original source: <a href="{uri}">Source</a></p>'
    assert normalize_html(source, profile=profile) == source
    assert normalize_html(normalize_html(source, profile=profile), profile=profile) == source


@pytest.mark.parametrize("scheme", ["document", "data", "galaris://contact", "galaris://topic", "galaris://text", "galaris://voice", "galaris://room", "galaris://voice_session"])
def test_editorial_references_preserve_distinct_resource_schemes(scheme):
    uri = f"{scheme}/{DOCUMENT}" if scheme.startswith("galaris://") else f"{scheme}://{DOCUMENT}"
    content = f'<p><a href="{uri}">Synthetic resource</a></p>'
    assert valid_link(uri)
    assert f'href="{uri}"' in normalize_html(content, profile="document")
    # Resource existence and typed business locators are resolved by their
    # provider at opening time; stored links validate canonical URI syntax.
    for suffix in ["?other=1", "#fragment", "/../private", "/%2e%2e/private"]:
        assert not valid_link(uri + suffix)


@pytest.mark.parametrize(("uri", "card_class"), [("galaris://processes/synthetic_process", "galaris-process-diagram"), (f"galaris://processes/runs/{DOCUMENT}", "galaris-process-diagram"), ("galaris://agent/7", "galaris-agent-card"), (f"galaris://contact/{DOCUMENT}", "galaris-contact-card"), (f"document://folders/{DOCUMENT}/", "galaris-link-card")])
def test_resource_references_keep_the_card_choice_and_validate_the_exact_target(uri, card_class):
    html = f'<blockquote class="galaris-link-card {card_class}"><p><a href="{uri}">Synthetic resource</a></p></blockquote>'
    assert valid_link(uri)
    assert uri in normalize_html(html, profile="document")
    assert card_class in normalize_html(html, profile="document")
    for suffix in ["/../data", "/%2e%2e/private", "?other=1", "#fragment"]:
        assert not valid_link(uri + suffix)


@pytest.mark.parametrize("palette", ["blue", "iris", "green", "orange", "salmon", "gray"])
@pytest.mark.parametrize("treatment", ["contrast", "striped", "minimal"])
def test_table_presets_survive_editorial_normalization(palette: str, treatment: str):
    source = f'<table class="galaris-table-{palette} galaris-table-{treatment}" style="width: 75%"><tbody><tr><th colspan="2" colwidth="120,180">Summary</th></tr><tr><td>One</td><td>Two</td></tr></tbody></table>'
    for profile in ["rich-text", "document"]:
        saved = normalize_html(source, profile=profile)
        assert f"galaris-table-{palette}" in saved
        assert f"galaris-table-{treatment}" in saved
        assert 'colspan="2"' in saved and 'colwidth="120,180"' in saved
        assert "75%" in saved
        assert normalize_html(saved, profile=profile) == saved


def test_empty_tables_and_separators_are_visible_structures():
    table = "<table><tbody><tr><td><p></p></td></tr></tbody></table>"
    assert normalize_html(table) == table
    assert normalize_html("<hr>") == "<hr>"


def test_ckeditor_figures_captions_table_properties_and_columns_round_trip():
    uri = f"document://{DOCUMENT}/attachments/{ATTACHMENT}"
    source = f'<figure class="image image_resized" style="width: 42.5%"><img src="{uri}" width="800" height="600" style="aspect-ratio: 800/600" alt="Diagram"><figcaption>Image caption</figcaption></figure><figure class="table table_resized" style="width: 75%"><table style="border: 2px solid hsl(0, 0%, 30%)"><colgroup><col style="width: 30%"><col style="width: 70%"></colgroup><tbody><tr><td style="background-color: rgb(255, 255, 255); color: black; padding: 8px; vertical-align: middle">Left</td><td>Right</td></tr></tbody></table><figcaption>Table caption</figcaption></figure>'
    saved = normalize_html(source, profile="document")
    assert normalize_html(saved, profile="document") == saved
    assert image_references(saved) == {uri}
    assert "42.5%" in saved and "30%" in saved and "70%" in saved
    assert "Image caption" in visible_text(saved)
    assert "Table caption" in visible_text(saved)
    with pytest.raises(RichTextError):
        normalize_html(source)


@pytest.mark.parametrize(
    "style",
    [
        "background-color: url(https://bad.test)",
        "color: expression(alert(1))",
        "width: 100000px",
        "font-family: url(https://bad.test)",
        "border: 1px solid var(--bad)",
    ],
)
def test_editorial_style_contract_rejects_active_or_unbounded_css(style):
    with pytest.raises(RichTextError):
        normalize_html(f'<p style="{style}">Safe</p>')


@pytest.mark.parametrize("color", ["inherit", "currentcolor"])
def test_editorial_inherited_colors_survive_normalization(color: str):
    source = f'<table style="color: {color}; border-color: {color}"><tbody><tr><td>Readable</td></tr></tbody></table>'
    saved = normalize_html(source)
    assert normalize_html(saved) == saved
    assert f"color: {color}" in saved
    assert f"border-color: {color}" in saved


@pytest.mark.parametrize("profile", ["document", "rich-text"])
def test_project_card_keeps_only_the_live_reference(profile):
    html = ('<blockquote class="galaris-link-card"><p><a href="galaris://project_task/51" '
            'title="Private">Private</a></p><p>Private status</p></blockquote>')
    result = normalize_html(html, profile=profile)
    assert "galaris://project_task/51" in result
    assert "Private" not in result
    assert normalize_html(result, profile=profile) == result
