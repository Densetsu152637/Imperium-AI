//! Where the device tokens are kept: one per paired computer, in the platform's own store and
//! nowhere else. No error from here holds a token, and none repeats what the platform said.

#[cfg(target_os = "android")]
pub mod android;
#[cfg(any(target_os = "ios", test))]
pub mod ios;
