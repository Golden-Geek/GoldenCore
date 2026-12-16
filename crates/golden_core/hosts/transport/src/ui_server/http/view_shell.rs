use std::sync::LazyLock;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

use super::{HttpResponse, write_response};

const SCRIPT: &str = include_str!("view_shell.js");
const STYLE: &str = "body{margin:0;padding:1rem;font:14px system-ui;color:#eee;background:#1f2021}pre{font:inherit;margin:0;white-space:pre-wrap;overflow-wrap:anywhere}";

pub(super) fn write_shell(response: &mut HttpResponse<'_>) -> std::io::Result<()> {
    static SHELL: LazyLock<(String, String)> = LazyLock::new(|| {
        // HTML parsing normalizes line endings before CSP hashes an inline script.
        let body_script = SCRIPT.replace("\r\n", "\n");
        let script = STANDARD.encode(Sha256::digest(body_script.as_bytes()));
        let style = STANDARD.encode(Sha256::digest(STYLE.as_bytes()));
        let policy = format!(
            "sandbox allow-scripts; default-src 'none'; script-src 'sha256-{script}' blob:; worker-src blob:; style-src 'sha256-{style}'; connect-src 'none'; form-action 'none'; base-uri 'none'"
        );
        let body = format!(
            "<!doctype html><meta charset=utf-8><title>Extension view</title><style>{STYLE}</style><pre id=output role=status></pre><script>{body_script}</script>"
        );
        (policy, body)
    });
    response.content_security_policy = Some(SHELL.0.clone());
    write_response(response, "200 OK", "text/html; charset=utf-8", SHELL.1.as_bytes())
}
