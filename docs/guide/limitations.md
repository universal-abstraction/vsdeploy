# Limitations

What vsd does not do yet, where it is planned, and what to do until then.
The [roadmap](../../ROADMAP.md) says what comes next; the hooks kept for
these capabilities are in [extensions](../extensions.md).

| Not available yet | Plans | Until then |
| --- | --- | --- |
| building elsewhere than on the server (your machine, CI, a build host) | planned: builds outside the server ([roadmap](../../ROADMAP.md#later)) | build on the server (it needs CPU, memory, 2 GiB of free disk and access to the base images' registries), or use a CI image by digest ([projects](projects.md#images-artifacts-and-containerfiles)) |
| zero-downtime deploys (blue/green, rolling, canary) | planned: a blue/green study in 0.9, then activation strategies ([roadmap](../../ROADMAP.md#next-09)) | the service is down during Promote; keep start fast, let a reverse proxy show a maintenance page |
| automatic rollback | planned ([roadmap](../../ROADMAP.md#smaller-features)) | [roll back](update-and-rollback.md#roll-back) by hand |
| `exec`, one-off commands, jobs | planned: one-off commands and deploy tasks ([roadmap](../../ROADMAP.md#smaller-features)) | SSH and `podman exec` as the runtime account ([operations](operations.md#a-shell-or-a-one-off-command)); migrations at application start |
| scheduled jobs (cron) | planned ([roadmap](../../ROADMAP.md#smaller-features)) | a scheduler service in the application ([worker-queue](../../examples/worker-queue/README.md)) |
| a check that reaches the network, or sees the data before the switch | planned: a check with network and the data before the switch ([roadmap](../../ROADMAP.md#smaller-features)) | check the configuration offline; let the application refuse to start on data it cannot read, so Promote fails before it reports ready |
| replicas, several instances of a service | planned with activation strategies ([roadmap](../../ROADMAP.md#later)) | one container per service |
| ingress, TLS, domains | planned: Installation capabilities ([roadmap](../../ROADMAP.md#later)) | a reverse proxy on the host ([recipes](recipes.md#a-domain-with-tls)) |
| ports below 1024 | planned with ingress, an Installation capability ([roadmap](../../ROADMAP.md#later)) | a reverse proxy, or `net.ipv4.ip_unprivileged_port_start` |
| networks between Installations | planned with deployment groups ([roadmap](../../ROADMAP.md#later)) | publish a port on the host and connect to it |
| backups of volumes | planned: managed state ([roadmap](../../ROADMAP.md#later)) | the application's own dump, for example `pg_dump` ([operations](operations.md#backups)) |
| a secret vault | planned ([roadmap](../../ROADMAP.md#smaller-features)) | config files, private on both sides ([configuration](configuration.md#secrets)) |
| shared blocks or variables in the manifest | planned: service defaults or `extends` ([roadmap](../../ROADMAP.md#smaller-features)) | write the fields per service |
| a view over several servers | planned: several machines ([roadmap](../../ROADMAP.md#later)) | one Target per command |
| hosts without systemd, Docker | planned: more backends ([roadmap](../../ROADMAP.md#later)) | Linux with systemd and Podman 5 |
| macOS or Windows clients | planned: more backends and places ([roadmap](../../ROADMAP.md#later)) | a Linux client, for example in a VM |
