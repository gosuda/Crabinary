use super::Fixture;

#[test]
fn included_configuration_loads_before_the_including_file() {
    check_included_configuration_loads_before_the_including_file();
}

fn check_included_configuration_loads_before_the_including_file() {
    let fixture = Fixture::new();
    let cargo = fixture.project.join(".cargo");
    std::fs::create_dir_all(&cargo).unwrap();
    std::fs::write(
        cargo.join("included.toml"),
        "[build]\ntarget = \"x86_64-unknown-linux-gnu\"\n",
    )
    .unwrap();
    std::fs::write(
        cargo.join("config.toml"),
        "include = [\"included.toml\"]\n[build]\ntarget = \"aarch64-unknown-linux-gnu\"\n",
    )
    .unwrap();
    assert_eq!(
        fixture.targets(&["build"], None).unwrap(),
        ["aarch64-unknown-linux-gnu".to_owned()]
    );
}

#[test]
fn include_tables_and_escaped_strings_are_understood() {
    check_include_tables_and_escaped_strings_are_understood();
}

fn check_include_tables_and_escaped_strings_are_understood() {
    let fixture = Fixture::new();
    let cargo = fixture.project.join(".cargo");
    std::fs::create_dir_all(&cargo).unwrap();
    std::fs::write(
        cargo.join("included.toml"),
        "build.target = \"\\x7886_64-unknown-linux-gnu\"
",
    )
    .unwrap();
    std::fs::write(
        cargo.join("config.toml"),
        "include = [{ path = \"included.toml\" }]
",
    )
    .unwrap();
    assert_eq!(
        fixture.targets(&["build"], None).unwrap(),
        ["x86_64-unknown-linux-gnu".to_owned()]
    );
}
