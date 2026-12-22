// The desktop binary only serves `cargo check` and tests on a development machine; the phone app
// starts through the mobile entry point in `lib.rs`.
fn main() {
    imperium_phone_lib::run();
}
