use std::time::Instant;

use duka_backend::value::RuntimeValue;
use duka_lib::harness::simple_run_last;

#[test]
fn sleep_suspends_and_resumes_the_coroutine() {
    let start = Instant::now();
    let value = simple_run_last("os.sleep(25) return 42").expect("run succeeds");
    assert_eq!(value, RuntimeValue::Int(42));
    assert!(
        start.elapsed().as_millis() >= 20,
        "sleep actually waited: {:?}",
        start.elapsed()
    );
}

#[test]
fn sleep_keeps_running_after_resume() {
    let value =
        simple_run_last("os.sleep(1) local x = 10 os.sleep(1) return x + 1").expect("run succeeds");
    assert_eq!(value, RuntimeValue::Int(11));
}
