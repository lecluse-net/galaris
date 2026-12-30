use super::*;
#[test]
fn auxiliary_files_allow_unicode_and_dotfiles_within_one_authorized_package() {
    let value = json!({"uri":"galaris://skill/personnal/0007/demo/./.notes//同事 2.md"});
    let file = Auxiliary::parse(Change::DeleteFile, &value).unwrap();
    assert_eq!(file.owner, Some(7));
    assert_eq!(file.source, ".notes/同事 2.md");
    for bad in [
        "SKILL.md",
        "././SKILL.md",
        "sKiLL.Md",
        "../SKILL.md",
        "dir/../SKILL.md",
        "/another",
    ] {
        assert!(path(bad).is_err());
    }
}
