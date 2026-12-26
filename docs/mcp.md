# MCP setup and support

Clicky can expose a local, read-only MCP stdio server to an MCP client. Clicky must be running, and MCP is off until you enable it in **Settings → MCP**. Choose the environment and site records the client may see, then copy the generated configuration into the client. The server uses Clicky’s local database and runs as your current OS user.

The profile ID in the configuration selects a scope; it is not an authentication secret. Any process running as the same OS user can start the configured server while MCP is enabled. The server has no network listener and does not provide client cryptographic authentication. Its tools list authorized environment groups, environments, and variable names, plus authorized public site names and URLs. It never returns environment variable values, site accounts, private credentials, tokens, or credential references. It cannot switch environments, run hooks, edit data, or reveal private credentials.

Disable MCP in Clicky or revoke its profile to stop later requests, including requests from an already-open client connection. Closing Clicky also ends its MCP desktop session. Disabling MCP does not delete environment or site data.

## Windows client configuration

Replace the executable path with the installed Clicky executable path. Keep the JSON shape and start Clicky before launching the MCP client.

```json
{
  "mcpServers": {
    "clicky": {
      "command": "C:\\Program Files\\clicky\\clicky.exe",
      "args": ["--mcp-server", "--profile", "default"]
    }
  }
}
```

## macOS client configuration

For the standard Applications install, start Clicky and enable the selected scope first:

```json
{
  "mcpServers": {
    "clicky": {
      "command": "/Applications/clicky.app/Contents/MacOS/clicky",
      "args": ["--mcp-server", "--profile", "default"]
    }
  }
}
```

If Clicky is installed elsewhere, use the executable inside that app bundle. Do not add credentials or tokens to the client configuration. Client configuration file locations and restart steps depend on the MCP client; use that client’s local configuration instructions and restart it after saving the JSON.

## Troubleshooting

- An MCP profile error: open Clicky, enable MCP, select at least one resource, and save the scope.
- The client cannot start Clicky: check the executable path and confirm Clicky is running.
- The client still sees denied requests: restart the client after changing its configuration; re-enable and save the intended scope in Clicky.
- A site needs its private login: open that site in Clicky. MCP intentionally does not provide account or private login data.
