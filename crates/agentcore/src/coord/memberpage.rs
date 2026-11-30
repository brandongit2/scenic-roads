//! The build page on a member's port (docs/pool.md §10, The build page): the page is the lead's alone. A
//! member's broker or viewer refuses the page, its files and its data and asks from a page of its
//! own origin (or none: a browser's address bar): `the_leads`.
//!
//! Answered there still: `/api/live`, `/api/settings` and `/api/asked` asked by the lead's page from any origin it is served at
//! (CORS, `Coordinator::set_brokers`), the jobs' calls (a key), and `sw.js` (a device's worker from
//! when this Mac led updates from its own origin: the worker that ends it, web/buildpage/sw.js).

/// Whether `path` (a GET when `get`) on a member's port, from a page of its own origin, is the
/// build page's (its address, its files, its data, the owner's asks): the lead's, refused here.
pub fn the_leads(path: &str, get: bool, page_file: impl Fn(&str) -> bool) -> bool {
    if get {
        return match path {
            "/sw.js" => false,
            "/" | "/index.html" => true,
            p if p.strip_prefix('/').is_some_and(&page_file) => true,
            // (A job's spans and its page: the lead keeps them, crate::coord::jobspans.)
            p => p.starts_with("/api/job/") || p.starts_with("/job/"),
        };
    }
    match path.strip_prefix("/api/") {
        Some("live") => false,
        Some(n) => super::API.contains(&n),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_and_its_asks_are_the_leads_the_jobs_and_live_stay() {
        let file = |p: &str| ["", "index.html", "dash.js", "dash.css", "sw.js"].contains(&p);
        for p in ["/", "/index.html", "/dash.js", "/job/5-12", "/api/job/5-12"] {
            assert!(the_leads(p, true, file), "{p}");
        }
        for p in ["/sw.js", "/work/in/1/a", "/map/snapshot"] {
            assert!(!the_leads(p, true, file), "{p}");
        }
        for p in ["/api/swarm", "/api/pause", "/api/settings", "/api/hold", "/api/act"] {
            assert!(the_leads(p, false, file), "{p}");
        }
        for p in ["/api/live", "/api/nope", "/work/ask", "/work/beat", "/task/x"] {
            assert!(!the_leads(p, false, file), "{p}");
        }
    }
}
