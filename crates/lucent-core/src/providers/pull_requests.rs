//! The user's open pull requests on GitHub: their checks, replies nobody answered, and the reviews asked of them.
//! Read with Lucent's GitHub token, else through GitHub's own command-line tool (`gh`), whose sign-in is never read.

use serde_json::{Value, json};

use super::{accounts, api_poller, tools};
use crate::host::HostRef;
use crate::storage::secrets;

const QUERY: &str = r#"query {
  viewer { login }
  mine: search(query: "is:pr is:open draft:false archived:false author:@me sort:updated-desc", type: ISSUE, first: 20) { issueCount nodes { ...pr } }
  failed: search(query: "is:pr is:open draft:false archived:false author:@me status:failure", type: ISSUE, first: 0) { issueCount }
  review: search(query: "is:pr is:open draft:false archived:false review-requested:@me sort:updated-desc", type: ISSUE, first: 10) { issueCount nodes { ...pr } }
}
fragment pr on PullRequest {
  title url number updatedAt mergeable reviewDecision
  repository { name }
  author { login }
  comments(last: 5) { nodes { createdAt author { __typename login } } }
  reviews(last: 5) { nodes { submittedAt author { __typename login } } }
  commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
}"#;

pub fn read(host: &HostRef) -> Result<Value, String> {
    let answer = if let Some(token) = secrets::get(host.db(), "github_token") {
        tools::wait(async move {
            let r = api_poller::CLIENT.post("https://api.github.com/graphql").bearer_auth(token).json(&json!({ "query": QUERY })).send().await.map_err(|e| format!("network error: {e}"))?;
            let status = r.status();
            if !status.is_success() {
                return Err(format!("GitHub answered HTTP {}", status.as_u16()));
            }
            r.json::<Value>().await.map_err(|e| e.to_string())
        })??
    } else {
        match accounts::find_exe(&["gh.exe"]).filter(|_| host.settings().providers.use_local_cli_credentials) {
            Some(gh) => match from_gh(&gh)? {
                Some(v) => v,
                None => return Ok(json!({ "status": "setup" })),
            },
            None => return Ok(json!({ "status": "setup" })),
        }
    };
    parse(&answer).map(|data| json!({ "status": "ok", "data": data }))
}

/// None = gh is not signed in.
fn from_gh(gh: &std::path::Path) -> Result<Option<Value>, String> {
    let query = format!("query={QUERY}");
    let (_, out, err) = tools::cli(gh, &["api", "graphql", "-f", &query], 30)?;
    match serde_json::from_str(&out) {
        Ok(v) => Ok(Some(v)),
        Err(_) if err.contains("gh auth login") => Ok(None),
        Err(_) => Err(err.lines().next().unwrap_or("gh gave no answer").to_string()),
    }
}

/// GitHub's answer as the widget reads it. Pure.
fn parse(v: &Value) -> Result<Value, String> {
    let d = &v["data"];
    let count = |k: &str| d[k]["issueCount"].as_u64();
    let Some(open) = count("mine") else {
        return Err(v["errors"][0]["message"].as_str().or(v["message"].as_str()).unwrap_or("GitHub sent no pull requests").to_string());
    };
    let me = d["viewer"]["login"].as_str().unwrap_or("");
    // One the token may not read comes back as null, or empty.
    let rows = |k: &str| d[k]["nodes"].as_array().into_iter().flatten().filter(|p| p["url"].is_string()).map(|p| row(p, me)).collect::<Vec<Value>>();
    let mine = rows("mine");
    let replies = mine.iter().filter(|p| p["reply"] == true).count();
    Ok(json!({ "open": open, "failed": count("failed").unwrap_or(0), "replies": replies, "toReview": count("review").unwrap_or(0), "mine": mine, "review": rows("review") }))
}

