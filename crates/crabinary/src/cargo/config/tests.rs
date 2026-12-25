use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use super::configured_targets;

struct Fixture {
    root: PathBuf,
    home: PathBuf,
    project: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "crabinary-cargo-config-{}-{nanos}",
            std::process::id()
        ));
        let home = root.join("home");
        let project = root.join("work/team/app");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        Fixture {
            root,
            home,
            project,
        }
    }

    fn write_project_config(&self, directory: &str, text: &str) {
        let cargo = self.root.join(directory).join(".cargo");
        std::fs::create_dir_all(&cargo).unwrap();
        std::fs::write(cargo.join("config.toml"), text).unwrap();
    }

    fn write_home_config(&self, text: &str) {
        std::fs::write(self.home.join("config.toml"), text).unwrap();
    }

    fn targets(&self, args: &[&str], environment: Option<&str>) -> std::io::Result<Vec<String>> {
        let args: Vec<_> = args.iter().map(OsString::from).collect();
        configured_targets(
            &args,
            environment.map(OsStr::new),
            &self.project,
            &self.home,
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn project_configuration_selects_a_target() {
    check_project_configuration_selects_a_target();
}

fn check_project_configuration_selects_a_target() {
    let fixture = Fixture::new();
    fixture.write_project_config(
        "work/team/app",
        "[build]\ntarget = \"aarch64-unknown-linux-gnu\"\n",
    );
    assert_eq!(
        fixture.targets(&["build"], None).unwrap(),
        ["aarch64-unknown-linux-gnu".to_owned()]
    );
}

#[test]
fn deeper_scalar_configuration_wins_over_ancestors_and_home() {
    check_deeper_scalar_configuration_wins_over_ancestors_and_home();
}

fn check_deeper_scalar_configuration_wins_over_ancestors_and_home() {
    let fixture = Fixture::new();
    fixture.write_home_config("[build]\ntarget = \"x86_64-unknown-linux-gnu\"\n");
    fixture.write_project_config("work", "[build]\ntarget = \"i686-unknown-linux-gnu\"\n");
    fixture.write_project_config(
        "work/team/app",
        "[build]\ntarget = \"aarch64-unknown-linux-gnu\"\n",
    );
    assert_eq!(
        fixture.targets(&["build"], None).unwrap(),
        ["aarch64-unknown-linux-gnu".to_owned()]
    );
}

#[test]
fn configuration_arrays_merge_in_ascending_precedence_order() {
    check_configuration_arrays_merge_in_ascending_precedence_order();
}

fn check_configuration_arrays_merge_in_ascending_precedence_order() {
    let fixture = Fixture::new();
    fixture.write_home_config("[build]\ntarget = [\"x86_64-unknown-linux-gnu\"]\n");
    fixture.write_project_config("work", "[build]\ntarget = [\"i686-unknown-linux-gnu\"]\n");
    fixture.write_project_config(
        "work/team/app",
        "[build]\ntarget = [\"aarch64-unknown-linux-gnu\"]\n",
    );
    assert_eq!(
        fixture.targets(&["build"], None).unwrap(),
        [
            "x86_64-unknown-linux-gnu".to_owned(),
            "i686-unknown-linux-gnu".to_owned(),
            "aarch64-unknown-linux-gnu".to_owned(),
        ]
    );
}

#[test]
fn the_environment_replaces_a_file_scalar_as_one_string() {
    check_the_environment_replaces_a_file_scalar_as_one_string();
}

fn check_the_environment_replaces_a_file_scalar_as_one_string() {
    let fixture = Fixture::new();
    fixture.write_project_config(
        "work/team/app",
        "[build]\ntarget = \"x86_64-unknown-linux-gnu\"\n",
    );
    assert!(fixture.targets(&["build"], Some("")).is_err());
    let environment = "wasm32-wasip1 aarch64-unknown-linux-gnu";
    assert_eq!(
        fixture.targets(&["build"], Some(environment)).unwrap(),
        [environment.to_owned()]
    );
}

#[test]
fn the_environment_merges_into_arrays_between_file_and_cli_values() {
    check_the_environment_merges_into_arrays_between_file_and_cli_values();
}

fn check_the_environment_merges_into_arrays_between_file_and_cli_values() {
    let fixture = Fixture::new();
    fixture.write_project_config(
        "work/team/app",
        "[build]\ntarget = [\"x86_64-unknown-linux-gnu\"]\n",
    );
    let args = [
        "build",
        "--config",
        "build.target = [\"aarch64-unknown-linux-gnu\"]",
    ];
    assert_eq!(
        fixture
            .targets(&args, Some("wasm32-wasip1 i686-unknown-linux-gnu"))
            .unwrap(),
        [
            "x86_64-unknown-linux-gnu".to_owned(),
            "wasm32-wasip1".to_owned(),
            "i686-unknown-linux-gnu".to_owned(),
            "aarch64-unknown-linux-gnu".to_owned(),
        ]
    );
}

#[test]
fn cli_scalars_override_the_environment_and_merge_left_to_right() {
    check_cli_scalars_override_the_environment_and_merge_left_to_right();
}

fn check_cli_scalars_override_the_environment_and_merge_left_to_right() {
    let fixture = Fixture::new();
    let args = [
        "build",
        "--config",
        "build.target = \"x86_64-unknown-linux-gnu\"",
        "--config=build.target = \"aarch64-unknown-linux-gnu\"",
    ];
    assert_eq!(
        fixture
            .targets(&args, Some("i686-unknown-linux-gnu"))
            .unwrap(),
        ["aarch64-unknown-linux-gnu".to_owned()]
    );
}

#[test]
fn mixed_string_and_array_configuration_is_an_error() {
    check_mixed_string_and_array_configuration_is_an_error();
}

fn check_mixed_string_and_array_configuration_is_an_error() {
    let fixture = Fixture::new();
    fixture.write_project_config(
        "work/team/app",
        "[build]\ntarget = \"x86_64-unknown-linux-gnu\"\n",
    );
    let args = [
        "build",
        "--config",
        "build.target = [\"aarch64-unknown-linux-gnu\"]",
    ];
    assert!(fixture.targets(&args, None).is_err());
}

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
fn an_extensionless_config_wins_over_the_toml_form() {
    check_an_extensionless_config_wins_over_the_toml_form();
}

fn check_an_extensionless_config_wins_over_the_toml_form() {
    let fixture = Fixture::new();
    let cargo = fixture.project.join(".cargo");
    std::fs::create_dir_all(&cargo).unwrap();
    std::fs::write(
        cargo.join("config.toml"),
        "[build]\ntarget = \"x86_64-unknown-linux-gnu\"\n",
    )
    .unwrap();
    std::fs::write(
        cargo.join("config"),
        "[build]\ntarget = \"aarch64-unknown-linux-gnu\"\n",
    )
    .unwrap();
    assert_eq!(
        fixture.targets(&["build"], None).unwrap(),
        ["aarch64-unknown-linux-gnu".to_owned()]
    );
}

#[test]
fn a_cli_config_file_selects_a_target() {
    check_a_cli_config_file_selects_a_target();
}

fn check_a_cli_config_file_selects_a_target() {
    let fixture = Fixture::new();
    std::fs::write(
        fixture.project.join("extra.toml"),
        "[build]\ntarget = \"aarch64-unknown-linux-gnu\"\n",
    )
    .unwrap();
    assert_eq!(
        fixture
            .targets(&["build", "--config", "extra.toml"], None)
            .unwrap(),
        ["aarch64-unknown-linux-gnu".to_owned()]
    );
}

#[test]
fn dotted_and_inline_target_forms_are_understood() {
    check_dotted_and_inline_target_forms_are_understood();
}

fn check_dotted_and_inline_target_forms_are_understood() {
    for text in [
        "build.target = \"aarch64-unknown-linux-gnu\"
",
        "build = { target = \"aarch64-unknown-linux-gnu\" }
",
        "build = {
 target = \"aarch64-unknown-linux-gnu\", # target
}
",
        "\"build\".\"target\" = \"aarch64-unknown-linux-gnu\"
",
    ] {
        let fixture = Fixture::new();
        fixture.write_project_config("work/team/app", text);
        assert_eq!(
            fixture.targets(&["build"], None).unwrap(),
            ["aarch64-unknown-linux-gnu".to_owned()]
        );
    }
}

#[test]
fn target_arrays_can_span_lines_with_comments() {
    check_target_arrays_can_span_lines_with_comments();
}

fn check_target_arrays_can_span_lines_with_comments() {
    let fixture = Fixture::new();
    fixture.write_project_config(
        "work/team/app",
        "[build]
target = [
  \"x86_64-unknown-linux-gnu\", # host
  \"i686-unknown-linux-gnu\",
]
",
    );
    assert_eq!(
        fixture.targets(&["build"], None).unwrap(),
        [
            "x86_64-unknown-linux-gnu".to_owned(),
            "i686-unknown-linux-gnu".to_owned(),
        ]
    );
}

#[test]
fn multiline_values_cannot_hide_the_real_target_key() {
    check_multiline_values_cannot_hide_the_real_target_key();
}

fn check_multiline_values_cannot_hide_the_real_target_key() {
    let fixture = Fixture::new();
    fixture.write_project_config(
        "work/team/app",
        "[other]
text = \"\"\"
[build]
target = \"riscv64gc-unknown-linux-gnu\"
\"\"\"
when = 1979-05-27T07:32:00Z
[build]
target = \"aarch64-unknown-linux-gnu\"
",
    );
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

#[test]
fn an_empty_target_array_leaves_cargo_at_its_host_default() {
    check_an_empty_target_array_leaves_cargo_at_its_host_default();
}

fn check_an_empty_target_array_leaves_cargo_at_its_host_default() {
    let fixture = Fixture::new();
    fixture.write_project_config("work/team/app", "[build]\ntarget = []\n");
    assert_eq!(
        fixture.targets(&["build"], None).unwrap(),
        Vec::<String>::new()
    );
}
