# Upgrade and rollback

This guide covers the local data format used by Clicky 0.1.2 through candidate 0.1.7. Clicky stores its SQLite database at `~/.clicky/environments.db` (the user home directory on Windows and macOS). Website login material is stored separately in the current OS account’s native credential store. Back up and restore these as separate systems.

## Before upgrading

1. In Clicky, finish pending site credential cleanup if the app reports it, then quit Clicky. Make sure MCP clients are stopped too.
2. Copy `~/.clicky/environments.db` to a dated, access-restricted backup. Keep the copy outside the live `.clicky` directory. Do not rename, inspect, or export any real credentials for the backup.
3. Record the installed Clicky version. Preserve the installer or app bundle for that version if rollback might be needed.
4. Do not use a running SQLite database copy. Closing Clicky first avoids an inconsistent snapshot.

## Upgrade and verify

1. Install and launch the candidate version. Clicky applies additive schema creation when it opens the database.
2. Confirm your environment groups, environments, variables, hooks, and site records appear. Verify one previously saved synthetic test record if you maintain an isolated test profile.
3. Confirm an existing site indicates whether private login material is present, and use Clicky’s own reveal action only when you intentionally need to verify your own record. Do not use MCP for that check.
4. Confirm MCP remains disabled unless you explicitly enabled it before, and review its scope before starting a client.
5. Quit and reopen Clicky, then verify the same records remain available.

Data history across the P26–P29 work:

- P26 retained grouped environments in SQLite tables `groups`, `environments`, and `variables`; legacy YAML remains an import/export format.
- P27 reorganized desktop navigation and environment views without replacing those tables or changing environment data semantics.
- P28 added `site_categories` and `sites` for independent website records, plus `site_credential_cleanup` for deferred native-store cleanup. Private login material is stored in the OS credential store; SQLite `sites.credential_ref` holds only a reference.
- P29 added `mcp_control`, `mcp_profiles`, `mcp_env_scopes`, and `mcp_site_scopes`. MCP is off by default for a new database.
- Candidate 0.1.7 plans no additional database migration.

## Roll back after a failed upgrade

1. Quit Clicky and all MCP clients.
2. Reinstall the preserved prior Clicky version.
3. If the upgraded database opens cleanly and its records are intact, continue using it. The earlier app versions ignore newer additive tables.
4. If the SQLite database is damaged or the old app cannot use it, move the current database aside and restore the pre-upgrade backup to `~/.clicky/environments.db` while Clicky is stopped. Launch the prior version and verify its environment data.
5. Check site records in Clicky. Restoring SQLite restores site metadata and credential references only. It does not roll the OS credential store back to its earlier state, and it does not remove credentials created after the backup. Clicky’s cleanup queue avoids deleting referenced items; do not bulk-delete native store entries during rollback.

If site metadata and the native store no longer agree, leave the native store intact and use Clicky’s site edit or cleanup status to repair the specific record. Do not copy a database backup over a running app or assume restoring SQLite undoes native credential changes.

## Native credential-store validation boundary

The checked-in Rust unit tests use an in-memory credential adapter and synthetic values. The CI workflow runs the Windows native smoke test in fresh hosted runner storage. On macOS, the trusted hosted PR smoke uses the existing non-root runner identity, a per-run private temporary `HOME`, and a disposable `login.keychain-db` created inside that `HOME`; it does not create or switch to another OS account or login session. The smoke exercises the production Security.framework vault with UUID-scoped synthetic entries and verifies cleanup before the temporary `HOME` is removed. Hosted results remain unverified until CI passes. Local Rust tests keep `CLICKY_NATIVE_CREDENTIAL_SMOKE` unset, so they do not opt in to native credential-store operations. Do not enable such a test on a developer workstation.

## Synthetic rehearsal

Rehearse this procedure only with a disposable OS account or isolated CI runner, a temporary `.clicky` directory, a copied database, and invented site details. Verify the backup and restore using synthetic environment and site records. The native credential store is not part of a SQLite backup. Do not use daily data, real credentials, or production databases for rehearsal.
