//! The API compared with its snapshots in `api_snapshots/`: fails when the current version has no
//! snapshot, when the source differs from it, and when the version is not bumped as the change
//! needs. `WW_API_SAVE=1 cargo test -p ww_niri_api --test evolution` saves the current version's
//! snapshot.

#[test]
fn api_evolution() {
    wire_weaver_evolution::Check::new(env!("CARGO_MANIFEST_DIR"))
        .require_current(true)
        .assert();
}