fn row(p: &Value, me: &str) -> Value {
    let said = |list: &str, at: &str| {
        let nodes = p[list]["nodes"].as_array().cloned().unwrap_or_default();
        nodes.into_iter().filter(|c| c["author"]["__typename"] == "User").filter_map(|c| Some((c[at].as_str()?.to_string(), c["author"]["login"] == me))).collect::<Vec<_>>()
    };
    // The last person to speak is somebody else (bots do not count): a reply waits.
    let last = said("comments", "createdAt").into_iter().chain(said("reviews", "submittedAt")).max();
    let checks = match p["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"].as_str() {
        Some("SUCCESS") => Some("passed"),
        Some("FAILURE" | "ERROR") => Some("failed"),
        Some(_) => Some("running"),
        None => None,
    };
    json!({
        "title": p["title"],
        "url": p["url"],
        "repo": p["repository"]["name"],
        "author": p["author"]["login"],
        "checks": checks,
        "conflicts": p["mergeable"] == "CONFLICTING",
        "decision": p["reviewDecision"],
        "reply": last.is_some_and(|(_, mine)| !mine),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by(kind: &str, login: &str, at: &str) -> Value {
        json!({ "createdAt": at, "submittedAt": at, "author": { "__typename": kind, "login": login } })
    }

    fn pr(checks: Value, comments: Vec<Value>, reviews: Vec<Value>) -> Value {
        json!({ "title": "T", "url": "https://github.com/o/r/pull/1", "repository": { "name": "r" }, "author": { "login": "me" }, "mergeable": "CONFLICTING", "reviewDecision": "APPROVED",
            "comments": { "nodes": comments }, "reviews": { "nodes": reviews }, "commits": { "nodes": [{ "commit": { "statusCheckRollup": checks } }] } })
    }

    #[test]
    fn a_reply_waits_only_when_another_person_spoke_last() {
        let reply = |c, r| row(&pr(Value::Null, c, r), "me")["reply"] == true;
        assert!(reply(vec![by("User", "me", "2026-01-01"), by("User", "ann", "2026-01-02")], vec![]));
        assert!(!reply(vec![by("User", "ann", "2026-01-01"), by("User", "me", "2026-01-02")], vec![]));
        assert!(!reply(vec![by("User", "me", "2026-01-01"), by("Bot", "ci", "2026-01-03")], vec![]), "a bot is not a reply");
        assert!(reply(vec![by("User", "me", "2026-01-01")], vec![by("User", "ann", "2026-01-02")]), "a review is one");
        assert!(!reply(vec![], vec![]));
    }

    #[test]
    fn the_answer_becomes_counts_and_rows() {
        let mine = [pr(json!({ "state": "SUCCESS" }), vec![], vec![]), pr(json!({ "state": "ERROR" }), vec![by("User", "ann", "2026-01-02")], vec![]), pr(json!({ "state": "PENDING" }), vec![], vec![]), pr(Value::Null, vec![], vec![]), json!({}), Value::Null];
        let d = parse(&json!({ "data": { "viewer": { "login": "me" }, "mine": { "issueCount": 43, "nodes": mine }, "failed": { "issueCount": 3 }, "review": { "issueCount": 1, "nodes": [] } } })).unwrap();
        assert_eq!((&d["open"], &d["failed"], &d["replies"], &d["toReview"]), (&json!(43), &json!(3), &json!(1), &json!(1)));
        let checks: Vec<Option<&str>> = d["mine"].as_array().unwrap().iter().map(|p| p["checks"].as_str()).collect();
        assert_eq!(checks, [Some("passed"), Some("failed"), Some("running"), None]);
        assert_eq!((&d["mine"][0]["conflicts"], &d["mine"][0]["repo"]), (&json!(true), &json!("r")));
    }

    #[test]
    fn a_refusal_says_why() {
        assert_eq!(parse(&json!({ "errors": [{ "message": "Bad token" }] })).unwrap_err(), "Bad token");
        assert_eq!(parse(&json!({ "message": "Bad credentials" })).unwrap_err(), "Bad credentials");
    }

    /// Live check through this PC's gh. Counts only.
    #[test]
    #[ignore]
    fn live_pull_requests() {
        let v = from_gh(&accounts::find_exe(&["gh.exe"]).unwrap()).unwrap().expect("signed in");
        let d = parse(&v).unwrap();
        println!("open={} failed={} replies={} toReview={} rows={}", d["open"], d["failed"], d["replies"], d["toReview"], d["mine"].as_array().unwrap().len());
        assert!(d["open"].is_u64());
    }
}
