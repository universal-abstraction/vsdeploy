# Limitations

What vsd does not do yet, and what to do instead. Plans and reasons are in
[extensions](../extensions.md).

| Not available | Instead |
| --- | --- |
| building elsewhere than on the server (your machine, CI, a build host) | every publish builds on the server, which needs the CPU, memory and 2 GiB of free disk for it and network access to the base images' registries. An image built in CI can be used as a registry image by digest (`image = "REF@sha256:…"`, [projects](projects.md#images-artifacts-and-containerfiles)), at the cost of editing that line for every build |
| zero-downtime deploys (blue/green, rolling, canary) | the service is down during Promote; keep start fast, let a reverse proxy show a maintenance page |
| automatic rollback | [roll back](update-and-rollback.md#roll-back) by hand |
| `exec`, one-off commands, jobs | SSH and `podman exec` as the runtime account ([operations](operations.md#a-shell-or-a-one-off-command)); migrations at application start |
| scheduled jobs (cron) | a scheduler service in the application ([worker-queue](../../examples/worker-queue/README.md)) |
| replicas, several instances of a service | one container per service |
| ingress, TLS, domains | a reverse proxy on the host ([recipes](recipes.md#a-domain-with-tls)) |
| ports below 1024 | a reverse proxy, or `net.ipv4.ip_unprivileged_port_start` |
| networks between Installations | publish a port on the host and connect to it |
| backups of volumes | the application's own dump, for example `pg_dump` ([operations](operations.md#backups)) |
| a secret vault | config files, private on both sides ([configuration](configuration.md#secrets)) |
| shared blocks or variables in the manifest | write the fields per service |
| a view over several servers | one Target per command |
| macOS or Windows clients, hosts without systemd, Docker | Linux with systemd and Podman 5 |
