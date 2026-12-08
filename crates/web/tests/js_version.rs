//! The JavaScript of the crate (`js/`) carries the version of the crate, which the module checks
//! when a run starts: a release that changes the version must change it in `js/layout.js` too.

#[test]
fn js_version_is_the_crate_version() {
    let layout = include_str!("../js/layout.js");
    let line = layout
        .lines()
        .find(|line| line.starts_with("export const VERSION = "))
        .expect("js/layout.js exports VERSION");
    assert_eq!(
        line,
        format!("export const VERSION = '{}';", env!("CARGO_PKG_VERSION")),
        "update VERSION in crates/web/js/layout.js to the version of the crate"
    );
}
