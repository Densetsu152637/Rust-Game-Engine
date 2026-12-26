use engine_locale::{LocaleError, LocaleId, Localizer, VariableMismatch};

#[test]
fn compares_all_branches_and_attributes_without_formatting() {
    let mut localizer = Localizer::default();
    let original = "\
items = { $count ->
    [one] { $owner }
   *[other] { NUMBER($price) } for { $owner }
}
    .hint = { $key }
literal = $literal
absent = { $missing }
";
    let translated = "\
items = { $quantity ->
    [one] { $owner }
   *[other] { $owner }
}
    .hint = Indice
literal = Texte
";
    localizer.load_ftl("en", original).unwrap();
    localizer.load_ftl("fr", translated).unwrap();
    let locale = LocaleId::parse("fr").unwrap();
    assert_eq!(
        localizer.variable_mismatches("fr").unwrap(),
        vec![
            VariableMismatch {
                locale: locale.clone(),
                key: "items".into(),
                missing: vec!["count".into(), "price".into()],
                extra: vec!["quantity".into()],
            },
            VariableMismatch {
                locale,
                key: "items.hint".into(),
                missing: vec!["key".into()],
                extra: vec![],
            },
        ]
    );
    assert!(localizer.diagnostics().is_empty());
    assert_eq!(localizer.missing_report("fr").unwrap().missing, ["absent"]);
    localizer.replace_ftl("fr", original).unwrap();
    assert!(localizer.variable_mismatches("fr").unwrap().is_empty());
}

#[test]
fn missing_catalog_is_not_a_clean_report() {
    let mut localizer = Localizer::default();
    localizer.load_ftl("fr", "hello = Bonjour").unwrap();
    assert!(matches!(
        localizer.variable_mismatches("fr"),
        Err(LocaleError::UnknownLocale { locale }) if locale == "en"
    ));
    assert!(matches!(
        localizer.variable_mismatches("de"),
        Err(LocaleError::UnknownLocale { locale }) if locale == "de"
    ));
    assert!(matches!(
        localizer.variable_mismatches(""),
        Err(LocaleError::InvalidLocale { .. })
    ));
}
