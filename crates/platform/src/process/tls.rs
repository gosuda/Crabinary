//! Host optional-static-TLS requirements and re-execution configuration.

use std::process::Command;

#[cfg(all(target_os = "linux", target_env = "gnu"))]
/// Whether this glibc host must re-execute before loading the compiler driver.
#[must_use]
pub fn glibc_optional_static_tls_reexec_required() -> bool {
    glibc_optional_static_tls_reexec_required_in(std::env::var_os("GLIBC_TUNABLES").as_deref())
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
/// Whether this host must re-execute for glibc optional static TLS.
#[must_use]
pub fn glibc_optional_static_tls_reexec_required() -> bool {
    false
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn glibc_optional_static_tls_reexec_required_in(tunables: Option<&std::ffi::OsStr>) -> bool {
    !tunables.is_some_and(|value| {
        value
            .to_string_lossy()
            .contains("glibc.rtld.optional_static_tls")
    })
}

/// Gives a re-executed command the optional static TLS allocation the compiler driver needs.
pub fn configure_glibc_optional_static_tls(command: &mut Command) {
    command.env("GLIBC_TUNABLES", "glibc.rtld.optional_static_tls=65536");
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::configure_glibc_optional_static_tls;
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    use super::glibc_optional_static_tls_reexec_required_in;

    #[test]
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    fn glibc_static_tls_reexec_is_required_only_without_the_tunable() {
        check_glibc_static_tls_reexec_is_required_only_without_the_tunable();
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    fn check_glibc_static_tls_reexec_is_required_only_without_the_tunable() {
        assert!(glibc_optional_static_tls_reexec_required_in(None));
        assert!(glibc_optional_static_tls_reexec_required_in(Some(
            std::ffi::OsStr::new("glibc.pthread.stack_cache_size=0")
        )));
        assert!(!glibc_optional_static_tls_reexec_required_in(Some(
            std::ffi::OsStr::new("glibc.rtld.optional_static_tls=65536")
        )));
    }

    #[test]
    fn glibc_static_tls_configuration_sets_the_exact_tunable() {
        check_glibc_static_tls_configuration_sets_the_exact_tunable();
    }

    fn check_glibc_static_tls_configuration_sets_the_exact_tunable() {
        let mut command = Command::new("true");
        configure_glibc_optional_static_tls(&mut command);
        let value = command
            .get_envs()
            .find_map(|(name, value)| (name == "GLIBC_TUNABLES").then_some(value));
        assert_eq!(
            value,
            Some(Some(std::ffi::OsStr::new(
                "glibc.rtld.optional_static_tls=65536"
            )))
        );
    }
}
