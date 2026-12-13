//! `luchctl report [--keep-names] [--send] [--join <report id>] [--file <path>]... [what happened]`: luchd's Report
//! (ReportWith), the archive for a tester to hand over, and with --send its SendReport to the developers, the files
//! attached going with it; --join makes it part of a TV's report (PROTOCOL.md 6d, `luchctl reports tv`). `report <n>`
//! with a number stays the receivers' crash report n.

use std::io::{BufRead, IsTerminal, Write};

/// Whether `report ...` asks for a problem report rather than crash report n.
pub fn is_problem(rest: &[&str]) -> bool {
    rest.first().is_none_or(|w| w.parse::<usize>().is_err())
}

/// What `report` was asked for.
#[derive(Debug, Default, PartialEq)]
pub struct Args {
    pub keep: bool,
    pub send: bool,
    /// A TV's report id to join.
    pub join: Option<String>,
    /// Files to attach, as given.
    pub files: Vec<String>,
    /// What happened.
    pub text: String,
}

const USAGE: &str =
    "report [--keep-names] [--send] [--join <report id>] [--file <path>]... [what happened]";

/// `--keep-names`, `--send`, `--join <id>`, `--file <path>` (again for more) and the words of what happened.
pub fn args(rest: &[&str]) -> Result<Args, String> {
    let mut a = Args::default();
    let mut words = Vec::new();
    let mut it = rest.iter();
    while let Some(w) = it.next() {
        match *w {
            "--keep-names" => a.keep = true,
            "--send" => a.send = true,
            "--join" => {
                let id = it
                    .next()
                    .ok_or(format!("{USAGE}: --join needs a report id"))?;
                if !luch_proto::report_files::is_report_id(id) {
                    return Err(format!(
                        "--join takes a TV's report id (32 lowercase hex digits, `luchctl reports tv`), not {id}"
                    ));
                }
                a.join = Some(id.to_string());
            }
            "--file" => a.files.push(
                it.next()
                    .ok_or(format!("{USAGE}: --file needs a path"))?
                    .to_string(),
            ),
            f if f.starts_with("--") => return Err(format!("{USAGE}, not {f}")),
            w => words.push(w),
        }
    }
    a.text = words.join(" ");
    Ok(a)
}

/// ReportWith's options: the report to join and the files, as absolute paths.
pub fn options(a: &Args) -> Result<String, String> {
    let mut files = Vec::new();
    for f in &a.files {
        let p = std::fs::canonicalize(f).map_err(|e| format!("{f}: {e}"))?;
        files.push(p.to_string_lossy().into_owned());
    }
    let mut v = serde_json::json!({"files": files});
    // Made to be sent at once: luchd keeps it out of Downloads and, when it cannot go now, sends it by itself later.
    if a.send {
        v["send"] = serde_json::json!(true);
    }
    if let Some(r) = &a.join {
        v["report"] = serde_json::json!(r);
    }
    Ok(v.to_string())
}

