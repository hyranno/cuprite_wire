//! Compile errors of `#[derive(DevicePins)]` and of pins of the wrong direction, checked with trybuild
//! (`tests/ui/cosim/*.stderr`). Run with `TRYBUILD=overwrite` to (re)generate the expected output.

#[test]
fn test_compile_errors() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/ui/cosim/*.rs");
}
