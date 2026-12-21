# Secrets

This folder holds the Docker secret files the stack reads. **No secret is committed**: everything
here except this file is ignored by Git. The daemon reads each secret from `/run/secrets/<name>`,
read-only; it never writes one and never takes one from an environment variable.

Create each file yourself, with no trailing newline, owned by the account the daemon runs as
(`IMPERIUM_UID`) and readable only by it:

```sh
umask 077
head -c 32 /dev/urandom | base64 | tr -d '\n' > secrets/imperium-remote-token
```

| File | Used by | Holds |
| --- | --- | --- |
| `imperium-remote-token` | `docker-compose.tls.yml` | The TLS listener's bearer token: at least 32 bytes of random data. Rotate it by replacing the file and restarting. |
| `imperium-tls-cert`, `imperium-tls-key` | `docker-compose.tls.yml`, optional | Your own PEM certificate and key. Without them the daemon makes a self-signed certificate and `imperium server info` prints its pin. |
| `github.token` | any file that mounts it | A GitHub token, read because the image sets `github.token_source = "secret"`. Mount it with a `secrets:` entry named `github.token`. |

A secret that is a file in the stack's folder is mounted into the container as it is, with the
owner and mode it has on the host.
