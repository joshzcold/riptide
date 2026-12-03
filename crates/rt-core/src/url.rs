use std::collections::BTreeMap;

pub const DEFAULT_SEARCH_ENGINE: &str = "https://duckduckgo.com/?q={}";
pub const DEFAULT_START_PAGE: &str = "https://start.duckduckgo.com/";

const KNOWN_SCHEMES: &[&str] = &[
    "http",
    "https",
    "file",
    "about",
    "data",
    "chrome",
    "view-source",
    "ftp",
    "blob",
];

/// Turn `:open` input into a URL: explicit URLs pass through, things that look
/// like hosts get `https://`, and anything else becomes a search. A first word
/// naming an engine in `engines` (e.g. `g rust`) picks that engine; otherwise
/// the `DEFAULT` entry is used.
pub fn fuzzy_url(input: &str, engines: &BTreeMap<String, String>) -> String {
    fuzzy_url_with(input, engines, "naive", false)
}

/// [`fuzzy_url`] with `url.auto_search` (`naive`, `schemeless` or `never`)
/// and `url.open_base_url`.
pub fn fuzzy_url_with(
    input: &str,
    engines: &BTreeMap<String, String>,
    auto_search: &str,
    open_base_url: bool,
) -> String {
    let input = input.trim();
    if has_known_scheme(input) {
        return input.to_string();
    }
    if open_base_url
        && input != "DEFAULT"
        && let Some(engine) = engines.get(input)
        && let Some((origin, _)) = split_origin(engine)
    {
        return format!("{origin}/");
    }
    let keyword = input
        .split_once(char::is_whitespace)
        .is_some_and(|(name, _)| name != "DEFAULT" && engines.contains_key(name));
    let as_url = |input: &str| {
        let scheme = if is_local(input) { "http" } else { "https" };
        format!("{scheme}://{input}")
    };
    match auto_search {
        "never" if !keyword => return as_url(input),
        "schemeless" => {}
        _ if !input.contains(char::is_whitespace) && looks_like_host(input) => {
            return as_url(input);
        }
        _ => {}
    }
    let (engine, query) = match input.split_once(char::is_whitespace) {
        Some((name, rest)) if name != "DEFAULT" && engines.contains_key(name) => {
            (&engines[name], rest.trim())
        }
        _ => match engines.get("DEFAULT") {
            Some(engine) => (engine, input),
            None => return format!("https://{input}"),
        },
    };
    engine.replace("{}", &encode_query(query))
}

fn has_known_scheme(input: &str) -> bool {
    match input.split_once(':') {
        Some((scheme, rest)) => {
            let scheme = scheme.to_ascii_lowercase();
            KNOWN_SCHEMES.contains(&scheme.as_str())
                || (rest.starts_with("//") && is_valid_scheme(&scheme))
        }
        None => false,
    }
}

