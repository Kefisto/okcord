//! Settings sync for Okcord. It speaks the v1 protocol of Vencord's cloud, so Vencord can use it too.
//! It listens on plain HTTP for a reverse proxy that adds TLS.

mod discord;
mod store;

use std::io::Read;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;
use tiny_http::{Header, Method, Request, Response, Server};

use discord::Discord;
use store::Store;

const LARGEST_SETTINGS: usize = 4 << 20;
const WORKERS: usize = 8;

struct Cloud {
    store: Store,
    discord: Discord,
}

struct Answer {
    status: u16,
    body: Vec<u8>,
    kind: &'static str,
    etag: Option<u64>,
}

impl Answer {
    fn json(status: u16, body: serde_json::Value) -> Answer {
        Answer {
            status,
            body: body.to_string().into_bytes(),
            kind: "application/json",
            etag: None,
        }
    }

    fn error(status: u16, reason: &str) -> Answer {
        Answer::json(status, json!({ "error": reason }))
    }

    fn empty(status: u16) -> Answer {
        Answer {
            status,
            body: Vec::new(),
            kind: "text/plain",
            etag: None,
        }
    }
}

/// What a request asks for, apart from the connection it came on.
struct Ask<'a> {
    method: &'a Method,
    url: &'a str,
    authorization: Option<&'a str>,
    seen: Option<&'a str>,
    kind: Option<&'a str>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

fn query<'a>(url: &'a str, name: &str) -> Option<&'a str> {
    let (_, query) = url.split_once('?')?;
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(key, value)| (key == name).then_some(value))
}

fn answer(cloud: &Cloud, ask: &Ask, body: &mut dyn Read) -> Answer {
    let path = ask.url.split('?').next().unwrap_or_default();
    match (ask.method, path) {
        (Method::Get, "/") => return Answer::json(200, json!({ "ok": "Okcord cloud" })),
        (Method::Get, "/v1") => return Answer::json(200, json!({ "ping": "pong" })),
        (Method::Get, "/v1/oauth/settings") => return Answer::json(200, cloud.discord.settings()),
        (Method::Get, "/v1/oauth/callback") => return callback(cloud, ask.url),
        (_, "/v1/settings" | "/v1/") => {}
        _ => return Answer::error(404, "Not found"),
    }
    let user = match ask.authorization.map(|token| cloud.store.user(token)) {
        Some(Ok(Some(user))) => user,
        Some(Err(error)) => return broken(&error),
        _ => return Answer::error(401, "Unauthorized"),
    };
    let done = match (ask.method, path) {
        (Method::Head, "/v1/settings") => cloud.store.written(user).map(|written| match written {
            Some(written) => Answer {
                etag: Some(written),
                ..Answer::empty(204)
            },
            None => Answer::empty(404),
        }),
        (Method::Get, "/v1/settings") => cloud.store.settings(user).map(|found| match found {
            None => Answer::empty(404),
            Some((written, _)) if ask.seen.and_then(|seen| seen.trim_matches('"').parse().ok()) == Some(written) => {
                Answer {
                    etag: Some(written),
                    ..Answer::empty(304)
                }
            }
            Some((written, value)) => Answer {
                status: 200,
                body: value,
                kind: "application/octet-stream",
                etag: Some(written),
            },
        }),
        (Method::Put, "/v1/settings") => {
            if ask.kind != Some("application/octet-stream") {
                return Answer::error(415, "Content type must be application/octet-stream");
            }
            let mut value = Vec::new();
            if body.take(LARGEST_SETTINGS as u64 + 1).read_to_end(&mut value).is_err() {
                return Answer::error(400, "The body could not be read");
            }
            if value.len() > LARGEST_SETTINGS {
                return Answer::error(413, "Settings are too large");
            }
            let written = now_ms();
            cloud
                .store
                .save(user, written, &value)
                .map(|()| Answer::json(200, json!({ "written": written })))
        }
        (Method::Delete, "/v1/settings") => cloud.store.delete_settings(user).map(|()| Answer::empty(204)),
        (Method::Delete, "/v1/") => cloud.store.erase(user).map(|()| Answer::empty(204)),
        _ => return Answer::error(405, "Method not allowed"),
    };
    done.unwrap_or_else(|error| broken(&error))
}

