//! The Content Security Policy every console response carries (ADR-049, slice E5).
//!
//! The browser enforces "the console makes no external requests": scripts, images, fetches, media
//! and form posts all go to the console's own origin. The one inline script is the theme script in
//! `templates/app.html`, allowed by the hash of its exact bytes (a test recomputes it from the
//! rendered shell, so the two cannot drift apart).

use axum::{
    extract::Request,
    http::{header, HeaderValue},
    middleware::Next,
    response::Response,
};

/// The policy, as one literal, with the hash of the theme script spelled out. `style-src` stays
/// permissive while views set `style` attributes. Identical to the ADR's "As built: the CSP (E5)".
const POLICY: &str = "default-src 'self'; script-src 'self' 'sha256-/wxU0P2Ck+5r+YTBgZqUpJY1vm0CyC64zAQ2mfxi8UQ='; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data: blob:; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// Middleware: set the policy on every response, whatever produced it (pages, assets, `/ext`,
/// the API, errors and 404s).
pub async fn apply(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(POLICY),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{get, test_app};
    use axum::{body::Body, http::StatusCode};
    use base64::{engine::general_purpose::STANDARD, Engine};
    use sha2::{Digest, Sha256};
    use tower::ServiceExt;

    /// The body of the one inline `<script>` in the shell as the browser gets it.
    fn theme_script(shell: &str) -> &str {
        let start = shell.find("<script>").expect("the theme script") + "<script>".len();
        let end = start + shell[start..].find("</script>").expect("its end");
        &shell[start..end]
    }

    fn csp_of(res: &Response) -> &str {
        res.headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .expect("a Content-Security-Policy header")
            .to_str()
            .unwrap()
    }

    #[test]
    fn the_policy_hash_is_the_rendered_shells_theme_script() {
        let shell = crate::assets::shell_html();
        let hash = STANDARD.encode(Sha256::digest(theme_script(&shell).as_bytes()));
        assert!(
            POLICY.contains(&format!("script-src 'self' 'sha256-{hash}';")),
            "the inline theme script changed: pin its hash {hash} in POLICY (and the ADR)"
        );
    }

    #[test]
    fn the_policy_is_exactly_this() {
        assert_eq!(
            POLICY,
            "default-src 'self'; script-src 'self' 'sha256-/wxU0P2Ck+5r+YTBgZqUpJY1vm0CyC64zAQ2mfxi8UQ='; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data: blob:; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
        );
        assert!(!POLICY.contains("unsafe-eval"));
        assert!(!POLICY.contains("http"));
    }

    #[tokio::test]
    async fn every_kind_of_answer_carries_it() {
        let tag = crate::assets::ASSET_TAG.clone();
        for path in [
            "/".to_string(),
            format!("/static/{tag}/app.css"),
            "/ext/mdma-none/00000000/main.js".to_string(),
            "/api/extensions".to_string(),
            "/health".to_string(),
            "/no/such/route".to_string(),
            "/static/00000000/app.css".to_string(),
            "/admin".to_string(),
        ] {
            let res = get(&path).await;
            assert_eq!(csp_of(&res), POLICY, "{path} ({})", res.status());
        }
        let res = get("/no/such/route").await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        let res = get("/classic").await;
        assert!(res.status().is_redirection(), "{}", res.status());
        assert_eq!(csp_of(&res), POLICY, "the /classic redirect");
    }

    async fn post(content_type: &str, body: Vec<u8>) -> Response {
        let request = axum::http::Request::post("/api/source-request")
            .header("content-type", content_type)
            .body(Body::from(body))
            .unwrap();
        test_app().oneshot(request).await.unwrap()
    }

    #[tokio::test]
    async fn a_413_and_a_415_carry_it_too() {
        let too_big = post(
            "application/json",
            vec![b' '; crate::api::source_request::BODY_LIMIT + 1],
        )
        .await;
        assert_eq!(too_big.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(csp_of(&too_big), POLICY, "413");

        let wrong_type = post("text/plain", b"{}".to_vec()).await;
        assert_eq!(wrong_type.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(csp_of(&wrong_type), POLICY, "415");
    }

    #[tokio::test]
    async fn the_admin_page_is_never_cached_and_its_confirmations_fail_closed() {
        use askama::Template;
        let res = get("/admin").await;
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-cache");

        for armed in [false, true] {
            let html = crate::AdminTemplate {
                version: "0.0.0".into(),
                boot_order: "nvme".into(),
                service_mode_armed: armed,
                pcie_probe: "ok".into(),
                error: None,
                asset_tag: crate::assets::ASSET_TAG.clone(),
            }
            .render()
            .unwrap();

            let forms = html.matches("<form").count();
            assert_eq!(forms, 2, "armed={armed}: service mode and reboot");
            for form in html.split("<form").skip(1) {
                let form = &form[..form.find("</form>").unwrap()];
                assert!(form.contains("method=\"post\""), "{form}");
                assert!(
                    form.contains("<button type=\"button\"") && form.contains("data-confirm=\""),
                    "a post form's button must be type=button with data-confirm: {form}"
                );
                assert!(!form.contains("type=\"submit\""), "{form}");
            }

            let script = format!("/static/{}/js/adminConfirm.js", *crate::assets::ASSET_TAG);
            assert!(html.contains(&format!("src=\"{script}\"")), "{script}");
            let res = get(&script).await;
            assert_eq!(res.status(), StatusCode::OK, "{script}");
        }
    }

    /// What is wrong with a template: an inline `<script>`, an `on*=` attribute or a
    /// `javascript:` URL. The scan is on the lower-cased text, so case tricks do not hide anything.
    fn violations(html: &str) -> Vec<String> {
        let html = html.to_lowercase();
        let bytes = html.as_bytes();
        let mut found = Vec::new();

        for (i, _) in html.match_indices("<script") {
            let end = html[i..].find('>').map_or(html.len(), |e| i + e);
            let tag = &html[i..end];
            let has_src = tag.match_indices("src").any(|(j, _)| {
                tag[..j].ends_with(|c: char| c.is_whitespace())
                    && tag[j + 3..].trim_start().starts_with('=')
            });
            if !has_src {
                found.push("inline <script>".to_string());
            }
        }

        // `[\s/]on[a-z]+\s*=`
        for i in 0..bytes.len() {
            if !(bytes[i].is_ascii_whitespace() || bytes[i] == b'/')
                || !html[i + 1..].starts_with("on")
            {
                continue;
            }
            let rest = &html[i + 3..];
            let word = rest.bytes().take_while(u8::is_ascii_lowercase).count();
            if word > 0 && rest[word..].trim_start().starts_with('=') {
                found.push(format!("event attribute on{}", &rest[..word]));
            }
        }

        if html.contains("javascript:") {
            found.push("javascript: URL".to_string());
        }
        found
    }

    #[test]
    fn the_scan_catches_what_it_should() {
        for bad in [
            "<button ONCLICK=\"x()\">",
            "<svg/onload=alert(1)>",
            "<img\tonerror=x>",
            "<img\nonerror=x>",
            "<a onclick = \"x()\">",
            "<SCRIPT>x()</SCRIPT>",
            "<script type=\"module\">x()</script>",
            "<script data-src=\"x\">x()</script>",
            "<a href=\"JavaScript:x()\">",
        ] {
            assert!(!violations(bad).is_empty(), "missed: {bad}");
        }
    }

    #[test]
    fn the_scan_lets_ordinary_markup_through() {
        for good in [
            "<script type=\"module\" src=\"/a.js\"></script>",
            "<script\n  type=\"module\"\n  src=\"/a.js\"></script>",
            "<SCRIPT SRC=\"/a.js\"></SCRIPT>",
            "<a href=\"#/on\">one=two</a> and a person=x",
            "<button data-confirm=\"Reboot?\" type=\"button\">",
        ] {
            assert_eq!(violations(good), Vec::<String>::new(), "{good}");
        }
    }

    #[test]
    fn templates_have_no_inline_script_but_the_theme_one_and_no_event_attributes() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("templates");
        let mut seen = std::collections::BTreeMap::new();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            let found = violations(&std::fs::read_to_string(&path).unwrap());
            seen.insert(name, found);
        }
        for (name, found) in &seen {
            let allowed: &[String] = if name == "app.html" {
                &["inline <script>".to_string()]
            } else {
                &[]
            };
            assert_eq!(
                found.as_slice(),
                allowed,
                "{name}: only the hashed theme script in app.html may be inline"
            );
        }
        assert!(seen.contains_key("app.html") && seen.contains_key("admin.html"));
    }
}