fn is_valid_scheme(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Split `scheme://authority` from the rest (path, query and fragment).
fn split_origin(url: &str) -> Option<(&str, &str)> {
    let start = url.find("://")? + 3;
    let end = url[start..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| start + i);
    Some((&url[..end], &url[end..]))
}

/// One level up: drop the query and fragment, then the last path segment.
/// `None` at the site's root.
pub fn up(url: &str) -> Option<String> {
    let (origin, rest) = split_origin(url)?;
    let path = rest.split(['?', '#']).next().unwrap_or_default();
    if path.len() < rest.len() {
        return Some(format!("{origin}{path}"));
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let parent = &trimmed[..trimmed.rfind('/').unwrap_or(0) + 1];
    Some(format!("{origin}{parent}"))
}

/// Add `delta` to the last number in the path or query, keeping leading zeros.
pub fn increment(url: &str, delta: i64) -> Option<String> {
    increment_in(url, delta, &["path", "query"])
}

/// Byte ranges of a URL's `host`, `port`, `path`, `query` and `anchor`.
fn segments(url: &str) -> Option<Vec<(&'static str, std::ops::Range<usize>)>> {
    let authority_start = url.find("://")? + 3;
    let authority_end = url[authority_start..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| authority_start + i);
    let host_start = url[authority_start..authority_end]
        .rfind('@')
        .map_or(authority_start, |i| authority_start + i + 1);
    let (host_end, port) = match url[host_start..authority_end].rfind(':') {
        Some(i) => (host_start + i, host_start + i + 1..authority_end),
        None => (authority_end, authority_end..authority_end),
    };
    let anchor_start = url.find('#').map_or(url.len(), |i| i + 1);
    let query_end = url.find('#').unwrap_or(url.len());
    let query_start = url[..query_end].find('?').map_or(query_end, |i| i + 1);
    let path_end = url[..query_end].find('?').unwrap_or(query_end);
    Some(vec![
        ("host", host_start..host_end),
        ("port", port),
        ("path", authority_end..path_end),
        ("query", query_start..query_end),
        ("anchor", anchor_start..url.len()),
    ])
}

/// [`increment`], changing the last number in the URL parts named in
/// `allowed` (`url.incdec_segments`).
pub fn increment_in(url: &str, delta: i64, allowed: &[&str]) -> Option<String> {
    let segments = segments(url)?;
    let (start, end) = segments
        .iter()
        .rev()
        .filter(|(name, _)| allowed.contains(name))
        .find_map(|(_, range)| {
            let part = &url[range.clone()];
            let end = part.rfind(|c: char| c.is_ascii_digit())? + 1;
            let start = part[..end]
                .rfind(|c: char| !c.is_ascii_digit())
                .map_or(0, |i| i + 1);
            Some((range.start + start, range.start + end))
        })?;
    let number = &url[start..end];
    let value = number.parse::<i64>().ok()?.checked_add(delta)?;
    if value < 0 {
        return None;
    }
    let width = if number.starts_with('0') {
        number.len()
    } else {
        0
    };
    Some(format!("{}{value:0width$}{}", &url[..start], &url[end..]))
}

/// `*` matches any run of characters.
/// `url` without the query parameters named in `ignored` (e.g. `utm_source`),
/// for `url.yank_ignored_parameters`. Everything else is kept as written.
pub fn strip_params(url: &str, ignored: &[String]) -> String {
    let (before_fragment, fragment) = match url.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (url, None),
    };
    let Some((base, query)) = before_fragment.split_once('?') else {
        return url.to_string();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            let name = pair.split_once('=').map_or(*pair, |(n, _)| n);
            !pair.is_empty() && !ignored.iter().any(|i| i == name)
        })
        .collect();
    let mut out = base.to_string();
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    if let Some(fragment) = fragment {
        out.push('#');
        out.push_str(fragment);
    }
    out
}

pub fn glob(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    let (first, rest) = parts.split_first().expect("split yields at least one part");
    let Some(mut text) = text.strip_prefix(first) else {
        return false;
    };
    let Some((last, middle)) = rest.split_last() else {
        return text.is_empty();
    };
    for part in middle {
        match text.find(part) {
            Some(i) => text = &text[i + part.len()..],
            None => return false,
        }
    }
    text.ends_with(last)
}

/// Whether `url` matches a URL pattern, as qutebrowser and Chrome extensions
/// write them: `<all_urls>`, `scheme://host/path` (scheme `*` is http or
/// https, host `*.example.com` includes example.com, a missing path means any
/// path), or just a host such as `example.com` or `*.example.com`.
pub fn pattern_matches(pattern: &str, url: &str) -> bool {
    if pattern == "<all_urls>" {
        return ["http://", "https://", "file://"]
            .iter()
            .any(|s| url.starts_with(s));
    }
    let (scheme, rest) = pattern.split_once("://").unwrap_or(("*", pattern));
    let Some((url_scheme, url_rest)) = url.split_once("://") else {
        return false;
    };
    let scheme_ok = match scheme {
        "*" => matches!(url_scheme, "http" | "https"),
        s => s == url_scheme,
    };
    let (host, path) = rest.split_once('/').unwrap_or((rest, "*"));
    let (url_host, url_path) = url_rest.split_once('/').unwrap_or((url_rest, ""));
    let url_host = url_host.rsplit_once('@').map_or(url_host, |(_, h)| h);
    // A pattern with a port (as saved from an origin) must match it too.
    let url_host = if host.contains(':') {
        url_host
    } else {
        url_host.split(':').next().unwrap_or_default()
    };
    let host_ok = match host {
        "*" => true,
        h => match h.strip_prefix("*.") {
            Some(domain) => url_host == domain || url_host.ends_with(&format!(".{domain}")),
            None => url_host == h,
        },
    };
    scheme_ok && host_ok && glob(path, url_path)
}

