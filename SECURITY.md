# Security Policy

## Supported versions

Security fixes are provided for the latest published release of **WinRust - Carabalone Fork**.
Older releases are unsupported; please update to the latest release before reporting an issue.

## Reporting a vulnerability

Please report security vulnerabilities privately using GitHub's **Report a vulnerability** feature on this fork:
https://github.com/carabalonepedro/Winrust-Carabalone-Fork/security/advisories/new

Do not report undisclosed vulnerabilities in public Issues, Discussions, or pull requests, and do not report fork-specific issues to the upstream `Lemxy/WinRust` repository.

Please include, when possible:
- The affected fork version or commit and Windows version.
- The security impact and conditions required to reproduce it.
- Clear reproduction steps or a minimal proof of concept.
- Any relevant logs or screenshots, with personal data and secrets removed.

We aim to acknowledge reports within 7 days and provide an initial assessment within 14 days.
Please allow time for investigation and a fix before making the report public; we will coordinate disclosure with the reporter.

There is currently no bug bounty program. Please avoid accessing data that is not yours, disrupting services, or testing against other people's systems.

## Code Signing Policy

Free code signing is provided by [SignPath.io](https://signpath.io), using a certificate issued by the **SignPath Foundation** (once approved).

- **Publisher:** Windows will display **SignPath Foundation** as the verified publisher for signed releases.
- **Scope:** Only official release artifacts (`WinRust-fork.exe`, `winrust-mcp.exe`) built automatically via GitHub Actions from tagged commits on `carabalonepedro/Winrust-Carabalone-Fork` are submitted for signing. Locally built binaries and unreviewed pull requests are never signed.
- **Team roles:** Maintainers/reviewers (`@carabalonepedro`) review and merge changes before tagging releases and approving signing requests in SignPath. All maintainer accounts use Multi-Factor Authentication (MFA).
- **Privacy:** This software does not collect or transmit personal telemetry. Update checks (only when triggered by the user in Settings > Bar) query GitHub Releases over HTTPS and verify the SHA-256 hash before running any downloaded installer.