fn broken(error: &rusqlite::Error) -> Answer {
    eprintln!("database: {error}");
    Answer::error(500, "Internal error")
}

fn callback(cloud: &Cloud, url: &str) -> Answer {
    if query(url, "error").is_some() {
        return Answer::error(400, "Authorization was declined");
    }
    let Some(code) =
        query(url, "code").filter(|code| code.len() <= 128 && code.bytes().all(|b| b.is_ascii_alphanumeric()))
    else {
        return Answer::error(400, "Missing code");
    };
    let user = match cloud.discord.redeem(code) {
        Ok(user) => user,
        Err(error) => {
            eprintln!("oauth: {error}");
            return Answer::error(400, "Discord did not accept the code");
        }
    };
    match cloud.store.issue(user, now_ms()) {
        Ok(secret) => Answer::json(200, json!({ "secret": secret })),
        Err(error) => broken(&error),
    }
}

fn header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find(|header| header.field.equiv(name))
        .map(|header| header.value.as_str())
}

fn serve(cloud: &Cloud, mut request: Request) {
    let method = request.method().clone();
    let url = request.url().to_owned();
    let owned = |name| header(&request, name).map(str::to_owned);
    let (authorization, seen, kind) = (owned("Authorization"), owned("If-None-Match"), owned("Content-Type"));
    let ask = Ask {
        method: &method,
        url: &url,
        authorization: authorization.as_deref(),
        seen: seen.as_deref(),
        kind: kind.as_deref(),
    };
    let answer = answer(cloud, &ask, request.as_reader());
    let mut response = Response::from_data(answer.body).with_status_code(answer.status);
    let etag = answer.etag.map(|etag| etag.to_string());
    let headers = [
        ("Content-Type", Some(answer.kind)),
        ("Cache-Control", Some("no-store")),
        ("ETag", etag.as_deref()),
    ];
    for (name, value) in headers {
        if let Some(Ok(header)) = value.map(|value| Header::from_bytes(name, value)) {
            response.add_header(header);
        }
    }
    let _ = request.respond(response);
}

fn variable(name: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            eprintln!("{name} is not set, see cloud/README.md");
            std::process::exit(1);
        })
}