/// The host name of a URL, without user info or port; empty if it has none.
/// `scheme://host[:port]/` for an http(s) URL, as Chromium's per-site
/// content settings take it; `None` for anything else.
pub fn origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme, "http" | "https") {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
    (!authority.is_empty()).then(|| format!("{scheme}://{authority}/"))
}

/// Whether `url`'s scheme is one only another program can open (mailto:,
/// magnet:, zoommtg:), as opposed to one a tab can show.
pub fn is_external_scheme(url: &str) -> bool {
    const SHOWN: &[&str] = &[
        "http",
        "https",
        "file",
        "data",
        "blob",
        "about",
        "javascript",
        "riptide",
        "chrome",
        "chrome-extension",
        "devtools",
        "view-source",
        "filesystem",
    ];
    match url.split_once(':') {
        Some((scheme, _)) => {
            let scheme = scheme.to_ascii_lowercase();
            !scheme.is_empty()
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
                && !SHOWN.contains(&scheme.as_str())
        }
        None => false,
    }
}

/// `content.headers.referer`: whether a request to `url` may carry
/// `referrer`. `always`, `never`, or `same-domain`: hosts of the same site,
/// such as `mail.google.com` and `chat.google.com`.
pub fn keep_referrer(policy: &str, referrer: &str, url: &str) -> bool {
    match policy {
        "always" => true,
        "never" => false,
        _ => {
            let (a, b) = (host(referrer).to_lowercase(), host(url).to_lowercase());
            !a.is_empty() && same_site(&a, &b)
        }
    }
}

/// Whether hosts `a` and `b` are the same site (`www.example.com` and
/// `ads.example.com`), as Chromium groups frames into processes.
pub fn same_site(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let ip = |h: &str| {
        h.trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok()
    };
    if ip(a) || ip(b) {
        return false;
    }
    match (psl::domain_str(a), psl::domain_str(b)) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    }
}

pub fn host(url: &str) -> &str {
    let Some((_, rest)) = url.split_once("://") else {
        return "";
    };
    let authority = host_of(rest);
    authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
}

fn host_of(input: &str) -> &str {
    let end = input.find(['/', '?', '#']).unwrap_or(input.len());
    let authority = &input[..end];
    match authority.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => authority,
    }
}

fn is_local(input: &str) -> bool {
    let host = host_of(input);
    host == "localhost"
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_private())
}

fn looks_like_host(input: &str) -> bool {
    let host = host_of(input);
    if host == "localhost" || host.parse::<std::net::Ipv4Addr>().is_ok() {
        return true;
    }
    let mut labels = host.split('.');
    let tld = labels.next_back().unwrap_or_default();
    host.contains('.')
        && host
            .split('.')
            .all(|l| !l.is_empty() && l.chars().all(|c| c.is_alphanumeric() || c == '-'))
        && tld.len() >= 2
        && tld.chars().all(char::is_alphabetic)
}

