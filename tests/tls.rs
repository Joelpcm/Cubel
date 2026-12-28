//! The panel through HTTPS, with its own certificate or a given one.

use axum::{Router, extract::ConnectInfo, http::header, routing::get};
use cubel::tls::{self, Tls};
use reqwest::{Certificate, Client, StatusCode, redirect::Policy};
use serde_json::Value;
use std::{net::SocketAddr, path::Path, sync::Arc};

const NAME: &str = "panel.lan";

struct Web {
    port: u16,
    tls: Arc<Tls>,
    folder: tempfile::TempDir,
}

async fn web(trust_proxy: bool) -> Web {
    let folder = tempfile::tempdir().unwrap();
    let tls = Tls::open(folder.path()).unwrap();
    let port = serve(&tls, trust_proxy).await;
    Web { port, tls, folder }
}

async fn serve(tls: &Arc<Tls>, trust_proxy: bool) -> u16 {
    let router = Router::new()
        .route("/", get(async |ConnectInfo(who): ConnectInfo<SocketAddr>| who.ip().to_string()))
        .route("/enter", get(async || ([(header::SET_COOKIE, "a=b; HttpOnly")], "in")))
        .merge(tls::routes(Some(tls.clone())));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(tls::serve(listener, router, Some(tls.clone()), trust_proxy, std::future::pending()));
    port
}

/// One that only trusts this certificate.
fn browser(port: u16, trusted: &str, name: &str) -> Client {
    Client::builder()
        .resolve(name, SocketAddr::from(([127, 0, 0, 1], port)))
        .redirect(Policy::none())
        .tls_certs_only([Certificate::from_pem(trusted.as_bytes()).unwrap()])
        .build()
        .unwrap()
}

impl Web {
    fn browser(&self) -> Client {
        browser(self.port, &self.tls.authority(), NAME)
    }

    fn at(&self, scheme: &str, name: &str, path: &str) -> String {
        format!("{scheme}://{name}:{}{path}", self.port)
    }
}

#[tokio::test]
async fn who_comes_without_encryption_is_sent_to_it() {
    let web = web(false).await;
    let browser = web.browser();
    let answer = browser.get(web.at("http", NAME, "/enter?a=b")).send().await.unwrap();
    assert_eq!(answer.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(answer.headers()[header::LOCATION], web.at("https", NAME, "/enter?a=b"));
    assert_eq!(answer.headers()[header::CACHE_CONTROL], "no-store");

    let answer = browser.get(web.at("https", NAME, "/enter?a=b")).send().await.unwrap();
    assert_eq!(answer.headers()[header::SET_COOKIE], "a=b; HttpOnly; Secure");
    let who = browser.get(web.at("https", NAME, "/")).send().await.unwrap();
    assert_eq!(who.text().await.unwrap(), "127.0.0.1");
    // What stays in the machine, and what is needed to trust it.
    let answer = browser.get(web.at("http", "127.0.0.1", "/enter")).send().await.unwrap();
    assert_eq!(answer.headers()[header::SET_COOKIE], "a=b; HttpOnly");
    let file = browser.get(web.at("http", NAME, "/ca.crt")).send().await.unwrap().text().await.unwrap();
    assert_eq!(file, web.tls.authority());
}

#[tokio::test]
async fn another_program_in_front_takes_care_of_it() {
    let one = web(false).await;
    let request = one.browser().get(one.at("http", NAME, "/enter")).header("x-forwarded-proto", "https");
    let answer = request.send().await.unwrap();
    assert_eq!(answer.headers()[header::SET_COOKIE], "a=b; HttpOnly; Secure");
    let request = one.browser().get(one.at("http", NAME, "/api/v1/tls")).header("x-forwarded-for", "1.2.3.4");
    assert_eq!(request.send().await.unwrap().json::<Value>().await.unwrap()["proxied"], true);
    let other = web(true).await;
    let answer = other.browser().get(other.at("http", NAME, "/enter")).send().await.unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
}

#[tokio::test]
async fn the_certificate_goes_on_after_a_restart_and_only_has_names_of_home() {
    let web = web(false).await;
    let authority = web.tls.authority();
    web.tls.learn("192.168.1.138");
    for number in 0..40 {
        web.tls.learn(&format!("a{number}.lan"));
    }
    let folder = web.folder.path().join("tls/made.json");
    let made = |path: &Path| serde_json::from_slice::<Value>(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(made(&folder)["names"].as_array().unwrap().len(), 32);
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&folder).unwrap().permissions().mode() & 0o777, 0o600);

    let again = Tls::open(web.folder.path()).unwrap();
    assert_eq!(again.authority(), authority);
    let port = serve(&again, false).await;
    let kept = browser(port, &authority, "a39.lan");
    assert!(kept.get(format!("https://a39.lan:{port}/")).send().await.is_ok());
    // Trusting the panel does not let it pretend to be anybody else.
    let outside = browser(port, &authority, "example.com");
    assert!(outside.get(format!("https://example.com:{port}/")).send().await.is_err());
}

#[tokio::test]
async fn a_given_certificate_goes_first() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir(folder.path().join("tls")).unwrap();
    let own = |name: &str| folder.path().join("tls").join(name);
    let made = rcgen::generate_simple_self_signed(["panel.example.com".to_owned()]).unwrap();
    std::fs::write(own("own.crt"), made.cert.pem()).unwrap();
    std::fs::write(own("own.key"), "not a key").unwrap();
    let state = async |tls: &Arc<Tls>| {
        let port = serve(tls, false).await;
        let url = format!("http://127.0.0.1:{port}/api/v1/tls");
        (port, reqwest::get(url).await.unwrap().json::<Value>().await.unwrap())
    };
    let (_, broken) = state(&Tls::open(folder.path()).unwrap()).await;
    assert_eq!((broken["mode"].as_str(), broken["problem"].as_bool()), (Some("made"), Some(true)));

    std::fs::write(own("own.key"), made.signing_key.serialize_pem()).unwrap();
    let (port, good) = state(&Tls::open(folder.path()).unwrap()).await;
    assert_eq!((good["mode"].as_str(), good["problem"].as_bool()), (Some("given"), Some(false)));
    let browser = browser(port, &made.cert.pem(), "panel.example.com");
    assert!(browser.get(format!("https://panel.example.com:{port}/")).send().await.is_ok());
}
