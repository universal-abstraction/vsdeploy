# Application state driver (contract 1)

Status: **deferred**: the target design for managed resources, which the first
release refuses ([extensions](../extensions.md)). The earlier 0.7 prototype
implemented it; `examples/web-sqlite/state.py` is a driver
for it and stays as the starting point.

An application declares one `[management.driver]` (`contract = 1`, `artifact`,
`command`). It coordinates exactly the managed resources of the selected Revision.
The server appends one action: `inspect`, `plan`, `backup`, `migrate` or `restore`.

## Invocation

One JSON object on stdin, one on stdout; stderr goes only to the private operation
log. Output is limited to 1 MiB. Non-zero exit, timeout or malformed JSON is a
failure, never a reason to try another driver.

```json
{
  "schema": 1,
  "project_id": "PROJECT_UUID",
  "installation_id": "INSTALLATION_UUID",
  "revision_id": "REVISION_UUID",
  "target": {"release_id": "RELEASE_UUID", "version": "2.0.0"},
  "current": {"release_id": "OLD_RELEASE_UUID", "version": "1.0.0"},
  "resources": [
    {"name": "primary", "kind": "database", "storage": "volume",
     "resource_id": "RESOURCE_UUID", "owned": true,
     "provider": "sqlite", "location": "HOST_LOCATION", "path": "/state/primary"}
  ]
}
```

`current` is null without active code. Use the container `path`, not `location`.
Config is mounted read-only at `/config`; managed volumes at `/state/NAME`
(read-only for inspect/plan/backup, writable for migrate/restore). Backup gets a
writable `/checkpoint`, restore a read-only one. Use shared `:z` SELinux labels.

## Responses

Every response has `schema: 1` and `status: "ok"` or `"unsupported"`.

- **inspect**: every resource once, with `name`, `exists`, `version`, `identity`.
- **plan** (receives `observed`): `plan.status` is `compatible`, `migrate` or
  `unsupported`; plus `lossy`, `requires_backup`, short lowercase `reasons` and an
  opaque private `token`.
- **backup**: writes and verifies everything under `/checkpoint`, returns
  `verified: true`. Only then is a checkpoint recorded.
- **migrate**: returns ok only after the transition is complete; the server then
  re-inspects for compatibility.
- **restore**: verifies and restores all resources; the application stays stopped.

## Rules

- Promotion always re-plans after stopping writers; a check-time plan is never
  reused blindly. A changed driver, resource identity, existence or schema version,
  or a higher migration/backup/loss requirement, needs a new check.
- Lossy plans need `--allow-data-loss` and a verified backup.
- Only a top-level `unsupported` allows falling back to the current release's
  driver. Errors, timeouts and malformed output never fall back.
- The tool does not generate migrations or upgrade database engines. Runtime
  entrypoints must refuse incompatible schemas instead of migrating on start.
- A partially failed multi-resource migration is a recovery state; the tool cannot
  create a transaction across unrelated databases.
