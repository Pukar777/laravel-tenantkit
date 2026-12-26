# Security Policy

tenantkit exists to enforce tenant isolation, so we treat security reports seriously.

## Reporting a vulnerability

Report vulnerabilities privately through GitHub's private vulnerability
reporting: https://github.com/Pukar777/laravel-tenantkit/security/advisories/new (the "Report a vulnerability"
button under the repository's Security tab). Do not open a public issue for
security problems.

We aim to acknowledge every report within 72 hours.

## Supported versions

| Version | laravel-rust | Supported |
|---|---|---|
| 0.2.x | 0.5 | Yes |
| 0.1.x | 0.2 | Yes |

tenantkit is pre-1.0. A security fix is released as a new patch version of a supported line.
The security scenarios and invariants the crate is tested against are in
[docs/spec/security-scenarios.md](docs/spec/security-scenarios.md).
