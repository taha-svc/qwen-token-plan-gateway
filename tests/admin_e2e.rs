//! End-to-end tests of the admin UI's API, driven over HTTP the way the browser UI calls it:
//! JSON bodies, the session cookie, and the CSRF header on changes.

mod common;

use common::*;
use qwen_token_plan_gateway::admin;
use reqwest::header::{CONTENT_SECURITY_POLICY, COOKIE, SET_COOKIE};
use serde_json::{Value, json};

const PASSWORD: &str = "correct horse battery";

/// A browser tab: remembers the session cookie and CSRF token like the UI does.
struct Admin<'a> {
    g: &'a Gateway,
    cookie: Option<String>,
    csrf: Option<String>,
}

impl<'a> Admin<'a> {
    fn new(g: &'a Gateway) -> Self {
        Self {
            g,
            cookie: None,
            csrf: None,
        }
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let mut req = self
            .g
            .client
            .request(method.clone(), format!("{}/admin/api/{path}", self.g.url));
        if let Some(c) = &self.cookie {
            req = req.header(COOKIE, format!("tpg_admin={c}"));
        }
        if method != reqwest::Method::GET
            && let Some(t) = &self.csrf
        {
            req = req.header("x-csrf-token", t);
        }
        req
    }

    async fn call(
        &mut self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> (u16, Value, reqwest::header::HeaderMap) {
        let mut req = self.request(method, path);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        if let Some(set) = headers.get(SET_COOKIE).and_then(|v| v.to_str().ok()) {
            let value = set.split(';').next().unwrap().trim_start_matches("tpg_admin=");
            self.cookie = (!value.is_empty()).then(|| value.to_owned());
        }
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        if let Some(t) = body.get("csrf").and_then(Value::as_str) {
            self.csrf = Some(t.to_owned());
        }
        (status, body, headers)
    }

    async fn get(&mut self, path: &str) -> (u16, Value) {
        let (s, b, _) = self.call(reqwest::Method::GET, path, None).await;
        (s, b)
    }

    async fn post(&mut self, path: &str, body: Value) -> (u16, Value) {
        let (s, b, _) = self.call(reqwest::Method::POST, path, Some(body)).await;
        (s, b)
    }

    async fn login(&mut self, username: &str, password: &str) -> u16 {
        self.post("login", json!({ "username": username, "password": password }))
            .await
            .0
    }
}

async fn set_up(g: &Gateway) -> Admin<'_> {
    let token = admin::issue_setup_token(&g.state.db).await.unwrap();
    let mut a = Admin::new(g);
    let (status, body) = a
        .post(
            "setup",
            json!({ "setup_token": token, "username": "ops-admin", "password": PASSWORD }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    a
}

#[tokio::test]
async fn first_visit_requires_setup_with_a_setup_token() {
    let g = gateway().await;
    let page = g.client.get(format!("{}/admin", g.url)).send().await.unwrap();
    assert_eq!(page.status(), 200);
    let csp = page.headers()[CONTENT_SECURITY_POLICY].to_str().unwrap().to_owned();
    assert!(
        csp.contains("script-src 'self'") && csp.contains("frame-ancestors 'none'"),
        "{csp}"
    );
    assert!(
        page.text().await.unwrap().contains(r#"src="/admin/assets/"#),
        "the page loads the built, content-hashed UI"
    );
    let root = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    assert_eq!(
        root.get(format!("{}/", g.url)).send().await.unwrap().headers()["location"],
        "/admin"
    );

    let mut a = Admin::new(&g);
    assert_eq!(a.get("state").await.1, json!({ "mode": "setup" }));
    assert_eq!(a.login("ops-admin", PASSWORD).await, 409, "no account to log in to yet");

    let (status, body) = a
        .post(
            "setup",
            json!({ "setup_token": "guess", "username": "ops-admin", "password": PASSWORD }),
        )
        .await;
    assert_eq!((status, body["error"]["code"].as_str()), (403, Some("bad_setup_token")));
    let token = admin::issue_setup_token(&g.state.db).await.unwrap();
    let (status, body) = a
        .post(
            "setup",
            json!({ "setup_token": token, "username": "ops-admin", "password": "short" }),
        )
        .await;
    assert_eq!((status, body["error"]["param"].as_str()), (400, Some("password")));

    let (status, body, headers) = a
        .call(
            reqwest::Method::POST,
            "setup",
            Some(json!({ "setup_token": token, "username": "ops-admin", "password": PASSWORD })),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        (body["mode"].as_str(), body["account_source"].as_str()),
        (Some("signed_in"), Some("setup"))
    );
    let cookie = headers[SET_COOKIE].to_str().unwrap();
    for flag in ["HttpOnly", "SameSite=Strict", "Secure", "Path=/admin"] {
        assert!(cookie.contains(flag), "{cookie} lacks {flag}");
    }
    assert_eq!(a.get("state").await.1["mode"], "signed_in");

    // The token is spent, and a second setup can't replace the account.
    let (status, _) = Admin::new(&g)
        .post(
            "setup",
            json!({ "setup_token": token, "username": "evil", "password": PASSWORD }),
        )
        .await;
    assert_eq!(status, 409);
    assert_eq!(Admin::new(&g).login("ops-admin", PASSWORD).await, 200);
}

#[tokio::test]
async fn an_account_in_the_config_disables_setup() {
    let g = gateway_with(&format!("[admin]\nusername = \"ops\"\npassword = \"{PASSWORD}\"")).await;
    let mut a = Admin::new(&g);
    assert_eq!(
        a.get("state").await.1,
        json!({ "mode": "login", "account_source": "config" })
    );
    let token = admin::issue_setup_token(&g.state.db).await.unwrap();
    let (status, _) = a
        .post(
            "setup",
            json!({ "setup_token": token, "username": "x", "password": PASSWORD }),
        )
        .await;
    assert_eq!(status, 409);
    assert_eq!(a.login("ops", "wrong password here").await, 401);
    assert_eq!(a.login("ops-admin", PASSWORD).await, 401, "username must match too");
    assert_eq!(a.login("ops", PASSWORD).await, 200);
    let (status, _) = a
        .post(
            "password",
            json!({ "current_password": PASSWORD, "new_password": "another long one" }),
        )
        .await;
    assert_eq!(status, 409, "a config password is changed in the config");
}

#[tokio::test]
async fn five_wrong_passwords_lock_logins() {
    let g = gateway().await;
    set_up(&g).await;
    let mut a = Admin::new(&g);
    for _ in 0..5 {
        assert_eq!(a.login("ops-admin", "not the password").await, 401);
    }
    assert_eq!(
        a.login("ops-admin", PASSWORD).await,
        429,
        "locked even with the right password"
    );
}

#[tokio::test]
async fn sessions_csrf_and_api_keys_stay_separate() {
    let g = gateway().await;
    let mut a = set_up(&g).await;

    let csrf = a.csrf.take();
    assert_eq!(a.post("keys", json!({ "name": "x" })).await.0, 403, "no CSRF header");
    a.csrf = Some("0".repeat(64));
    assert_eq!(a.post("keys", json!({ "name": "x" })).await.0, 403, "wrong CSRF header");
    a.csrf = csrf;
    assert_eq!(a.post("keys", json!({ "name": "x" })).await.0, 201);

    assert_eq!(Admin::new(&g).get("overview").await.0, 401, "no session");
    let key_as_admin = g
        .client
        .get(format!("{}/admin/api/overview", g.url))
        .bearer_auth(CLIENT_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(key_as_admin.status(), 401, "an API key doesn't open the admin API");
    let session_as_client = g
        .client
        .get(format!("{}/v1/models", g.url))
        .header(COOKIE, format!("tpg_admin={}", a.cookie.clone().unwrap()))
        .send()
        .await
        .unwrap();
    assert_eq!(session_as_client.status(), 401, "an admin session doesn't call /v1");

    let cross_site = g
        .client
        .post(format!("{}/admin/api/login", g.url))
        .header("origin", "https://evil.example")
        .json(&json!({ "username": "ops-admin", "password": PASSWORD }))
        .send()
        .await
        .unwrap();
    assert_eq!(cross_site.status(), 403);

    let old_cookie = a.cookie.clone();
    let (status, _, headers) = a.call(reqwest::Method::POST, "logout", None).await;
    assert_eq!(status, 200);
    assert!(headers[SET_COOKIE].to_str().unwrap().contains("Max-Age=0"));
    a.cookie = old_cookie;
    assert_eq!(
        a.get("overview").await.0,
        401,
        "a replayed cookie is dead: the session is gone server-side"
    );
}

#[tokio::test]
async fn keys_made_in_the_ui_work_at_once_survive_restarts_and_revoke() {
    let g = gateway().await;
    let mut a = set_up(&g).await;
    let (status, created) = a.post("keys", json!({ "name": "Mobile app" })).await;
    assert_eq!(status, 201, "{created}");
    let key = created["key"].as_str().unwrap().to_owned();
    let id = created["id"].as_str().unwrap().to_owned();
    assert!(key.starts_with("tpg_") && key.len() == 68);
    let models = |base: String, k: String| {
        let client = g.client.clone();
        async move {
            client
                .get(format!("{base}/v1/models"))
                .bearer_auth(k)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }
    };
    assert_eq!(models(g.url.clone(), key.clone()).await, 200);

    let (_, list) = a.get("keys").await;
    assert_eq!(list["managed"][0]["name"], "Mobile app");
    assert!(list["managed"][0].get("key").is_none(), "the key is shown only once");
    assert_eq!(list["external"].as_array().unwrap().len(), 2, "the two config keys");

    let (status, _, _) = a
        .call(
            reqwest::Method::PATCH,
            &format!("keys/{id}"),
            Some(json!({ "name": "Mobile" })),
        )
        .await;
    assert_eq!(status, 200);

    let restarted = g.restart().await;
    assert_eq!(
        models(restarted.url.clone(), key.clone()).await,
        200,
        "the key outlives a restart"
    );

    let (status, _, _) = a.call(reqwest::Method::DELETE, &format!("keys/{id}"), None).await;
    assert_eq!(status, 200);
    assert_eq!(models(g.url.clone(), key.clone()).await, 401, "revoked at once");
    assert_eq!(
        models(g.url.clone(), CLIENT_KEY.to_owned()).await,
        200,
        "config keys are untouched"
    );
    let (status, _, _) = a.call(reqwest::Method::DELETE, &format!("keys/{id}"), None).await;
    assert_eq!(status, 404);
    assert_eq!(a.post("keys", json!({ "name": " " })).await.0, 400);
}

#[tokio::test]
async fn usage_and_the_video_ledger_cover_every_key() {
    let g = gateway().await;
    let mut a = set_up(&g).await;
    let video: Value = g
        .post("/v1/videos")
        .json(&json!({ "prompt": "a lantern", "seconds": "4" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = video["id"].as_str().unwrap().to_owned();
    g.post("/v1/decisions")
        .json(&json!({ "model": "gpt-6-luna", "input": "x", "questions": [{ "instructions": "y" }] }))
        .send()
        .await
        .unwrap();

    let (status, usage) = a.get("usage?days=7").await;
    assert_eq!(status, 200);
    let kinds: Vec<&str> = usage["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["kind"].as_str().unwrap())
        .collect();
    assert!(
        kinds.contains(&"videos") && kinds.contains(&"decision_input_tokens"),
        "{usage}"
    );
    assert_eq!(
        usage["key_names"][usage["rows"][0]["key"].as_str().unwrap()],
        "config key"
    );

    let (_, videos) = a.get("videos").await;
    let row = &videos["data"][0];
    assert_eq!(row["id"], id.as_str());
    assert!(
        row["task_id"].as_str().is_some_and(|t| !t.is_empty()),
        "the upstream task id is shown"
    );
    assert_eq!(a.get("videos?status=bogus").await.0, 400);

    // Poll to completion, then download through the admin API.
    g.get(&format!("/v1/videos/{id}")).send().await.unwrap();
    g.get(&format!("/v1/videos/{id}")).send().await.unwrap();
    let mp4 = a
        .request(reqwest::Method::GET, &format!("videos/{id}/content"))
        .send()
        .await
        .unwrap();
    assert_eq!(mp4.headers()["content-type"], "video/mp4");
    assert_eq!(mp4.bytes().await.unwrap().to_vec(), fixture("clip.mp4"));

    let (status, _, _) = a.call(reqwest::Method::DELETE, &format!("videos/{id}"), None).await;
    assert_eq!(status, 200);
    assert_eq!(g.get(&format!("/v1/videos/{id}")).send().await.unwrap().status(), 404);

    let (status, overview) = a.get("overview").await;
    assert_eq!(status, 200);
    assert_eq!(overview["upstream"]["catalog"]["ok"], true);
    assert_eq!(overview["keys"]["external"], 2);
}

#[tokio::test]
async fn changing_the_password_signs_out_other_sessions() {
    let g = gateway().await;
    let mut first = set_up(&g).await;
    let mut second = Admin::new(&g);
    assert_eq!(second.login("ops-admin", PASSWORD).await, 200);

    let (status, body) = first
        .post(
            "password",
            json!({ "current_password": "wrong password!", "new_password": "a new long password" }),
        )
        .await;
    assert_eq!(
        (status, body["error"]["param"].as_str()),
        (400, Some("current_password"))
    );
    let (status, _) = first
        .post(
            "password",
            json!({ "current_password": PASSWORD, "new_password": "a new long password" }),
        )
        .await;
    assert_eq!(status, 200);

    assert_eq!(first.get("overview").await.0, 200, "the session that changed it stays");
    assert_eq!(second.get("overview").await.0, 401, "others are signed out");
    assert_eq!(Admin::new(&g).login("ops-admin", PASSWORD).await, 401);
    assert_eq!(Admin::new(&g).login("ops-admin", "a new long password").await, 200);
}

#[tokio::test]
async fn resetting_the_admin_reopens_setup() {
    let g = gateway().await;
    let mut a = set_up(&g).await;
    g.state.db.reset_admin().await.unwrap();
    assert_eq!(a.get("overview").await.0, 401, "sessions are gone");
    assert_eq!(a.get("state").await.1, json!({ "mode": "setup" }));
}

/// Every file of the built UI (`web/dist`), as (URL, expected content type, content-hashed).
fn built_ui_files() -> Vec<(String, &'static str, bool)> {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("web/dist");
    let mut files = Vec::new();
    walk(&dist, &mut files);
    files
        .into_iter()
        .map(|path| {
            let rel = path.strip_prefix(&dist).unwrap().to_str().unwrap().replace('\\', "/");
            let ty = match rel.rsplit('.').next().unwrap() {
                "html" => "text/html",
                "js" => "text/javascript",
                "css" => "text/css",
                "svg" => "image/svg+xml",
                "png" => "image/png",
                "webmanifest" => "application/manifest+json",
                "txt" => "text/plain",
                other => panic!("the test doesn't know .{other} files"),
            };
            let url = if rel == "index.html" {
                "/admin".to_owned()
            } else {
                format!("/admin/{rel}")
            };
            (url, ty, rel.starts_with("assets/"))
        })
        .collect()
}

#[tokio::test]
async fn every_ui_file_is_served_with_its_type() {
    let g = gateway().await;
    let files = built_ui_files();
    assert!(
        files.iter().any(|(_, ty, hashed)| *hashed && *ty == "text/javascript"),
        "a built bundle"
    );
    for want in [
        "/admin/icon.svg",
        "/admin/manifest.webmanifest",
        "/admin/icon-192.png",
        "/admin/licenses.txt",
    ] {
        assert!(files.iter().any(|(url, ..)| url == want), "{want} is part of the build");
    }
    for (url, ty, hashed) in &files {
        let resp = g.client.get(format!("{}{url}", g.url)).send().await.unwrap();
        assert_eq!(resp.status(), 200, "{url}");
        assert!(
            resp.headers()["content-type"].to_str().unwrap().starts_with(ty),
            "{url}"
        );
        // Content-hashed files may be cached for good; everything else never.
        let cache = resp.headers()["cache-control"].to_str().unwrap().to_owned();
        assert_eq!(cache.contains("immutable"), *hashed, "{url}: {cache}");
        assert_eq!(cache == "no-store", !*hashed, "{url}: {cache}");
    }
    let gone = g.client.get(format!("{}/admin/app.js", g.url)).send().await.unwrap();
    assert_ne!(gone.status(), 200, "the hand-written UI is no longer served");
    let csp = g.client.get(format!("{}/admin", g.url)).send().await.unwrap().headers()[CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        csp.contains("media-src 'self' blob:"),
        "speech plays from a blob URL: {csp}"
    );
    assert!(
        csp.contains("connect-src 'self';"),
        "fetches and sockets go to the gateway only: {csp}"
    );
    assert!(
        csp.contains("script-src 'self';"),
        "no third-party or inline scripts: {csp}"
    );
    assert!(csp.contains("manifest-src 'self'"), "the web manifest may load: {csp}");
    let favicon = g.client.get(format!("{}/favicon.ico", g.url)).send().await.unwrap();
    assert_eq!(favicon.headers()["content-type"], "image/png");
    assert!(favicon.bytes().await.unwrap().starts_with(b"\x89PNG"));
}

#[tokio::test]
async fn models_page_groups_the_catalog_by_api() {
    let g = gateway().await;
    let mut a = set_up(&g).await;
    g.post("/v1/audio/speech")
        .json(&json!({ "model": "tts-1", "input": "Hello", "response_format": "wav" }))
        .send()
        .await
        .unwrap();
    let (status, body) = a.get("models").await;
    assert_eq!(status, 200, "{body}");
    let family = |id: &str| {
        body["families"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == id)
            .unwrap()
            .clone()
    };
    let speech = family("speech");
    assert_eq!(speech["endpoint"], "/v1/audio/speech");
    assert_eq!(speech["models"][0]["id"], "qwen-audio-3.0-tts-plus");
    assert_eq!(speech["usage"]["units"], 5.0, "five characters synthesized");
    assert!(
        speech["examples"]["curl"]
            .as_str()
            .unwrap()
            .contains("{base}/audio/speech")
    );
    let chat = family("chat");
    assert_eq!(chat["models"][0]["id"], "qwen3.8-max");
    assert_eq!(
        family("video")["models"][0]["notes"][0],
        "2–45 s or automatic",
        "happywan first (alias target)"
    );
    assert_eq!(body["catalog_error"], Value::Null);
    assert_eq!(Admin::new(&g).get("models").await.0, 401);
}

#[tokio::test]
async fn the_playground_runs_real_handlers_under_its_own_label() {
    let g = gateway().await;
    let mut a = set_up(&g).await;

    let speech = a
        .request(reqwest::Method::POST, "playground/audio/speech")
        .json(&json!({ "model": "tts-1", "input": "Hello", "voice": "nova", "response_format": "wav" }))
        .send()
        .await
        .unwrap();
    assert_eq!(speech.status(), 200);
    assert_eq!(speech.headers()["content-type"], "audio/wav");
    assert_eq!(speech.bytes().await.unwrap().to_vec(), fixture("tone.wav"));
    let tts = &g.fake.seen_at("/api/v1/services/audio/tts/SpeechSynthesizer")[0];
    assert_eq!(tts.auth, format!("Bearer {UPSTREAM_KEY}"));
    assert_eq!(tts.body["input"]["voice"], "longanlingxin");

    // Multipart passes through untouched.
    let form = reqwest::multipart::Form::new().text("model", "whisper-1").part(
        "file",
        reqwest::multipart::Part::bytes(fixture("tts_sample.mp3")).file_name("a.mp3"),
    );
    let text: Value = a
        .request(reqwest::Method::POST, "playground/audio/transcriptions")
        .multipart(form)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        text["text"],
        "The quick brown fox jumps over the lazy dog. Then it runs away."
    );

    // Videos made here belong to the playground label and can be read back through it.
    let video: Value = a
        .request(reqwest::Method::POST, "playground/videos")
        .json(&json!({ "prompt": "a lantern", "seconds": "4" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = video["id"].as_str().unwrap().to_owned();
    for _ in 0..2 {
        a.get(&format!("playground/videos/{id}")).await;
    }
    let mp4 = a
        .request(reqwest::Method::GET, &format!("playground/videos/{id}/content"))
        .send()
        .await
        .unwrap();
    assert_eq!(mp4.bytes().await.unwrap().to_vec(), fixture("clip.mp4"));
    assert_eq!(
        g.get(&format!("/v1/videos/{id}")).send().await.unwrap().status(),
        404,
        "not visible to client keys"
    );

    let (_, usage) = a.get("usage?days=1").await;
    let labels: Vec<&str> = usage["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["key"].as_str().unwrap())
        .collect();
    assert!(
        labels
            .iter()
            .all(|l| *l == qwen_token_plan_gateway::admin::PLAYGROUND_LABEL),
        "{labels:?}"
    );
    assert_eq!(usage["key_names"]["admin-playground"], "Admin playground");
}

/// The admin UI calls the playground through the OpenAI JS SDK, which always sends an
/// `Authorization` header (a placeholder key) and `x-stainless-*` headers. Neither may reach the
/// `/v1` handlers: even a real client key in `Authorization` must not move the call to that key.
#[tokio::test]
async fn the_playground_ignores_the_sdks_authorization_and_stainless_headers() {
    let g = gateway().await;
    let mut a = set_up(&g).await;
    let speech = a
        .request(reqwest::Method::POST, "playground/audio/speech")
        .bearer_auth(CLIENT_KEY)
        .header("x-stainless-lang", "js")
        .header("x-stainless-retry-count", "0")
        .header("x-stainless-os", "Linux")
        .json(&json!({ "model": "tts-1", "input": "Hello", "voice": "nova", "response_format": "wav" }))
        .send()
        .await
        .unwrap();
    assert_eq!(speech.status(), 200);
    let tts = &g.fake.seen_at("/api/v1/services/audio/tts/SpeechSynthesizer")[0];
    assert_eq!(tts.auth, format!("Bearer {UPSTREAM_KEY}"));

    let (_, usage) = a.get("usage?days=1").await;
    let labels: Vec<&str> = usage["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        labels,
        [qwen_token_plan_gateway::admin::PLAYGROUND_LABEL],
        "not the client key's"
    );
}

#[tokio::test]
async fn the_playground_needs_a_session_and_csrf_and_stays_on_its_routes() {
    let g = gateway().await;
    let mut a = set_up(&g).await;
    let body = json!({ "model": "gpt-6-luna", "input": "x", "questions": [{ "instructions": "y" }] });

    let no_csrf = g
        .client
        .post(format!("{}/admin/api/playground/decisions", g.url))
        .header(COOKIE, format!("tpg_admin={}", a.cookie.clone().unwrap()))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(no_csrf.status(), 403);
    let with_key = g
        .client
        .post(format!("{}/admin/api/playground/decisions", g.url))
        .bearer_auth(CLIENT_KEY)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(with_key.status(), 401, "an API key can't use the playground");
    assert!(g.fake.seen_at("/compatible-mode/v1/systemone").is_empty());

    for (method, path) in [
        (reqwest::Method::GET, "playground/gateway/usage"),
        (reqwest::Method::GET, "playground/videos"),
        (reqwest::Method::POST, "playground/embeddings"),
    ] {
        let (status, _, _) = a.call(method.clone(), path, Some(json!({}))).await;
        assert_eq!(status, 404, "{method} {path}");
    }
    assert!(
        g.fake.seen_at("/compatible-mode/v1/embeddings").is_empty(),
        "not passed through"
    );

    let (status, answer, _) = a.call(reqwest::Method::POST, "playground/decisions", Some(body)).await;
    assert_eq!(status, 200);
    assert_eq!(answer["answers"][0]["type"], "predicate");
}

#[tokio::test]
async fn the_playground_mints_realtime_secrets_and_the_overview_lists_live_sessions() {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let g = gateway().await;
    let mut a = set_up(&g).await;
    let (status, secret) = a
        .post(
            "playground/realtime/client_secrets",
            json!({ "session": { "type": "realtime", "audio": { "output": { "voice": "marin" } } } }),
        )
        .await;
    assert_eq!(status, 200, "{secret}");
    let value = secret["value"].as_str().unwrap();

    let url = format!("{}/v1/realtime", g.url.replacen("http://", "ws://", 1));
    let mut req = url.into_client_request().unwrap();
    req.headers_mut().insert(
        "sec-websocket-protocol",
        format!("realtime, openai-insecure-api-key.{value}").parse().unwrap(),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    ws.next().await.unwrap().unwrap();

    let (_, overview) = a.get("overview").await;
    let live = overview["realtime_sessions"].as_array().unwrap();
    assert_eq!(live.len(), 1, "{overview}");
    assert_eq!(
        live[0]["key"],
        admin::PLAYGROUND_LABEL,
        "the session belongs to the playground"
    );
    assert_eq!(live[0]["name"], "Admin playground");
    assert_eq!(overview["limits"]["realtime_sessions_per_key"], 2);
}
