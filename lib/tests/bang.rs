//! The built-in `Result` bang handler.

use duka_lib::harness::simple_run;

#[test]
fn the_builtin_result_handler_is_usable() {
    let vals = simple_run("local ok = Result! do return 42 end\nreturn ok").unwrap();
    assert_eq!(vals[0].eval_to_string(), "true");
}
