# Okcord cloud

A small settings sync server: one binary and one SQLite file. It speaks the v1 protocol of Vencord's cloud, so Okcord and Vencord can both use it.

It stores, per Discord user id: the settings blob the client uploads, when it was written, and a SHA-256 hash of up to 10 device secrets. No names, no Discord tokens. "Delete account" in the client removes all of it.

## Set up

1. Create an application at <https://discord.com/developers/applications>. Under OAuth2, add the redirect `https://YOUR-DOMAIN/v1/oauth/callback` and copy the client id and secret.
2. Build with `cargo build --release` in this folder.
3. Run it with these variables. Keep the secret in a file only its user can read, not in the unit file.

| Variable | |
| --- | --- |
| `DISCORD_CLIENT_ID`, `DISCORD_CLIENT_SECRET` | From the application |
| `OKCORD_PUBLIC_URL` | `https://YOUR-DOMAIN` |
| `OKCORD_LISTEN` | Default `127.0.0.1:8787` |
| `OKCORD_DATABASE` | Default `okcord-cloud.sqlite` in the working folder |

4. Put a reverse proxy with TLS in front of it. It has no TLS and no rate limit of its own:

```nginx
limit_req_zone $binary_remote_addr zone=okcord:10m rate=2r/s;

server {
    listen 443 ssl;
    server_name YOUR-DOMAIN;
    # ssl_certificate ...

    client_max_body_size 5m;

    location / {
        limit_req zone=okcord burst=20;
        # The callback carries a one time code.
        access_log off;
        proxy_pass http://127.0.0.1:8787;
    }
}
```

`okcord-cloud.service` is a systemd unit to start from.
