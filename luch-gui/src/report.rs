//! "Report a problem": the person's Send makes the report (`ReportWith`, made to be sent) and sends it at once
//! (`SendReport`); only a build that sends nothing leaves the file for the person to hand over.

/// The file `Report` wrote.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Written {
    pub path: String,
    /// This build has an address to send reports to.
    pub can_send: bool,
}

impl Written {
    pub fn parse(json: &str) -> Written {
        let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        Written {
            path: v["path"].as_str().unwrap_or_default().into(),
            can_send: v["can_send"] == true,
        }
    }
}

/// What `SendReport` answered: in, with the number to quote and the files that did not go; or kept by luchd to go
/// by itself (no connection now).
pub fn sent(json: &str) -> Report {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    if v["queued"] == true {
        return Report::Queued;
    }
    let not_sent = v["not_sent"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| n.as_str().map(String::from))
        .collect();
    Report::Sent(v["number"].as_str().unwrap_or_default().into(), not_sent)
}

/// ReportWith's options: the files attached and the TV's report it joins; made to be sent at once.
pub fn options(files: &[String], join: Option<&str>) -> String {
    let mut v = serde_json::json!({"files": files, "send": true});
    if let Some(r) = join {
        v["report"] = serde_json::json!(r);
    }
    v.to_string()
}

#[derive(Clone, Debug, PartialEq)]
pub enum Report {
    Writing,
    Written(Written),
    Sending(Written),
    /// The number, and the files that did not go.
    Sent(String, Vec<String>),
    /// Not delivered yet: luchd keeps it and sends it by itself.
    Queued,
    /// With luchd's words.
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_luchd_answers() {
        let w = Written::parse(r#"{"path":"/home/a/Downloads/r.zip","can_send":true,"notes":[]}"#);
        assert_eq!(
            (w.path.as_str(), w.can_send),
            ("/home/a/Downloads/r.zip", true)
        );
        assert_eq!(
            sent(r#"{"number":"LUCH-1A2B3C4D","not_sent":["a.mp4"]}"#),
            Report::Sent("LUCH-1A2B3C4D".to_string(), vec!["a.mp4".to_string()])
        );
        assert_eq!(
            sent(r#"{"number":"LUCH-1A2B3C4D"}"#),
            Report::Sent("LUCH-1A2B3C4D".to_string(), Vec::new())
        );
        assert_eq!(
            sent(r#"{"queued":true,"why":"cannot reach","number":"LUCH-1A2B3C4D"}"#),
            Report::Queued
        );
        assert_eq!(options(&[], None), r#"{"files":[],"send":true}"#);
        assert_eq!(
            options(&["/a.mp4".into()], Some("0123456789abcdef0123456789abcdef")),
            r#"{"files":["/a.mp4"],"report":"0123456789abcdef0123456789abcdef","send":true}"#
        );
    }
}
