# Compatibility fixture rehearsal

The recipe writes and checks the formats of the version it is built from. The
fixtures of released versions, such as `0.8.0/`, keep the formats of their time.

Run `sg kvm -c 'make vm-compatibility VSDEPLOY_VM_ACCEL=kvm'` on a host with
the [frozen VM base and release build tools](../../docs/development.md#native-tests-disposable-qemu-vms).
The [recipe](../../scripts/vm_suite_compatibility.py) uses a fresh clone and
the matching static client and server. The guest needs access to the
web-sqlite template's base image. The runner reports commands and CLI JSON in
`.out/vm-runs/compatibility-*/compatibility-report.json`.

| State or command | Expected result |
| --- | --- |
| `store show`, Remote profile | The [Store schema of this version](../../docs/contracts/store.md). The profile pins the Store ID returned by `store init`. The same profile opens the restored Store under the original name. |
| `release list`, `revision list`, `installation show` | Release 1 and Release 2 exist. Revision #1 references Release 1 and stays active. Revision #2 references Release 2, derives from #1, and is latest. Both bind the same two owned volumes. Store, Installation, Release, Revision, Plan and resource identities survive restore. |
| `deploy` of Revision #2 | Exit 3 with `check_failed` and `Checked.passed = false`. The chain has Prepare and Check. Revision #1 still serves the baseline response. |
| `installation create compat` a second time | Exit 1 with `operation_failed`. The operation is recorded as Failed. The successful operations and negative Check also remain in history after restore. |
| `context`, `project check`, `operation list --local` | Context selects the fixture Store and Installation. The scaffold's manifest validates. The local tickets reopen the negative Check and failed create by ID from outside the Project. |
| Local configuration and CLI JSON | The local `settings.json` still contains `local-only edit`. Deploy exits 1 with `unpushed_changes` and names the file. A clean working directory can pull Revision #1's saved configuration. CLI captures include result and error envelopes with the schema of this version. |
| HTTP endpoint and primary SQLite volume | The endpoint returns HTTP 200 with `compatibility baseline`. The primary database contains exactly `[1, "synthetic compatibility row"]`. |

`vsd-server store backup` and SQLite's logical dump write separate private
files in the guest. The recipe deletes the synthetic row, moves the original
Store directory aside, and runs `vsd-server store restore` under the original
name. It checks that the row is still absent, imports the SQL into a fresh
database in the existing volume, and compares the restored data and CLI
state with the pre-backup observations. IDs and timestamps are assigned at
runtime.

The rehearsal uses one runtime and retains its images, units and volume
ownership. It covers same-format restore on that runtime. Forward migrations,
rebuilding native objects on another host, and restoring a database with
concurrent writers are outside its scope.

## Captured bytes

Each run also keeps the fixture bytes in `.out/vm-runs/compatibility-*/fixture/`:

| Path | Content |
| --- | --- |
| `guest/compatibility-store.tar` | `vsd-server store backup` of the Store |
| `guest/compatibility-app.sql` | SQLite logical dump of the primary volume |
| `project/deploy/`, `project/.vsd/` | manifest, context journal and the local copy with its unpushed edit |
| `home/config/vsdeploy/`, `home/state/vsdeploy/` | person's settings, Remote profiles and tickets |
| `cli/*.json` | CLI JSON of the read commands above and of the three error envelopes |
| `fixture.json`, `SHA256SUMS` | versions, producing commit, format versions and SHA-256 of each file |

The run directory's path is replaced by `@RUN@`, which `fixture.json` lists;
no other byte is changed. The capture fails if a file would keep the host's
home or checkout path or a private key. Host names in the profiles are the
run's random `.invalid` names.

For a release, run the suite on a clean clone at the release commit and copy
the directory to `fixtures/compatibility/VERSION/`; `make test` checks its
`SHA256SUMS`. A released fixture is never rewritten: a later version adds its
own directory. Run logs, VM disks and SSH credentials stay outside the fixture.

## Records the Store does not hold

`records-0.8.0.json` holds samples of what a rehearsal does not write: every
command, state, phase and result, by the Store column (`table.column`) that
keeps it as JSON, and the manifests of the scaffold templates. The types of
0.8.0 (commit `a1554d4`) wrote them; `plans.services` and `plans.backend` are
the rows of `0.8.0/guest/compatibility-store.tar`. The tests
`compatibility_tests` of `vsdeploy-server-core` and
`vsdeploy-backend-podman-quadlet` read each one, write it again and compare.
A failure means that a Store of 0.8.0 would no longer be read as it was
written: change the code, not the sample.
