# static-site

A static site served by nginx. The files are generated on your machine while
bundling, compressed in a first build stage and served by the second.

| File | Role |
| --- | --- |
| `deploy/project.toml` | the manifest: `[prepare]`, sources with an exclusion |
| `deploy/build-site.sh` | the prepare step: `site/` → `public/`, plus `build.txt` |
| `deploy/Containerfile` | two stages from one pinned nginx image |
| `config/site.conf.example` | the nginx server block of each Installation |
| `site/` | the pages; `site/drafts/` is excluded from publication |

What it shows:

- `[prepare]`: a command run on the client at bundle and publish time, whose
  outputs join the source archive;
- a multi-stage Containerfile with `COPY --from`;
- `exclude` in `[sources]`;
- an image that already runs as a non-root user (101), written out as `user`
  because a config is mounted;
- a configuration file of another program, different per Installation;
- `nginx -t` as the release check;
- a backend option (`StopSignal`).

## Deploy

Create a Project from this template with
`vsd project scaffold DIR --template static-site --backend podman-quadlet`
(a scaffolded Project has this README), then run these commands in `DIR`,
with a Target set up
([install](https://github.com/universal-abstraction/vsdeploy/blob/main/docs/guide/install.md)):

```sh
vsd project bundle --file ../site.tar && tar -tf ../site.tar   # see public/ appear
vsd context use box/main
vsd release publish
vsd installation create www           # the commands below act on it
vsd config init
vsd config edit site.conf             # e.g. add_header X-Installation "www"
vsd config edit --settings            # [ports.web] http = 8081
vsd config push
vsd deploy
curl -i http://127.0.0.1:8081/            # on the server
```

To serve it under a domain with TLS, put a reverse proxy on the host in front
of `127.0.0.1:8081`: [recipes](https://github.com/universal-abstraction/vsdeploy/blob/main/docs/guide/recipes.md#a-domain-with-tls).

## Try next

- Break `site.conf` (remove a `}`), push and deploy: `nginx -t` fails at
  Check and the running site is untouched.
- Change a page, publish, push and deploy: [update](https://github.com/universal-abstraction/vsdeploy/blob/main/docs/guide/update-and-rollback.md#update-the-code).