/// Encode text for a URL's query string (spaces become `+`).
pub fn encode_query(query: &str) -> String {
    let mut out = String::with_capacity(query.len());
    for byte in query.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// A `file://` URL for `:open` text naming a file or folder that exists: an
/// absolute path, `~/…`, or on Windows `C:\…` or `\\server\share\…`.
pub fn local_file_url(input: &str, home: Option<&std::path::Path>) -> Option<String> {
    let path = local_path(input.trim(), home, cfg!(windows))?;
    std::path::Path::new(&path)
        .exists()
        .then(|| path_to_file_url(&path, cfg!(windows)))
}

/// The path `input` names, with `~` expanded, if it's absolute.
pub(crate) fn local_path(
    input: &str,
    home: Option<&std::path::Path>,
    windows: bool,
) -> Option<String> {
    let tilde = input
        .strip_prefix("~/")
        .or_else(|| input.strip_prefix("~\\").filter(|_| windows));
    if let Some(rest) = tilde {
        return Some(home?.join(rest).to_string_lossy().into_owned());
    }
    let bytes = input.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let absolute = if windows {
        drive || input.starts_with("\\\\")
    } else {
        input.starts_with('/')
    };
    absolute.then(|| input.to_string())
}

/// `C:\a b\x.html` as `file:///C:/a%20b/x.html`; `/tmp/x` as `file:///tmp/x`.
pub(crate) fn path_to_file_url(path: &str, windows: bool) -> String {
    let path = if windows {
        path.replace('\\', "/")
    } else {
        path.to_string()
    };
    // A UNC path's server is the URL's host.
    if windows && let Some(unc) = path.strip_prefix("//") {
        return format!("file://{}", encode_path(unc));
    }
    let slash = if path.starts_with('/') { "" } else { "/" };
    format!("file://{slash}{}", encode_path(&path))
}

fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        match c {
            ' ' | '%' | '#' | '?' | '"' | '<' | '>' | '`' | '{' | '}' => {
                let mut buf = [0; 4];
                for byte in c.encode_utf8(&mut buf).bytes() {
                    out.push_str(&format!("%{byte:02X}"));
                }
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_paths_become_file_urls() {
        let home = std::path::Path::new("/home/u");
        let url = |input: &str, windows| {
            local_path(input, Some(home), windows).map(|p| path_to_file_url(&p, windows))
        };
        assert_eq!(
            url("/tmp/a b#1.html", false).as_deref(),
            Some("file:///tmp/a%20b%231.html")
        );
        let in_home = path_to_file_url(&home.join("x.html").to_string_lossy(), false);
        assert_eq!(url("~/x.html", false), Some(in_home));
        assert_eq!(url("example.com/x", false), None);
        assert_eq!(url("C:\\x.html", false), None, "not a path on Linux");
        assert_eq!(
            url("C:\\Users\\u\\a b.html", true).as_deref(),
            Some("file:///C:/Users/u/a%20b.html")
        );
        assert_eq!(url("d:/x", true).as_deref(), Some("file:///d:/x"));
        assert_eq!(
            url("\\\\server\\share\\x.html", true).as_deref(),
            Some("file://server/share/x.html")
        );
        assert_eq!(url("/tmp/x", true), None, "no drive on Windows");
    }

    #[test]
    fn existing_files_open_as_files() {
        let file = std::env::temp_dir().join(format!("rt-local-url-{}.html", std::process::id()));
        std::fs::write(&file, "").unwrap();
        let path = file.to_string_lossy().into_owned();
        let url = local_file_url(&path, None).unwrap();
        assert!(
            url.starts_with("file:///") && url.ends_with(".html"),
            "{url}"
        );
        std::fs::remove_file(&file).unwrap();
        assert_eq!(local_file_url(&path, None), None, "gone");
    }

    #[test]
    fn external_schemes() {
        assert!(is_external_scheme("mailto:a@b.example"));
        assert!(is_external_scheme("magnet:?xt=urn:btih:x"));
        assert!(is_external_scheme("zoommtg://zoom.us/join"));
        assert!(!is_external_scheme("https://example.com/"));
        assert!(!is_external_scheme("riptide://help/"));
        assert!(!is_external_scheme("about:blank"));
        assert!(!is_external_scheme("javascript:void(0)"));
        assert!(!is_external_scheme("not a url"));
    }

    #[test]
    fn same_site_follows_the_public_suffix_list() {
        assert!(same_site("www.example.com", "ads.example.com"));
        assert!(same_site("example.com", "a.b.example.com"));
        assert!(!same_site("example.com", "badexample.com"));
        assert!(same_site("a.example.co.uk", "b.example.co.uk"));
        assert!(!same_site("one.co.uk", "two.co.uk"));
        assert!(!same_site("127.0.0.1", "localhost"));
        assert!(same_site("127.0.0.1", "127.0.0.1"));
        assert!(!same_site("10.0.0.1", "10.0.0.2"));
    }

    #[test]
    fn referrers_by_policy() {
        let page = "https://news.example.com/story";
        assert!(keep_referrer(
            "same-domain",
            page,
            "https://news.example.com/img.png"
        ));
        assert!(keep_referrer("same-domain", page, "https://example.com/"));
        assert!(keep_referrer(
            "same-domain",
            page,
            "https://cdn.news.example.com/a.js"
        ));
        assert!(!keep_referrer(
            "same-domain",
            page,
            "https://tracker.test/pixel"
        ));
        assert!(!keep_referrer(
            "same-domain",
            page,
            "https://badexample.com/"
        ));
        assert!(keep_referrer(
            "same-domain",
            "https://mail.google.com/mail/u/0/",
            "https://chat.google.com/u/0/api/a"
        ));
        assert!(keep_referrer("always", page, "https://tracker.test/"));
        assert!(!keep_referrer("never", page, "https://news.example.com/"));
    }

    #[test]
    fn url_patterns() {
        assert!(pattern_matches(
            "*://*.example.com/news/*",
            "https://www.example.com/news/x"
        ));
        assert!(pattern_matches(
            "*://*.example.com/news/*",
            "http://example.com/news/"
        ));
        assert!(!pattern_matches(
            "*://*.example.com/news/*",
            "https://badexample.com/news/x"
        ));
        assert!(pattern_matches(
            "https://meet.example.com",
            "https://meet.example.com/room/1"
        ));
        assert!(!pattern_matches(
            "https://meet.example.com",
            "http://meet.example.com/"
        ));
        assert!(pattern_matches("example.com", "https://example.com:8443/"));
        assert!(pattern_matches(
            "http://127.0.0.1:8080",
            "http://127.0.0.1:8080/a"
        ));
        assert!(!pattern_matches(
            "http://127.0.0.1:8080",
            "http://127.0.0.1:9090/a"
        ));
        assert!(!pattern_matches("example.com", "https://www.example.com/"));
        assert!(pattern_matches("*.example.com", "https://www.example.com/"));
        assert!(pattern_matches("<all_urls>", "file:///tmp/x"));
        assert!(!pattern_matches("example.com", "about:blank"));
    }

    #[test]
    fn going_up() {
        assert_eq!(
            up("https://x.org/a/b/c").as_deref(),
            Some("https://x.org/a/b/")
        );
        assert_eq!(
            up("https://x.org/a/b/").as_deref(),
            Some("https://x.org/a/")
        );
        assert_eq!(
            up("https://x.org/a?q=1#f").as_deref(),
            Some("https://x.org/a")
        );
        assert_eq!(up("https://x.org/a").as_deref(), Some("https://x.org/"));
        assert_eq!(up("https://x.org/"), None);
        assert_eq!(up("https://x.org"), None);
        assert_eq!(up("about:blank"), None);
    }

    #[test]
    fn incrementing() {
        assert_eq!(
            increment("https://x.org/page/9", 1).as_deref(),
            Some("https://x.org/page/10")
        );
        assert_eq!(
            increment("https://x.org/img007.png", 1).as_deref(),
            Some("https://x.org/img008.png")
        );
        assert_eq!(
            increment("https://x.org/p?page=2&x=a#s3", -1).as_deref(),
            Some("https://x.org/p?page=1&x=a#s3")
        );
        assert_eq!(
            increment("https://x2.org/a", 1),
            None,
            "the host isn't touched"
        );
        assert_eq!(increment("https://x.org/p0", -1), None);
    }

    #[test]
    fn hosts() {
        assert_eq!(
            host("https://user:pw@www.example.com:8443/a?b#c"),
            "www.example.com"
        );
        assert_eq!(host("http://localhost/"), "localhost");
        assert_eq!(host("about:blank"), "");
        assert_eq!(host("file:///tmp/x"), "");
    }

    fn engines() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("DEFAULT".to_string(), DEFAULT_SEARCH_ENGINE.to_string()),
            (
                "w".to_string(),
                "https://en.wikipedia.org/w/index.php?search={}".to_string(),
            ),
        ])
    }

    fn fuzzy(input: &str) -> String {
        fuzzy_url(input, &engines())
    }

    #[test]
    fn engine_keywords() {
        assert_eq!(
            fuzzy("w rust lang"),
            "https://en.wikipedia.org/w/index.php?search=rust+lang"
        );
        // A lone keyword is a search for that word, not an empty engine query.
        assert_eq!(fuzzy("w"), "https://duckduckgo.com/?q=w");
        assert_eq!(fuzzy("DEFAULT x"), "https://duckduckgo.com/?q=DEFAULT+x");
    }

    #[test]
    fn passes_through_urls() {
        assert_eq!(fuzzy("https://example.com/a?b"), "https://example.com/a?b");
        assert_eq!(fuzzy("about:blank"), "about:blank");
        assert_eq!(fuzzy("file:///tmp/x.html"), "file:///tmp/x.html");
        assert_eq!(fuzzy("gopher://x.org"), "gopher://x.org");
    }

    #[test]
    fn adds_scheme_to_hosts() {
        assert_eq!(fuzzy("example.com"), "https://example.com");
        assert_eq!(
            fuzzy("example.com:8080/path"),
            "https://example.com:8080/path"
        );
        assert_eq!(fuzzy("localhost:3000"), "http://localhost:3000");
        assert_eq!(fuzzy("192.168.1.1"), "http://192.168.1.1");
        assert_eq!(fuzzy("8.8.8.8"), "https://8.8.8.8");
    }

    #[test]
    fn searches_everything_else() {
        assert_eq!(fuzzy("rust lang"), "https://duckduckgo.com/?q=rust+lang");
        assert_eq!(fuzzy("c++"), "https://duckduckgo.com/?q=c%2B%2B");
        assert_eq!(fuzzy("v1.2"), "https://duckduckgo.com/?q=v1.2");
        assert_eq!(fuzzy("hello"), "https://duckduckgo.com/?q=hello");
    }

    #[test]
    fn strips_tracking_parameters() {
        let ignored: Vec<String> = ["utm_source", "ref"].map(String::from).to_vec();
        let strip = |u| strip_params(u, &ignored);
        assert_eq!(
            strip("https://x.org/a?utm_source=tw&id=3&ref=hn#top"),
            "https://x.org/a?id=3#top"
        );
        assert_eq!(strip("https://x.org/a?utm_source=tw"), "https://x.org/a");
        assert_eq!(strip("https://x.org/a?id=3"), "https://x.org/a?id=3");
        assert_eq!(
            strip("https://x.org/a#utm_source=x"),
            "https://x.org/a#utm_source=x"
        );
        assert_eq!(
            strip("https://x.org/a?flag&utm_source"),
            "https://x.org/a?flag"
        );
    }

    #[test]
    fn origins() {
        assert_eq!(
            origin("https://a.example.com:8443/x?y#z").unwrap(),
            "https://a.example.com:8443/"
        );
        assert_eq!(origin("http://user:pw@b.org").unwrap(), "http://b.org/");
        assert_eq!(origin("file:///tmp/x.html"), None);
        assert_eq!(origin("about:blank"), None);
    }

    #[test]
    fn auto_search_modes() {
        let engines: BTreeMap<String, String> = [
            ("DEFAULT".to_string(), "https://ddg.co/?q={}".to_string()),
            (
                "g".to_string(),
                "https://google.com/search?q={}".to_string(),
            ),
        ]
        .into();
        let open = |text, mode, base| fuzzy_url_with(text, &engines, mode, base);
        assert_eq!(open("example.com", "naive", false), "https://example.com");
        assert_eq!(
            open("example.com", "schemeless", false),
            "https://ddg.co/?q=example.com"
        );
        assert_eq!(
            open("https://example.com", "schemeless", false),
            "https://example.com"
        );
        assert_eq!(open("rust book", "never", false), "https://rust book");
        assert_eq!(
            open("g rust", "never", false),
            "https://google.com/search?q=rust"
        );
        assert_eq!(open("g", "naive", true), "https://google.com/");
        assert_eq!(open("g", "naive", false), "https://ddg.co/?q=g");
    }

    #[test]
    fn increment_chooses_segments() {
        let url = "https://cdn2.x.org:8080/page/3?n=7#s9";
        assert_eq!(
            increment_in(url, 1, &["path", "query"]).unwrap(),
            "https://cdn2.x.org:8080/page/3?n=8#s9"
        );
        assert_eq!(
            increment_in(url, 1, &["path"]).unwrap(),
            "https://cdn2.x.org:8080/page/4?n=7#s9"
        );
        assert_eq!(
            increment_in(url, 1, &["anchor"]).unwrap(),
            "https://cdn2.x.org:8080/page/3?n=7#s10"
        );
        assert_eq!(
            increment_in(url, 1, &["host"]).unwrap(),
            "https://cdn3.x.org:8080/page/3?n=7#s9"
        );
        assert_eq!(
            increment_in(url, -1, &["port"]).unwrap(),
            "https://cdn2.x.org:8079/page/3?n=7#s9"
        );
        assert_eq!(increment_in("https://x.org/a", 1, &["path"]), None);
    }
}
