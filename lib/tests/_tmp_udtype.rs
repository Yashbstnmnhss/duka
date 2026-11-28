use duka_lib::harness::simple_to_ir;

#[test]
fn probe() {
    for (label, src) in [
        ("plain-File", r#"
local ok, f: File = io.open("a", "r")
"#),
        ("path-io-File", r#"
local ok, f: io.File = io.open("a", "r")
"#),
    ] {
        match simple_to_ir(src) {
            Ok(_) => println!("{label}: OK"),
            Err(e) => println!("{label}: {}", e.to_string().lines().next().unwrap_or("")),
        }
    }
}
