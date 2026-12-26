use std::process::Command;

fn ade() -> Command {
    Command::new(env!("CARGO_BIN_EXE_openseat-ade"))
}

#[test]
fn version_names_the_program() {
    let out = ade().arg("--version").output().unwrap();
    assert!(out.status.success());
    assert!(out.stdout.starts_with(b"openseat-ade "));
}

#[test]
fn does_not_pretend_to_work() {
    assert!(!ade().output().unwrap().status.success());
}
