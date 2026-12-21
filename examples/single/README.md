# single

The smallest complete vsd Project: one web service that answers with a
message from its configuration file.

| File | Role |
| --- | --- |
| `deploy/project.toml` | the manifest, commented line by line |
| `deploy/Containerfile` | the image, built on the server at publish |
| `app.py` | the application: `serve`, `ready` (health check), `check` (release check) |
| `config/settings.json.example` | the example each Installation starts from |

What it shows: an artifact, a config file, a published port, a health check
and a release check that blocks a bad configuration before anything stops.

## Deploy

Create a Project from this template with
`vsd project scaffold DIR --template single --backend podman-quadlet`
(a scaffolded Project has this README), then run these commands in `DIR`,
with a Target set up
([install](https://github.com/universal-abstraction/vsdeploy/blob/main/docs/guide/install.md)):

```sh
vsd context use box/main
vsd release publish
vsd installation create web     # the commands below act on it
vsd config init
vsd config edit                 # settings.json: {"message": "Hello"}
vsd config edit --settings      # [ports.app] http = 8080
vsd config push
vsd deploy
curl http://127.0.0.1:8080/         # on the server; the port is on 127.0.0.1
```

## Try next

- Put an unknown key into `settings.json`, push and deploy: the check fails (exit 3),
  `deploy` stops before Promote, prints what the check said under the error,
  and the old version keeps answering.
- Change the message, push and deploy: a new Revision of the same Release.
- `vsd stop`, `vsd start`, `vsd logs`.

Step by step with explanations: [first deploy](https://github.com/universal-abstraction/vsdeploy/blob/main/docs/guide/first-deploy.md).