fn main() {
    let listen = std::env::var("OKCORD_LISTEN").unwrap_or_else(|_| "127.0.0.1:8787".to_owned());
    let database = std::env::var("OKCORD_DATABASE").unwrap_or_else(|_| "okcord-cloud.sqlite".to_owned());
    let cloud = Arc::new(Cloud {
        store: Store::open(&database).unwrap_or_else(|error| {
            eprintln!("{database}: {error}");
            std::process::exit(1);
        }),
        discord: Discord::new(
            variable("DISCORD_CLIENT_ID"),
            variable("DISCORD_CLIENT_SECRET"),
            &variable("OKCORD_PUBLIC_URL"),
        ),
    });
    let server = Arc::new(Server::http(&listen).unwrap_or_else(|error| {
        eprintln!("{listen}: {error}");
        std::process::exit(1);
    }));
    println!("okcord-cloud listens on {listen}");
    let workers: Vec<_> = (0..WORKERS)
        .map(|_| {
            let (server, cloud) = (server.clone(), cloud.clone());
            std::thread::spawn(move || {
                while let Ok(request) = server.recv() {
                    let served = std::panic::AssertUnwindSafe(|| serve(&cloud, request));
                    let _ = std::panic::catch_unwind(served);
                }
            })
        })
        .collect();
    for worker in workers {
        let _ = worker.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: u64 = 848339671629299742;

    fn cloud() -> Cloud {
        Cloud {
            store: Store::open(":memory:").unwrap(),
            discord: Discord::new("1".into(), "made-up".into(), "https://cloud.example.org/"),
        }
    }

    fn send(cloud: &Cloud, method: Method, url: &str, token: Option<&str>, seen: Option<&str>, body: &[u8]) -> Answer {
        let ask = Ask {
            method: &method,
            url,
            authorization: token,
            seen,
            kind: Some("application/octet-stream"),
        };
        answer(cloud, &ask, &mut &body[..])
    }

    fn token(cloud: &Cloud, user: u64) -> String {
        store::base64(format!("{}:{user}", cloud.store.issue(user, 1).unwrap()).as_bytes())
    }

    #[test]
    fn settings_go_up_come_down_and_are_deleted() {
        let cloud = cloud();
        let token = token(&cloud, ME);
        let me = Some(token.as_str());
        let get = |seen: Option<u64>| {
            let seen = seen.map(|seen| seen.to_string());
            send(&cloud, Method::Get, "/v1/settings", me, seen.as_deref(), b"")
        };
        assert_eq!(get(None).status, 404);
        let put = send(&cloud, Method::Put, "/v1/settings", me, None, b"deflated");
        let written = serde_json::from_slice::<serde_json::Value>(&put.body).unwrap()["written"].as_u64();
        let down = get(Some(0));
        assert_eq!(
            (down.status, down.body.as_slice(), down.etag),
            (200, &b"deflated"[..], written)
        );
        assert_eq!(get(written).status, 304);
        assert_eq!(send(&cloud, Method::Head, "/v1/settings", me, None, b"").etag, written);
        assert_eq!(send(&cloud, Method::Delete, "/v1/settings", me, None, b"").status, 204);
        assert_eq!(get(None).status, 404);
    }

    #[test]
    fn only_a_users_own_secret_opens_their_settings() {
        let cloud = cloud();
        let mine = token(&cloud, ME);
        let other = token(&cloud, 2);
        send(&cloud, Method::Put, "/v1/settings", Some(&mine), None, b"mine");
        assert_eq!(
            send(&cloud, Method::Get, "/v1/settings", Some(&other), None, b"").status,
            404
        );
        let secret = cloud.store.issue(2, 1).unwrap();
        for wrong in [
            None,
            Some("".to_owned()),
            Some("not base64!".to_owned()),
            Some(store::base64(format!("{secret}:{ME}").as_bytes())),
            Some(store::base64(format!(":{ME}").as_bytes())),
        ] {
            assert_eq!(
                send(&cloud, Method::Get, "/v1/settings", wrong.as_deref(), None, b"").status,
                401,
                "{wrong:?}"
            );
        }
    }

    #[test]
    fn a_second_device_keeps_the_first_connected_until_everything_is_erased() {
        let cloud = cloud();
        let (first, second) = (token(&cloud, ME), token(&cloud, ME));
        assert_ne!(first, second);
        send(&cloud, Method::Put, "/v1/settings", Some(&first), None, b"a");
        assert_eq!(
            send(&cloud, Method::Get, "/v1/settings", Some(&second), None, b"").body,
            b"a"
        );
        assert_eq!(
            send(&cloud, Method::Delete, "/v1/", Some(&second), None, b"").status,
            204
        );
        for token in [first, second] {
            assert_eq!(
                send(&cloud, Method::Get, "/v1/settings", Some(&token), None, b"").status,
                401
            );
        }
    }

    #[test]
    fn too_large_or_unknown_requests_are_refused() {
        let cloud = cloud();
        let token = token(&cloud, ME);
        let large = vec![0; LARGEST_SETTINGS + 1];
        assert_eq!(
            send(&cloud, Method::Put, "/v1/settings", Some(&token), None, &large).status,
            413
        );
        assert_eq!(
            send(&cloud, Method::Get, "/v1/settings", Some(&token), None, b"").status,
            404
        );
        // Clients take a 404 here as "v1 only".
        assert_eq!(
            send(&cloud, Method::Post, "/v2/sync", Some(&token), None, b"{}").status,
            404
        );
        assert_eq!(
            send(&cloud, Method::Post, "/v1/settings", Some(&token), None, b"").status,
            405
        );
        for url in [
            "/v1/oauth/callback",
            "/v1/oauth/callback?code=a%0Ab",
            "/v1/oauth/callback?error=access_denied",
        ] {
            assert_eq!(send(&cloud, Method::Get, url, None, None, b"").status, 400, "{url}");
        }
    }

    #[test]
    fn the_oauth_settings_name_a_redirect_on_the_public_address() {
        let answer = send(&cloud(), Method::Get, "/v1/oauth/settings", None, None, b"");
        let settings: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
        assert_eq!(
            settings,
            json!({ "clientId": "1", "redirectUri": "https://cloud.example.org/v1/oauth/callback" })
        );
    }
}
