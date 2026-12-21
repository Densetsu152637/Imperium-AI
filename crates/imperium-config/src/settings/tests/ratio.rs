use super::super::*;

#[test]
fn ratio_is_on_unless_the_user_turns_it_off() {
    assert!(
        RatioSettings::default().enabled,
        "no [ratio] section means enabled"
    );
    let other_keys: RatioSettings = toml::from_str("log_level = \"warn\"").unwrap();
    assert!(
        other_keys.enabled,
        "a [ratio] section without the key stays enabled"
    );
    let off: RatioSettings = toml::from_str("enabled = false").unwrap();
    assert!(!off.enabled, "an explicit false still disables");
}
