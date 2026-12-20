use super::super::*;

#[test]
fn a_spec_is_kept_and_a_bare_unknown_id_is_refused_without_local_models() {
    let models = ModelSettings::default();
    assert_eq!(models.qualify_default(" a:b ", None).unwrap(), "a:b");
    let error = models.qualify_default("Qwen", None).unwrap_err();
    assert!(error.contains("<endpoint>:<model>") && error.contains("llamacpp:Qwen"));
    assert!(models.qualify_default("a:", None).is_err());
}

#[test]
fn a_bare_local_id_is_qualified_when_unambiguous() {
    let models = ModelSettings::default();
    let one = [("llamacpp", "Qwen")];
    assert_eq!(
        models.qualify_default("Qwen", Some(&one)).unwrap(),
        "llamacpp:Qwen"
    );
    let both = [("llamacpp", "Qwen"), ("vllm", "Qwen")];
    let error = models.qualify_default("Qwen", Some(&both)).unwrap_err();
    assert!(error.contains("more than one runtime"), "{error}");
    let error = models.qualify_default("Other", Some(&one)).unwrap_err();
    assert!(error.contains("no local model called"), "{error}");
}

#[test]
fn a_table_id_becomes_its_spec() {
    let row = toml::from_str::<CatalogEntry>(
        "id = \"fast\"
spec = \"cloud:m1\"
location = \"cloud\"
tier = \"standard\"",
    )
    .unwrap();
    let models = ModelSettings {
        catalog: vec![row],
        ..ModelSettings::default()
    };
    assert_eq!(models.qualify_default("fast", None).unwrap(), "cloud:m1");
}