/// What happened, asked on a terminal; nothing otherwise (a script gives it as words).
pub fn ask() -> String {
    if !std::io::stdin().is_terminal() {
        return String::new();
    }
    print!("What happened? (Enter to skip) ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    line.trim().to_string()
}

/// Report's answer for a person: the file first (a script takes the first line), then what to do with it.
pub fn lines(json: &str, keep: bool) -> String {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    let mut out = format!("{}\n", v["path"].as_str().unwrap_or(""));
    for n in v["notes"].as_array().into_iter().flatten() {
        out += &format!("  {}\n", n.as_str().unwrap_or(""));
    }
    if !keep {
        out += "addresses and names are replaced in it (--keep-names keeps them)\n";
    }
    out += "for a chat:\n";
    for l in v["description"].as_str().unwrap_or("").lines() {
        out += &format!("  {l}\n");
    }
    out += &format!(
        "an issue, filled in (attach the file to it):\n  {}\n",
        v["issue"].as_str().unwrap_or("")
    );
    out
}

/// SendReport's answer: the number to tell, and the files that did not go and why; or that luchd keeps it and sends
/// it by itself once the server can be reached.
pub fn sent(json: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    if v["queued"] == true {
        return format!(
            "not sent yet ({}): luchd keeps it and sends it by itself as soon as the server can be reached\n",
            v["why"].as_str().unwrap_or("?")
        );
    }
    let mut out = format!(
        "sent: report number {} (tell it to us if you write in the chat)\n",
        v["number"].as_str().unwrap_or("?")
    );
    for f in v["files"].as_array().into_iter().flatten() {
        if f["sent"] != true {
            out += &format!(
                "  {} did not go ({}): hand it over if we ask\n",
                f["title"].as_str().or(f["name"].as_str()).unwrap_or("?"),
                f["error"].as_str().unwrap_or("?")
            );
        }
    }
    out
}

/// TvReports' answer: the TVs whose person is reporting a problem now, to join with --join.
pub fn tv_reports(json: &str) -> String {
    let all: Vec<serde_json::Value> = serde_json::from_str(json).unwrap_or_default();
    if all.is_empty() {
        return "no TV is reporting a problem now\n".into();
    }
    all.iter()
        .map(|r| {
            format!(
                "{} {}: luchctl report --join {} [--file <path>]... [--send] [what happened]\n",
                r["number"].as_str().unwrap_or("?"),
                r["name"].as_str().unwrap_or("?"),
                r["report"].as_str().unwrap_or("?"),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_a_crash_report_anything_else_a_problem() {
        assert!(is_problem(&[]));
        assert!(is_problem(&["--keep-names"]));
        assert!(is_problem(&["HEVC", "stutters"]));
        assert!(!is_problem(&["2"]));
        assert!(!is_problem(&["2", "open"]));
    }

    #[test]
    fn the_words_are_what_happened() {
        assert_eq!(
            args(&["HEVC", "--keep-names", "stutters"]),
            Ok(Args {
                keep: true,
                text: "HEVC stutters".into(),
                ..Args::default()
            })
        );
        assert_eq!(
            args(&["--send", "x"]),
            Ok(Args {
                send: true,
                text: "x".into(),
                ..Args::default()
            })
        );
        assert_eq!(args(&[]), Ok(Args::default()));
        assert!(args(&["--keep"]).is_err());
    }

    #[test]
    fn join_and_files() {
        let id = "0123456789abcdef0123456789abcdef";
        let a = args(&[
            "--join", id, "--file", "a.mp4", "picture", "--file", "/b.png", "froze",
        ])
        .unwrap();
        assert_eq!(a.join.as_deref(), Some(id));
        assert_eq!(a.files, ["a.mp4", "/b.png"]);
        assert_eq!(a.text, "picture froze");
        assert!(args(&["--join", "LUCH-01234567"]).is_err());
        assert!(args(&["--join"]).is_err());
        assert!(args(&["--file"]).is_err());
        let me = std::env::current_exe().unwrap();
        let o: serde_json::Value = serde_json::from_str(
            &options(&Args {
                join: Some(id.into()),
                files: vec![me.to_string_lossy().into()],
                ..Args::default()
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(o["report"], id);
        assert!(o["files"][0].as_str().unwrap().starts_with('/'));
        assert!(options(&Args {
            files: vec!["/no/such/file".into()],
            ..Args::default()
        })
        .is_err());
        assert_eq!(
            tv_reports(&serde_json::json!([{"number": "LUCH-01234567", "name": "Living room TV",
                "report": id}]).to_string()),
            format!("LUCH-01234567 Living room TV: luchctl report --join {id} [--file <path>]... [--send] [what happened]\n")
        );
        assert_eq!(tv_reports("[]"), "no TV is reporting a problem now\n");
    }

    #[test]
    fn the_file_comes_first() {
        let json = serde_json::json!({"path": "/tmp/Downloads/Luch-report-2026-01-02-0304.zip",
            "description": "What happened: x\nReport: Luch-report-2026-01-02-0304.zip",
            "issue": "https://example.org/new?title=x", "notes": ["Receiver 2: no log, it is off or away"]});
        assert_eq!(
            lines(&json.to_string(), false),
            "/tmp/Downloads/Luch-report-2026-01-02-0304.zip\n  Receiver 2: no log, it is off or away\n\
             addresses and names are replaced in it (--keep-names keeps them)\nfor a chat:\n  What happened: x\n  \
             Report: Luch-report-2026-01-02-0304.zip\nan issue, filled in (attach the file to it):\n  \
             https://example.org/new?title=x\n"
        );
    }

    #[test]
    fn sent_says_the_number_and_the_files_that_did_not_go() {
        assert_eq!(
            sent(
                r#"{"number":"LUCH-7F3C0A1B","event_id":"aa","files":[{"name":"a.zip","sent":true}],"not_sent":[]}"#
            ),
            "sent: report number LUCH-7F3C0A1B (tell it to us if you write in the chat)\n"
        );
        assert_eq!(
            sent(r#"{"number":"LUCH-7F3C0A1B","files":[{"name":"a.mp4","title":"a b.mp4","sent":false,
                     "error":"the server refused it: file_too_large (HTTP 413)"},{"name":"r.zip","sent":true}]}"#),
            "sent: report number LUCH-7F3C0A1B (tell it to us if you write in the chat)\n  \
             a b.mp4 did not go (the server refused it: file_too_large (HTTP 413)): hand it over if we ask\n"
        );
        assert_eq!(
            sent(r#"{"queued":true,"why":"cannot reach the developers' server","number":"LUCH-7F3C0A1B"}"#),
            "not sent yet (cannot reach the developers' server): luchd keeps it and sends it by itself as soon as \
             the server can be reached\n"
        );
    }
}
