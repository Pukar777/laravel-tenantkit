//! Boot check 7: identification that needs an authorizer has one.

use laravel::config::app::Environment;

use super::{BootInputs, BootWarning};
use crate::error::BootCheckError;

/// Whether `environment` is one in which the development flag works. `production`, `staging`
/// and every unknown name are not.
pub(crate) fn is_dev_environment(environment: &Environment) -> bool {
    matches!(environment, Environment::Local | Environment::Testing)
}

/// Fails without an authorizer when one is needed; with the development flag in a development
/// environment it returns the warning instead.
pub(super) fn check(inputs: &BootInputs<'_>) -> Result<Option<BootWarning>, BootCheckError> {
    let untrusted = inputs.untrusted_resolvers;
    if inputs.authorizer || (untrusted.is_empty() && !inputs.authorize_trusted) {
        return Ok(None);
    }
    let resolvers: Vec<String> = untrusted.iter().map(|&name| name.to_owned()).collect();
    let allowed_in_dev = inputs.tenancy.allow_unauthorized_untrusted_resolvers_in_dev
        && is_dev_environment(&inputs.config.app.env);
    // The flag covers untrusted resolvers only: asking to authorize needs someone to ask.
    if inputs.authorize_trusted || !allowed_in_dev {
        return Err(BootCheckError::AuthorizerMissing { resolvers });
    }
    Ok(Some(BootWarning::UnauthorizedUntrustedResolvers {
        resolvers,
    }))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use laravel::config::Config;
    use laravel::config::app::Environment;
    use laravel::db::{Driver, Migrations};

    use super::check;
    use crate::boot::{BootInputs, BootWarning};
    use crate::config::TenancyConfig;
    use crate::error::BootCheckError;

    fn run(
        environment: Environment,
        flag: bool,
        untrusted: &[&str],
        authorizer: bool,
        authorize_trusted: bool,
    ) -> Result<Option<BootWarning>, BootCheckError> {
        let mut config = Config::default();
        config.app.env = environment;
        let tenancy = TenancyConfig {
            allow_unauthorized_untrusted_resolvers_in_dev: flag,
            ..TenancyConfig::default()
        };
        check(&BootInputs {
            config: &config,
            tenancy: &tenancy,
            app_migrations: &Migrations::default(),
            tenant_migrations: &Migrations::default(),
            template_driver: Driver::Sqlite,
            template_is_url: true,
            untrusted_resolvers: untrusted,
            authorizer,
            authorize_trusted,
            repository_fences_lookups: true,
        })
    }

    fn environments() -> [Environment; 5] {
        [
            Environment::Local,
            Environment::Testing,
            Environment::Staging,
            Environment::Production,
            Environment::Other("preview".to_owned()),
        ]
    }

    #[test]
    fn the_default_environment_is_production() {
        assert_eq!(Config::default().app.env, Environment::Production);
    }

    #[test]
    fn every_combination_of_environment_flag_authorizer_and_opt_in() {
        let bools = [false, true];
        let resolver_sets: [&[&str]; 2] = [&[], &["header", "path"]];
        for environment in environments() {
            let dev = matches!(environment, Environment::Local | Environment::Testing);
            for flag in bools {
                for untrusted in resolver_sets {
                    for authorizer in bools {
                        for opt_in in bools {
                            let outcome =
                                run(environment.clone(), flag, untrusted, authorizer, opt_in);
                            let case = format!(
                                "{environment} flag={flag} {untrusted:?} \
                                 authorizer={authorizer} opt_in={opt_in}: {outcome:?}"
                            );
                            let needed = !untrusted.is_empty() || opt_in;
                            if authorizer || !needed {
                                assert_eq!(outcome, Ok(None), "{case}");
                            } else if !opt_in && flag && dev {
                                assert!(
                                    matches!(
                                        outcome,
                                        Ok(Some(
                                            BootWarning::UnauthorizedUntrustedResolvers { .. }
                                        ))
                                    ),
                                    "{case}"
                                );
                            } else {
                                assert!(
                                    matches!(
                                        outcome,
                                        Err(BootCheckError::AuthorizerMissing { .. })
                                    ),
                                    "{case}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_error_names_the_untrusted_resolvers() {
        let error = run(Environment::Production, false, &["header"], false, false).unwrap_err();
        assert_eq!(
            error,
            BootCheckError::AuthorizerMissing {
                resolvers: vec!["header".to_owned()]
            }
        );
    }
}
