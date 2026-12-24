use std::path::{Path, PathBuf};

use zyl_sema::check::PRELUDE;

fn tempdir() -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let base = std::env::temp_dir().join(format!(
        "zyl-sema-modules-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&base).unwrap();
    base
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn codes_in(dir: &Path) -> Vec<String> {
    let (_, diagnostics) = zyl_sema::load_and_check(dir);
    diagnostics.iter().map(|d| d.code.0.to_string()).collect()
}

fn messages_in(dir: &Path) -> Vec<String> {
    let (_, diagnostics) = zyl_sema::load_and_check(dir);
    diagnostics.iter().map(|d| d.message.clone()).collect()
}

#[test]
fn an_undeclared_file_is_e7001() {
    let dir = tempdir();
    write(&dir.join("src/main.zyl"), "fn main() -> () {}\n");
    write(&dir.join("src/b.zyl"), "fn b() -> () {}\n");
    let codes = codes_in(&dir);
    assert!(codes.iter().any(|code| code == "E7001"), "{codes:?}");
    let messages = messages_in(&dir);
    assert!(
        messages
            .iter()
            .any(|message| message.contains("`b.zyl` is not declared by any `mod`")),
        "{messages:?}"
    );
}

#[test]
fn sibling_binary_root_is_not_e7001() {
    let dir = tempdir();
    write(&dir.join("src/main.zyl"), "fn main() -> () {}\n");
    write(&dir.join("src/tool.zyl"), "fn main() -> () {}\n");
    let codes = codes_in(&dir);
    assert!(
        !codes.iter().any(|code| code == "E7001"),
        "{codes:?}"
    );
}

#[test]
fn both_module_files_existing_is_e7002() {
    let dir = tempdir();
    write(&dir.join("src/main.zyl"), "mod a;\nfn main() -> () {}\n");
    write(&dir.join("src/a.zyl"), "pub fn f() -> int { 1 }\n");
    write(&dir.join("src/a/mod.zyl"), "pub fn f() -> int { 2 }\n");
    let codes = codes_in(&dir);
    assert!(codes.iter().any(|code| code == "E7002"), "{codes:?}");
}

#[test]
fn flat_and_nested_module_files_both_resolve() {
    let flat = tempdir();
    write(
        &flat.join("src/main.zyl"),
        "mod a;\nfn run() -> int { a::f() }\n",
    );
    write(&flat.join("src/a.zyl"), "pub fn f() -> int { 1 }\n");
    let codes = codes_in(&flat);
    assert!(
        !codes.iter().any(|code| code.starts_with('E')),
        "flat: {codes:?}"
    );

    let nested = tempdir();
    write(
        &nested.join("src/main.zyl"),
        "mod a;\nfn run() -> int { a::f() }\n",
    );
    write(&nested.join("src/a/mod.zyl"), "pub fn f() -> int { 1 }\n");
    let codes = codes_in(&nested);
    assert!(
        !codes.iter().any(|code| code.starts_with('E')),
        "nested: {codes:?}"
    );
}

#[test]
fn glob_import_is_e7003() {
    let (_, diagnostics) = zyl_sema::check_text("m.zyl", "import crate::a::*;\nfn f() -> () {}\n");
    assert!(
        diagnostics.iter().any(|d| d.code.0 == "E7003"),
        "{diagnostics:?}"
    );
}

#[test]
fn unknown_imported_name_is_e1002_with_suggestion() {
    let dir = tempdir();
    write(
        &dir.join("src/main.zyl"),
        "import crate::a::{appl};\nfn main() -> int { appl() }\n",
    );
    write(&dir.join("src/a.zyl"), "pub fn apple() -> int { 1 }\n");
    // `mod a;` is implied by living under src/? No: import alone does not
    // declare the module, so main must also declare it. (The crate loads
    // a.zyl through the import path resolution only when declared; declare
    // it here to exercise the name check itself.)
    write(
        &dir.join("src/main.zyl"),
        "mod a;\nimport crate::a::{appl};\nfn main() -> int { appl() }\n",
    );
    let (_, diagnostics) = zyl_sema::load_and_check(&dir);
    assert!(
        diagnostics.iter().any(|d| d.code.0 == "E1002"),
        "{diagnostics:?}"
    );
    assert!(
        diagnostics
            .iter()
            .any(|d| d.help.as_deref() == Some("did you mean `apple`?")),
        "{diagnostics:?}"
    );
}

#[test]
fn private_item_across_modules_is_e1003() {
    let dir = tempdir();
    write(
        &dir.join("src/main.zyl"),
        "mod a;\nfn main() -> int { a::secret() }\n",
    );
    write(&dir.join("src/a.zyl"), "fn secret() -> int { 1 }\n");
    let (_, diagnostics) = zyl_sema::load_and_check(&dir);
    assert!(
        diagnostics.iter().any(|d| d.code.0 == "E1003"),
        "{diagnostics:?}"
    );
    assert!(
        diagnostics.iter().any(|d| d.message.contains("crate::a")),
        "{diagnostics:?}"
    );
}

#[test]
fn missing_module_file_is_e7004() {
    let dir = tempdir();
    write(
        &dir.join("src/main.zyl"),
        "mod ghost;\nfn main() -> () {}\n",
    );
    let codes = codes_in(&dir);
    assert!(codes.iter().any(|code| code == "E7004"), "{codes:?}");
}

#[test]
fn the_prelude_is_exactly_the_seven_names() {
    assert_eq!(
        PRELUDE,
        ["Option", "Result", "Vec", "Map", "Range", "Box", "ArenaVec"]
    );
}

#[test]
fn redefining_a_prelude_name_is_e1004() {
    let (_, diagnostics) =
        zyl_sema::check_text("m.zyl", "struct Option { x: int }\nfn f() -> () {}\n");
    assert!(
        diagnostics.iter().any(|d| d.code.0 == "E1004"),
        "{diagnostics:?}"
    );
}
