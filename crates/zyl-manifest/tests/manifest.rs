use zyl_manifest::{Dependency, Manifest};

#[test]
fn parses_package_and_dependencies() {
    let manifest = Manifest::parse(
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2027\"\ncapabilities = [\"net\"]\n\n[dependencies]\ntext = \"1.2\"\nlocal = { path = \"../local\" }\n",
    )
    .expect("parses");
    assert_eq!(manifest.name, "demo");
    assert_eq!(manifest.capabilities, vec!["net".to_string()]);
    assert_eq!(
        manifest.dependencies.get("text"),
        Some(&Dependency::Registry("1.2".to_string()))
    );
    assert!(matches!(
        manifest.dependencies.get("local"),
        Some(Dependency::Path(path)) if path.to_string_lossy() == "../local"
    ));
}

#[test]
fn build_key_is_rejected() {
    let error =
        Manifest::parse("[package]\nname = \"demo\"\nversion = \"0.1.0\"\nbuild = \"make it\"\n")
            .expect_err("build scripts are not allowed");
    assert!(error.0.contains("build"), "{error}");
}

#[test]
fn render_roundtrips() {
    let manifest = Manifest::parse(
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2027\"\n\n[dependencies]\ntext = \"1.2\"\n",
    )
    .expect("parses");
    let rendered = manifest.render();
    let reparsed = Manifest::parse(&rendered).expect("reparses");
    assert_eq!(manifest, reparsed);
}

#[test]
fn missing_name_is_an_error() {
    let error = Manifest::parse("[package]\nversion = \"0.1.0\"\n").expect_err("name required");
    assert!(error.0.contains("name"), "{error}");
}
