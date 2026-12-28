# Limitations

What vsd does not do yet, where it is planned, and what to do until then; the
[known problems](#known-problems) are below.
The [roadmap](../../ROADMAP.md) says what comes next; the hooks kept for
these capabilities are in [extensions](../extensions.md).

| Not available yet | Plans | Until then |
| --- | --- | --- |
| building elsewhere than on the server (your machine, CI, a build host) | planned: builds outside the server ([0.13](../../ROADMAP.md#013)) | build on the server (it needs CPU, memory, 2 GiB of free disk and access to the base images' registries), or use a CI image by digest ([projects](projects.md#images-artifacts-and-containerfiles)) |
| zero-downtime deploys (blue/green, rolling, canary) | planned: blue/green in [0.11](../../ROADMAP.md#011), rolling and canary [after 1.0](../../ROADMAP.md#after-10) | the service is down during Promote; keep start fast, let a reverse proxy show a maintenance page |
| automatic rollback | planned ([0.11](../../ROADMAP.md#011)) | [roll back](update-and-rollback.md#roll-back) by hand |
| a one-off task as a step of a deploy, such as a migration before the new services start | planned ([roadmap](../../ROADMAP.md#smaller-features)) | migrations at application start, or [`vsd run`](operations.md#in-a-container-of-its-own-vsd-run) after the deploy |
| scheduled jobs (cron) | planned ([roadmap](../../ROADMAP.md#smaller-features)) | a scheduler service in the application ([worker-queue](../../examples/worker-queue/README.md)) |
| a check that reaches the network, or sees the data before the switch | planned: a check with network ([0.11](../../ROADMAP.md#011)) and the data before the switch ([0.14](../../ROADMAP.md#014)) | check the configuration offline; let the application refuse to start on data it cannot read, so Promote fails before it reports ready |
| replicas, several instances of a service | planned with rolling deploys ([after 1.0](../../ROADMAP.md#after-10)) | one container per service |
| ingress, TLS, domains | planned: ingress ([0.15](../../ROADMAP.md#015)) | a reverse proxy on the host ([recipes](recipes.md#a-domain-with-tls)) |
| ports below 1024 | planned with ingress ([0.15](../../ROADMAP.md#015)) | a reverse proxy, or `net.ipv4.ip_unprivileged_port_start` |
| opening only chosen ports on a shared network | planned ([roadmap](../../ROADMAP.md#smaller-features)) | services on one [network](configuration.md#shared-networks) reach every port of each other: use one network per pair that should talk |
| renaming a shared network | planned ([roadmap](../../ROADMAP.md#smaller-features)) | create a second one and move the services over; a service can be on both |
| joining a shared network without a restart | planned ([roadmap](../../ROADMAP.md#smaller-features)) | the deploy restarts the service that joins, and no other member |
| backups of volumes | planned: backups of volumes ([0.14](../../ROADMAP.md#014)) | the application's own dump, for example `pg_dump` ([operations](operations.md#backups)) |
| a secret vault | planned ([roadmap](../../ROADMAP.md#smaller-features)) | config files, private on both sides ([configuration](configuration.md#secrets)) |
| shared blocks or variables in the manifest | planned: service defaults or `extends` ([roadmap](../../ROADMAP.md#smaller-features)) | write the fields per service |
| scheduling over several servers | planned: several machines ([after 1.0](../../ROADMAP.md#after-10)) | you choose the server of an Installation; `vsd status` shows all of them |
| hosts without systemd, Docker | planned: Docker ([0.12](../../ROADMAP.md#012)), hosts without systemd ([after 1.0](../../ROADMAP.md#after-10)) | Linux with systemd and Podman 5.2 or later |
| macOS or Windows clients | planned: more backends and places ([after 1.0](../../ROADMAP.md#after-10)) | a Linux client, for example in a VM |

## Known problems

What does not work as it should, and what to do until it is fixed. The complete
list with its plan is in the [roadmap](../../ROADMAP.md#known-debts).

| Problem | Until then |
| --- | --- |
| A `vsd config pull` that was killed can leave files of two Revisions, which look like your edits ([#41](https://github.com/universal-abstraction/vsdeploy/issues/41)) | `vsd config pull --discard-local` |
| An image named in `RUN --mount=…,from=IMAGE` is not pinned, and a changed tag causes no new build ([#39](https://github.com/universal-abstraction/vsdeploy/issues/39)) | name the image in a `FROM … AS STAGE` of its own and mount from that stage |
| `vsd logs` prints control sequences of the application as they are ([#38](https://github.com/universal-abstraction/vsdeploy/issues/38)) | `vsd logs \| cat -v` when the application logs what strangers send it |
| `vsd … \| head` can end with a panic and exit code 101 ([#36](https://github.com/universal-abstraction/vsdeploy/issues/36)) | ignore it; in a script, write the output to a file first |
| On a protected Target the question asks only for the Installation's name ([#16](https://github.com/universal-abstraction/vsdeploy/issues/16)) | read the Target in the line above the question |
| A Store restored under the same account next to the original controls the same services ([#21](https://github.com/universal-abstraction/vsdeploy/issues/21)) | rehearse a restore on a separate host or VM ([backups](operations.md#backups)) |
