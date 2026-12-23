//! The check both test binaries make that a folder is closed to the user.

/// Read the list rather than try to get in: an administrator's backup privilege, which a hosted
/// runner holds, lists the folder whatever its list says.
pub fn assert_only_system(folder: &std::path::Path) {
    let shut = imperium_script::windows::labels::access_of(folder).unwrap();
    assert!(shut.starts_with("D:P") && shut.ends_with("(A;OICI;FA;;;SY)"));
    assert_eq!(shut.matches('(').count(), 1, "{shut}");
}
