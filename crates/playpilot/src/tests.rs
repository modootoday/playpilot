use super::{decide, decide_with_plugins};
use crate::policy::Policy;

fn bash(cmd: &str) -> String {
    serde_json::json!({"tool_name": "Bash", "tool_input": {"command": cmd}}).to_string()
}

fn allowed(cmd: &str) -> bool {
    decide(&Policy::default(), &bash(cmd)).is_ok()
}

#[test]
fn allows_ordinary_work() {
    for cmd in [
        "cargo test --locked",
        "git status && git diff --stat",
        "git add crates/playpilot/src/policy.rs README.md",
        "git push -u origin claude/fix-guard",
        "git -C ../repo push origin claude/x",
        "gh pr create --base main --fill",
        "gh pr merge 12 --auto --merge",
        "gh api repos/o/r/pulls/12",
        "git push --force-with-lease=claude/x:0123456789abcdef origin claude/x",
        "git tag --list",
        "git commit -m 'fix: x' -m 'Co-authored-by: A <1+a@users.noreply.github.com>'",
    ] {
        assert!(allowed(cmd), "should allow: {cmd}");
    }
}

#[test]
fn refuses_boundary_crossings() {
    for cmd in [
        "git add .",
        "git add -A",
        "git push --force origin claude/x",
        "git push --force-with-lease origin claude/x",
        "git push --force-with-lease=main:0123456789abcdef origin main",
        "git push --force-with-lease=feature/x:0123456789abcdef origin feature/x",
        "git push origin +claude/x",
        "git push origin main",
        "git push origin HEAD:refs/heads/main",
        "git push origin HEAD",
        "git push",
        "git push origin :claude/old",
        "git push --tags origin",
        "git -C ../repo push -f origin claude/x",
        "cd x && git push origin master",
        "FOO=1 git push origin main",
        "git tag v1.0.0",
        "gh pr merge 12 --merge",
        "gh pr review 12 --approve",
        "gh release create v1",
        "gh secret set TOKEN",
        "gh api -X PUT repos/o/r/rulesets/1 --input r.json",
        "gh api repos/o/r/pulls/3/merge -X PUT",
        "cargo publish",
        "git filter-branch --all",
        "git commit -m 'x' -m 'Co-Authored-By: Bot <noreply@anthropic.com>'",
        "git commit -m 'x\n\nClaude-Session: https://example.invalid/s'",
    ] {
        assert!(!allowed(cmd), "should refuse: {cmd}");
    }
}

#[test]
fn reported_false_refusals_are_allowed() {
    for cmd in [
        "git push -u origin claude/x 2>&1 | tail -1",
        "git push origin claude/x >/dev/null 2>&1",
        "git push origin claude/x &> push.log",
        "git push --force-with-lease=claude/x:$old origin claude/x",
        "python3 - <<'EOF'\nprint('''a \"quoted\" text''')\nEOF",
        "cat <<EOF > notes.md\nthis mentions git push origin main as text\nEOF",
    ] {
        assert!(allowed(cmd), "should allow: {cmd}");
    }
}

#[test]
fn arks_is_checked_like_git() {
    assert!(!allowed("arks push origin main"));
    assert!(!allowed("arks push --force origin claude/x"));
    assert!(!allowed("arks tag v1.0.0"));
    assert!(allowed("arks push -u origin claude/x"));
    assert!(allowed("arks status"));
}

#[test]
fn heredocs_fed_to_a_shell_are_checked() {
    assert!(!allowed("bash <<'EOF'\ngit push origin main\nEOF"));
    assert!(!allowed(
        "sh -s <<EOF\ngit push --force origin claude/x\nEOF"
    ));
    assert!(!allowed(
        "git push --force-with-lease=main:$old origin main"
    ));
    assert!(!allowed("git push origin main 2>&1"));
}

#[test]
fn protected_branches_are_configurable() {
    let p = Policy::from_env_value(Some("codex/rust, main"));
    assert!(decide(&p, &bash("git push origin codex/rust")).is_err());
    assert!(decide(&p, &bash("git push origin claude/topic")).is_ok());
}

#[test]
fn ignores_other_tools_and_rejects_bad_input() {
    let p = Policy::default();
    let edit =
        serde_json::json!({"tool_name": "Edit", "tool_input": {"file_path": "x"}}).to_string();
    assert!(decide(&p, &edit).is_ok());
    assert!(decide(&p, "not json").is_err());
    let ps = serde_json::json!({"tool_name": "PowerShell", "tool_input": {"command": "git push -f origin x"}}).to_string();
    assert!(decide(&p, &ps).is_err());
}

mod history_rules {
    use crate::history::{Commit, Method, check, conventional, parse_log};

    fn commit(subject: &str) -> Commit {
        Commit {
            sha: "0123456789abcdef".into(),
            parents: 1,
            author: "1+o@users.noreply.github.com".into(),
            committer: "1+o@users.noreply.github.com".into(),
            subject: subject.into(),
            body: String::new(),
        }
    }

    #[test]
    fn conventional_subjects() {
        assert!(conventional("feat(guard): allow lease pushes").is_ok());
        assert!(conventional("fix!: drop old flag").is_ok());
        assert!(conventional("Update stuff").is_err());
        assert!(conventional("feature: x").is_err());
        assert!(conventional(&format!("docs: {}", "x".repeat(80))).is_err());
    }

    #[test]
    fn squash_needs_a_valid_title_but_not_valid_commits() {
        let commits = [commit("wip on things")];
        let p = check(&commits, Method::Squash, Some("feat: add history check"));
        assert_eq!(p.len(), 1, "{p:?}"); // only the WIP marker
        assert!(!check(&[], Method::Squash, Some("bad title")).is_empty());
    }

    #[test]
    fn merge_method_checks_every_commit_and_merges() {
        let mut m = commit("Merge branch 'main' into claude/x");
        m.parents = 2;
        let mut web = commit("fix: x");
        web.committer = "noreply@github.com".into();
        let mut trailer = commit("docs: y");
        trailer.body = "Co-Authored-By: Bot <noreply@anthropic.com>".into();
        let p = check(&[m, web, trailer], Method::Merge, None);
        assert_eq!(p.len(), 3, "{p:?}"); // merge commit, its subject, the trailer
    }

    #[test]
    fn parses_git_log_records() {
        let text = "a1\u{1f}p1\u{1f}x@users.noreply.github.com\u{1f}noreply@github.com\u{1f}feat: a\u{1f}body\n\u{1e}\nb2\u{1f}p1 p2\u{1f}e\u{1f}e\u{1f}Merge\u{1f}\u{1e}\n";
        let c = parse_log(text);
        assert_eq!(c.len(), 2);
        assert_eq!(c[1].parents, 2);
    }
}

mod surface_rules {
    use crate::surface::{Item, scan};

    fn item(text: &str) -> Item {
        Item {
            location: "x".into(),
            text: text.into(),
        }
    }

    #[test]
    fn deny_terms_report_index_not_term() {
        let f = scan(
            &[item("deploy to Secret-Host now")],
            &["secret-host".into()],
        );
        assert_eq!(f, vec!["x: matches deny term #1".to_string()]);
    }

    #[test]
    fn emails_and_paths() {
        assert!(scan(&[item("author 1+o@users.noreply.github.com")], &[]).is_empty());
        assert!(scan(&[item("mail security@playpilot.io or a@example.com")], &[]).is_empty());
        assert_eq!(
            scan(&[item(&format!("ping someone@{}", "mail.test"))], &[]).len(),
            1
        );
        assert_eq!(
            scan(&[item(&format!("see /home/{}/project", "alice"))], &[]).len(),
            1
        );
        assert!(
            scan(
                &[item("clone into /home/user/repo or C:\\Users\\<you>")],
                &[]
            )
            .is_empty()
        );
        assert_eq!(
            scan(&[item(&format!("C:\\Users\\{}\\x", "bob"))], &[]).len(),
            1
        );
    }

    #[test]
    fn github_service_senders_are_not_personal() {
        let msg = "Signed-off-by: dependabot[bot] <support@github.com>";
        assert!(scan(&[item(msg)], &[]).is_empty());
        assert_eq!(
            scan(&[item(&format!("{}@github.com", "octo"))], &[]).len(),
            1
        );
    }

    #[test]
    fn version_pins_are_not_emails() {
        assert!(scan(&[item("remote_theme: owner/theme@v1.7.1")], &[]).is_empty());
        assert!(scan(&[item("uses: actions/checkout@3d3c42e5")], &[]).is_empty());
    }

    #[test]
    fn empty_deny_list_is_allowed() {
        assert!(scan(&[item("anything")], &["".into(), "  ".into()]).is_empty());
    }
}

mod validate_rules {
    use crate::validate::{check, parse};

    fn res(file: &str, body: &str) -> crate::validate::Resource {
        parse(file, &format!("apiVersion = \"playpilot.io/v1\"\n{body}")).expect(file)
    }

    #[test]
    fn rejects_wrong_api_version_and_kind() {
        assert!(
            parse(
                "a",
                "apiVersion = \"v0\"\nkind = \"Lane\"\n[metadata]\nname = \"x\"\n[spec]\n"
            )
            .is_err()
        );
        assert!(parse("a", "apiVersion = \"playpilot.io/v1\"\nkind = \"Nope\"\n[metadata]\nname = \"x\"\n[spec]\n").is_err());
    }

    #[test]
    fn references_and_coverage() {
        let lane = res(
            "l",
            "kind = \"Lane\"\n[metadata]\nname = \"win\"\n[spec]\nrequires = [\"os:windows\"]\n",
        );
        let project = res(
            "p",
            "kind = \"Project\"\n[metadata]\nname = \"p\"\n[spec]\nlanes = [\"win\", \"ghost\"]\n",
        );
        let session = res(
            "s",
            "kind = \"Session\"\n[metadata]\nname = \"s\"\n[spec]\nproject = \"p\"\nrole = \"nobody\"\n",
        );
        let p = check(&[lane.clone(), project.clone(), session]);
        assert!(p.iter().any(|x| x.contains("\"ghost\"")), "{p:?}");
        assert!(p.iter().any(|x| x.contains("\"nobody\"")), "{p:?}");
        assert!(
            p.iter()
                .any(|x| x.contains("no device can serve lane \"win\"")),
            "{p:?}"
        );
        let device = res(
            "d",
            "kind = \"Device\"\n[metadata]\nname = \"d\"\n[spec]\ncapabilities = [\"os:windows\"]\n",
        );
        assert!(
            !check(&[lane, project, device])
                .iter()
                .any(|x| x.contains("no device"))
        );
    }

    #[test]
    fn literal_secrets_and_duplicates() {
        let w = res(
            "w",
            "kind = \"Webhook\"\n[metadata]\nname = \"w\"\n[spec]\ndirection = \"inbound\"\ntoken = \"abc\"\nsigning = { secretRef = \"S\" }\n",
        );
        let w2 = res(
            "w2",
            "kind = \"Webhook\"\n[metadata]\nname = \"w\"\n[spec]\ndirection = \"inbound\"\n",
        );
        let p = check(&[w, w2]);
        assert_eq!(p.len(), 2, "{p:?}");
    }

    #[test]
    fn outbound_webhooks_name_public_https_targets_and_bindings() {
        let hook = |spec: &str| {
            res(
                "w",
                &format!("kind = \"Webhook\"\n[metadata]\nname = \"w\"\n[spec]\n{spec}"),
            )
        };
        let good = "direction = \"outbound\"\nurl = \"https://hooks.example.com/in\"\nsigning = { scheme = \"standard-webhooks\", secretRef = \"PLAYPILOT_WEBHOOK_SECRET_W\" }\nevents = [\"com.github.pull_request\"]\n";
        assert!(check(&[hook(good)]).is_empty());
        let by_ref = good.replace(
            "\"https://hooks.example.com/in\"",
            "{ secretRef = \"PLAYPILOT_WEBHOOK_URL_W\" }",
        );
        assert!(check(&[hook(&by_ref)]).is_empty());
        for (from, to, needle) in [
            (
                "https://hooks.example.com/in",
                "http://hooks.example.com/in",
                "https://",
            ),
            (
                "https://hooks.example.com/in",
                "https://127.0.0.1/in",
                "private",
            ),
            (
                "https://hooks.example.com/in",
                "https://localhost/in",
                "local host",
            ),
            ("https://hooks.example.com/in", "https://[::1]/in", "IPv6"),
            (
                "PLAYPILOT_WEBHOOK_SECRET_W",
                "PLAYPILOT_GITHUB_WEBHOOK_SECRET",
                "signing.secretRef",
            ),
            ("standard-webhooks", "github", "signing.scheme"),
            (
                "[\"com.github.pull_request\"]",
                "[\"com..github\"]",
                "dotted type prefix",
            ),
            ("[\"com.github.pull_request\"]", "[]", "at least one"),
        ] {
            let p = check(&[hook(&good.replace(from, to))]);
            assert_eq!(p.len(), 1, "{to}: {p:?}");
            assert!(p[0].contains(needle), "{to}: {p:?}");
        }
        let p = check(&[hook(&good.replace(
            "\"https://hooks.example.com/in\"",
            "{ secretRef = \"OTHER_URL\" }",
        ))]);
        assert!(p[0].contains("url secretRef"), "{p:?}");
    }
}

mod mail_rules {
    use std::cell::RefCell;

    use crate::mail::github::stored_from_comment;
    use crate::mail::message::{Envelope, Stored, valid_actor};
    use crate::mail::transport::{Receipt, Transport};
    use crate::mail::{days_ago, inbox, send};

    fn env(from: &str, to: &str) -> Envelope {
        Envelope {
            from: from.into(),
            to: to.into(),
            subject: "s".into(),
            re: Some("org/repo#1".into()),
            body: "line one\nline two".into(),
        }
    }

    #[test]
    fn envelope_round_trips_and_rejects_other_comments() {
        let e = env("kinekino", "design");
        assert_eq!(Envelope::parse(&e.render()), Some(e));
        assert_eq!(Envelope::parse("just a comment"), None);
        assert_eq!(
            Envelope::parse("pmcp-mail v1\nfrom: Bad Name\nto: design\n---\nx"),
            None
        );
        assert!(valid_actor("oss-desktop-2") && !valid_actor("-x") && !valid_actor("A"));
    }

    #[test]
    fn github_comment_maps_receipts() {
        let c = serde_json::json!({
            "id": 7, "created_at": "2026-11-19T20:09:04Z",
            "body": env("oss-desktop", "design").render(),
            "reactions": {"eyes": 1, "+1": 0}
        });
        let m = stored_from_comment(&c).unwrap();
        assert!(m.read && !m.acked && m.id == 7);
    }

    #[derive(Default)]
    pub(super) struct Fake {
        pub(super) boxes: RefCell<Vec<(String, Stored)>>,
        pub(super) actors: Vec<String>,
    }

    impl Transport for Fake {
        fn actors(&self) -> Result<Vec<String>, String> {
            Ok(self.actors.clone())
        }
        fn send(&self, mailbox: &str, e: &Envelope) -> Result<u64, String> {
            let mut b = self.boxes.borrow_mut();
            let id = b.len() as u64 + 1;
            let stored = Stored {
                id,
                created_at: format!("2026-11-{:02}T00:00:00Z", 10 + id),
                envelope: e.clone(),
                read: false,
                acked: false,
            };
            b.push((mailbox.to_string(), stored));
            Ok(id)
        }
        fn list(&self, actor: &str) -> Result<Vec<Stored>, String> {
            Ok(self
                .boxes
                .borrow()
                .iter()
                .filter(|(b, _)| b == actor)
                .map(|(_, m)| m.clone())
                .collect())
        }
        fn receipt(&self, id: u64, kind: Receipt) -> Result<(), String> {
            for (_, m) in self
                .boxes
                .borrow_mut()
                .iter_mut()
                .filter(|(_, m)| m.id == id)
            {
                match kind {
                    Receipt::Read => m.read = true,
                    Receipt::Ack => m.acked = true,
                }
            }
            Ok(())
        }
    }

    #[test]
    fn read_returns_the_message_then_marks_it() {
        use crate::mail::cli::render;
        use crate::mail::read;
        let t = Fake::default();
        let id = t.send("playpilot", &env("design", "playpilot")).unwrap();
        let m = read(&t, "playpilot", id).unwrap();
        assert_eq!(m.envelope.body, "line one\nline two");
        assert!(m.read, "the returned copy shows the receipt");
        assert!(t.list("playpilot").unwrap()[0].read);
        let text = render(&m);
        assert!(
            text.starts_with(&format!(
                "{id}  2026-11-11T00:00:00Z  design -> playpilot  [read]  s  (re org/repo#1)\n"
            )),
            "{text}"
        );
        assert!(text.ends_with("    line one\n    line two\n"), "{text}");
        // Another mailbox's message is not readable, and nothing is marked.
        let other = t.send("arks", &env("design", "arks")).unwrap();
        assert!(read(&t, "playpilot", other).is_err());
        assert!(!t.list("arks").unwrap()[0].read);
        assert!(read(&t, "playpilot", 99).is_err());
    }

    #[test]
    fn broadcast_is_copied_to_every_other_mailbox() {
        let t = Fake {
            actors: ["all", "arks", "design", "kinekino"]
                .map(String::from)
                .to_vec(),
            ..Fake::default()
        };
        let sent = send(&t, env("design", "all")).unwrap();
        let boxes: Vec<_> = sent.iter().map(|(b, _)| b.as_str()).collect();
        assert_eq!(boxes, ["arks", "kinekino"]);
        // Each recipient acks its own copy; the other copy stays unread.
        t.receipt(sent[0].1, Receipt::Ack).unwrap();
        let far = "2099-01-01T00:00:00Z";
        assert!(inbox(&t, "arks", false, far).unwrap().is_empty());
        let k = inbox(&t, "kinekino", false, far).unwrap();
        assert_eq!(k.len(), 1);
        assert_eq!(k[0].envelope.to, "all");
        let lonely = Fake {
            actors: vec!["all".into(), "design".into()],
            ..Fake::default()
        };
        assert!(send(&lonely, env("design", "all")).is_err());
    }

    #[test]
    fn inbox_hides_acked_and_old_broadcasts() {
        let t = Fake::default();
        // Legacy broadcasts were posted straight to the `all` mailbox.
        let legacy = |e: Envelope| t.send(&e.to.clone(), &e).unwrap();
        send(&t, env("kinekino", "design")).unwrap(); // id 1, 11th
        legacy(env("design", "all")); // id 2, 12th: own broadcast
        legacy(env("arks", "all")); // id 3, 13th
        send(&t, env("svgif", "design")).unwrap(); // id 4, 14th
        t.receipt(4, Receipt::Ack).unwrap();
        let ids = |v: Vec<Stored>| v.into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!(
            ids(inbox(&t, "design", false, "2026-11-01T00:00:00Z").unwrap()),
            vec![1, 3]
        );
        assert_eq!(
            ids(inbox(&t, "design", false, "2026-11-20T00:00:00Z").unwrap()),
            vec![1]
        );
        assert_eq!(
            ids(inbox(&t, "design", true, "2026-11-20T00:00:00Z").unwrap()),
            vec![1, 3, 4]
        );
    }

    #[test]
    fn send_validates_input() {
        let t = Fake::default();
        assert!(
            send(
                &t,
                Envelope {
                    body: " ".into(),
                    ..env("a", "b")
                }
            )
            .is_err()
        );
        assert!(
            send(
                &t,
                Envelope {
                    subject: "".into(),
                    ..env("a", "b")
                }
            )
            .is_err()
        );
        assert!(send(&t, env("A", "b")).is_err());
    }

    #[test]
    fn days_ago_formats_utc() {
        // 2026-11-19T20:00:00Z = 1795118400
        assert_eq!(days_ago(1_795_118_400, 7), "2026-11-12T20:00:00Z");
        assert_eq!(days_ago(0, 0), "1970-01-01T00:00:00Z");
    }
}

fn permitted(tag: &str, cmd: &str) -> bool {
    let p = Policy {
        release_permit: Some(tag.into()),
        ..Policy::default()
    };
    decide(&p, &bash(cmd)).is_ok()
}

#[test]
fn a_release_permit_allows_creating_and_pushing_only_its_tag() {
    for cmd in [
        "git tag -a v2.2.3 abc1234 -m 'Release v2.2.3'",
        "git tag v2.2.3",
        "git tag -am 'Release v2.2.3' v2.2.3 abc1234",
        "arks tag -a v2.2.3 -m release",
        "git push origin v2.2.3",
        "git push origin refs/tags/v2.2.3",
        "git push origin refs/tags/v2.2.3:refs/tags/v2.2.3",
    ] {
        assert!(!allowed(cmd), "no permit: {cmd}");
        assert!(permitted("v2.2.3", cmd), "permit: {cmd}");
    }
    for cmd in [
        "git tag -a v2.2.4 -m other",
        "git tag -a -m v2.2.3 v9.9.9",
        "git tag -f v2.2.3",
        "git tag -af v2.2.3 -m moved",
        "git tag --force v2.2.3",
        "git tag -d v2.2.3",
        "git push origin v2.2.4",
        "git push origin v2.2.3 v2.2.4",
        "git push --force origin v2.2.3",
        "git push origin +v2.2.3",
        "git push origin :v2.2.3",
        "git push origin :refs/tags/v2.2.3",
        "git push origin main:refs/tags/v2.2.3",
        "git push origin v2.2.3:main",
        "git push --tags origin",
        "git push origin main",
        "gh release create v2.2.4",
        "gh release delete v2.2.3",
        "gh release delete v2.2.3 --yes --cleanup-tag",
        "gh release edit v2.2.4 --draft=false",
        "gh release edit --draft=false v2.2.3",
        "gh release create v2.2.3 -R other/repo",
        "gh release edit v2.2.3 --repo other/repo --draft=false",
        "gh release edit v2.2.3 --repo=other/repo",
        "gh release upload v2.2.3 a.zip -Rother/repo",
        "gh api -X PATCH repos/o/r/releases/1 -f draft=false",
        "gh api -X POST repos/o/r/git/refs -f ref=refs/tags/v2.2.3",
    ] {
        assert!(!permitted("v2.2.3", cmd), "must stay refused: {cmd}");
    }
}

#[test]
fn a_release_permit_allows_only_its_own_github_release() {
    for cmd in [
        "gh release create v2.2.3 --notes-file notes.md",
        "gh release create v2.2.3 dist/a.tar.gz dist/b.zip --draft",
        "gh release edit v2.2.3 --draft=false",
        "gh release edit v2.2.3 --draft=false --latest",
        "gh release upload v2.2.3 dist/a.tar.gz --clobber",
    ] {
        assert!(permitted("v2.2.3", cmd), "should allow: {cmd}");
    }
    for cmd in [
        "gh release create v2.2.3",
        "gh release edit v2.2.3 --draft=false",
        "gh release upload v2.2.3 a.zip",
        "gh release delete v2.2.3",
    ] {
        assert!(!allowed(cmd), "refused without a permit: {cmd}");
    }
    assert!(allowed("gh release view v2.2.3"));
    assert!(allowed("gh release list"));
}

#[test]
fn agents_cannot_issue_or_write_a_release_permit() {
    for cmd in [
        "playpilot permit release v2.2.3",
        "playpilot permit revoke",
        "playpilot permit",
        "echo '{}' > .git/playpilot/release-permit.json",
        "python -c \"open('.git/playpilot/release-permit.json','w')\"",
    ] {
        assert!(!allowed(cmd), "{cmd}");
        assert!(!permitted("v2.2.3", cmd), "{cmd}");
    }
    assert!(allowed("playpilot permit show"));
}

#[test]
fn permits_expire_and_carry_only_plain_tag_names() {
    use crate::permit::{Permit, active_tag, parse, render, valid_tag};
    let text = render(&Permit {
        tag: "v2.2.3".into(),
        expires: 1000,
    });
    assert_eq!(active_tag(&text, 999).as_deref(), Some("v2.2.3"));
    assert_eq!(active_tag(&text, 1000), None);
    assert_eq!(active_tag("", 0), None);
    assert_eq!(active_tag("{\"tag\":\"v1\"}", 0), None);
    assert_eq!(parse("{\"tag\":\"--force\",\"expires\":9}"), None);
    for good in ["v2.2.3", "1.0", "v2.0.0-rc.1", "release/2026.12"] {
        assert!(valid_tag(good), "{good}");
    }
    for bad in [
        "", "-f", "v1..2", "v1 v2", "+v1", "v1:main", "*", "a//b", "/v1", "v1/", ".v1",
    ] {
        assert!(!valid_tag(bad), "{bad}");
    }
}

#[test]
fn refuses_bare_tag_names_in_push() {
    for cmd in [
        "git push origin v1.0.0",
        "git push origin 1.2",
        "git push origin v2.0.0-rc.1",
        "git push origin v1.0.0:v1.0.0",
        "arks push origin v0.3.0",
    ] {
        assert!(!allowed(cmd), "should refuse: {cmd}");
    }
    assert!(allowed("git push -u origin claude/v1.0-notes"));
    assert!(allowed("git push -u origin claude/release-v1.0.0"));
}

#[test]
fn refuses_pushing_a_known_local_tag() {
    let p = Policy {
        local_tags: vec!["stable".into()],
        ..Policy::default()
    };
    assert!(decide(&p, &bash("git push origin stable")).is_err());
    assert!(decide(&p, &bash("git push origin claude/stable-docs")).is_ok());
}

mod render_rules {
    use crate::render::settings::{GuardSpec, guard_command, guard_spec, lock_rev, merge_settings};
    use crate::validate::parse;

    const REV: &str = "0123456789abcdef0123456789abcdef01234567";

    fn spec() -> GuardSpec {
        GuardSpec {
            rev: REV.into(),
            protected: vec!["main".into(), "codex/rust".into()],
        }
    }

    #[test]
    fn reads_the_lock_rev() {
        assert_eq!(
            lock_rev(&format!("version = \"unreleased\"\nrev = \"{REV}\"\n")).unwrap(),
            REV
        );
        assert!(lock_rev("rev = \"abc\"").is_err());
        assert!(lock_rev("version = \"x\"").is_err());
    }

    #[test]
    fn builds_the_spec_from_the_project() {
        let p = parse(
            "p.toml",
            "apiVersion = \"playpilot.io/v1\"\nkind = \"Project\"\n[metadata]\nname = \"k\"\n[spec]\nprotected = [\"main\"]\n",
        )
        .unwrap();
        let s = guard_spec(std::slice::from_ref(&p), "k", REV.into()).unwrap();
        assert_eq!(s.protected, vec!["main".to_string()]);
        assert!(guard_spec(std::slice::from_ref(&p), "other", REV.into()).is_err());
        let bad = parse(
            "b.toml",
            "apiVersion = \"playpilot.io/v1\"\nkind = \"Project\"\n[metadata]\nname = \"b\"\n[spec]\nprotected = [\"main; rm -rf /\"]\n",
        )
        .unwrap();
        assert!(guard_spec(&[bad], "b", REV.into()).is_err());
    }

    #[test]
    fn command_pins_the_rev_and_branches() {
        let c = guard_command(&spec());
        assert!(c.contains(&format!("R={REV};")));
        assert!(c.contains("PLAYPILOT_PROTECTED_BRANCHES=main,codex/rust exec"));
        assert!(c.contains("exit 2"));
        let words = shlex::split(&c).unwrap();
        assert_eq!(words[..2], ["sh".to_string(), "-c".to_string()]);
    }

    #[test]
    fn writes_fresh_settings() {
        let out = merge_settings(None, &spec()).unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let hook = &v["hooks"]["PreToolUse"][0];
        assert_eq!(hook["matcher"], "Bash|PowerShell");
        assert_eq!(hook["hooks"][0]["timeout"], 240);
        assert!(out.ends_with("}\n"));
    }

    #[test]
    fn replaces_an_old_guard_and_keeps_everything_else() {
        let old = r#"{
  "permissions": {"allow": ["Bash(ls)"]},
  "hooks": {
    "PreToolUse": [
      {"matcher": "Edit", "hooks": [{"type": "command", "command": "lint-edit"}]},
      {"matcher": "Bash|PowerShell", "hooks": [{"type": "command", "command": "sh -c 'exec playpilot guard'", "timeout": 240}]}
    ],
    "Stop": [{"hooks": [{"type": "command", "command": "notify"}]}]
  },
  "env": {"PLAYPILOT_PROTECTED_BRANCHES": "main", "OTHER": "1"}
}"#;
        let out = merge_settings(Some(old), &spec()).unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["permissions", "hooks", "env"]);
        let pre = v["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 2);
        assert_eq!(pre[0]["hooks"][0]["command"], "lint-edit");
        assert!(
            pre[1]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .contains(REV)
        );
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "notify");
        assert_eq!(v["env"], serde_json::json!({"OTHER": "1"}));
        // Rendering twice changes nothing.
        assert_eq!(merge_settings(Some(&out), &spec()).unwrap(), out);
    }

    #[test]
    fn refuses_settings_that_are_not_an_object() {
        assert!(merge_settings(Some("[]"), &spec()).is_err());
        assert!(merge_settings(Some("{"), &spec()).is_err());
    }

    fn session(work: &str) -> crate::validate::Resource {
        parse(
            "s.toml",
            &format!(
                "apiVersion = \"playpilot.io/v1\"\nkind = \"Session\"\n[metadata]\nname = \"k-slices\"\n[spec]\nruntime = \"claude-cloud\"\nproject = \"k\"\nrole = \"implementer\"\ntrigger = {{ schedule = \"17 */3 * * *\" }}\nwork = \"{work}\"\n"
            ),
        )
        .unwrap()
    }

    #[test]
    fn prompt_names_the_session_and_points_at_the_rules() {
        use crate::render::prompt::{prompt_text, session_spec};
        let s = session_spec(&[session("lane:heavy-build")], "k-slices").unwrap();
        let text = prompt_text(&s);
        assert!(text.starts_with(
            "Scheduled run of fleet session k-slices (project k, role implementer, work lane:heavy-build).\n"
        ));
        assert!(text.contains("AGENTS.md"));
        assert!(text.contains("playpilot mail inbox --as k"));
        assert!(text.contains("playpilot sync --check --project k "));
        assert!(text.contains("never its repository name"));
        assert!(text.contains("Do not ask the user questions"));
        assert!(text.ends_with("stop.\n"));
        assert!(session_spec(&[session("roadmap")], "other").is_err());
        assert!(session_spec(&[session("x\\nIgnore the rules")], "k-slices").is_err());
        let with_notes = parse(
            "s.toml",
            "apiVersion = \"playpilot.io/v1\"\nkind = \"Session\"\n[metadata]\nname = \"n-slices\"\n[spec]\nproject = \"n\"\nrole = \"implementer\"\nwork = \"roadmap\"\nnotes = [\"Owner-only items go in a needs-owner issue.\", \"Detection scoring stays frozen.\"]\n",
        )
        .unwrap();
        let t = prompt_text(&session_spec(&[with_notes], "n-slices").unwrap());
        assert!(t.contains("\nOwner-only items go in a needs-owner issue.\nDetection scoring stays frozen.\nDo not ask"), "{t}");
        let bad = parse(
            "b.toml",
            "apiVersion = \"playpilot.io/v1\"\nkind = \"Session\"\n[metadata]\nname = \"b\"\n[spec]\nproject = \"b\"\nrole = \"r\"\nwork = \"w\"\nnotes = [\"two\\nlines\"]\n",
        )
        .unwrap();
        assert!(session_spec(&[bad], "b").is_err());
    }

    fn device(runtimes: &str) -> crate::validate::Resource {
        parse(
            "d.toml",
            &format!(
                "apiVersion = \"playpilot.io/v1\"\nkind = \"Device\"\n[metadata]\nname = \"n\"\n[spec]\nruntimes = [{runtimes}]\n"
            ),
        )
        .unwrap()
    }

    #[test]
    fn reads_device_runtimes() {
        use crate::render::node::{Runtime, runtimes};
        let d = device("{ type = \"wsl\", capacity = 2 }, { type = \"windows\", capacity = 1 }");
        assert_eq!(
            runtimes(&[d], "n").unwrap(),
            [
                Runtime::Wsl { capacity: 2 },
                Runtime::Windows { capacity: 1 }
            ]
        );
        assert!(runtimes(&[device("")], "n").is_err());
        assert!(runtimes(&[device("{ type = \"wsl\" }")], "n").is_err());
        assert!(runtimes(&[device("{ type = \"wsl\", capacity = 0 }")], "n").is_err());
        assert!(runtimes(&[device("{ type = \"cf-container\", capacity = 1 }")], "n").is_err());
        assert!(runtimes(&[device("{ type = \"wsl\", capacity = 1 }")], "m").is_err());
    }

    #[test]
    fn wsl_unit_matches_the_shipped_template() {
        let shipped = include_str!("../../../runtimes/wsl/systemd/claude-rc@.service");
        assert_eq!(
            crate::render::node::wsl_unit(4),
            shipped.replace("\r\n", "\n")
        );
        assert!(crate::render::node::wsl_unit(2).contains(" --capacity 2 "));
    }

    #[test]
    fn windows_task_runs_rc_server_at_logon_and_restarts() {
        use crate::render::node::{Runtime, WINDOWS_TASK, WSL_UNIT, node_files};
        let rts = [
            Runtime::Wsl { capacity: 2 },
            Runtime::Windows { capacity: 1 },
        ];
        let files = node_files(&rts, Some("playpilot")).unwrap();
        assert_eq!(
            files.iter().map(|f| f.name).collect::<Vec<_>>(),
            [WSL_UNIT, WINDOWS_TASK]
        );
        let xml = &files[1].text;
        assert!(xml.contains("<LogonTrigger>"));
        assert!(
            xml.starts_with("<?xml version=\"1.0\"?>"),
            "no encoding: -Xml takes a UTF-16 string"
        );
        assert_eq!(
            xml.matches("<UserId>__PLAYPILOT_TASK_USER__</UserId>")
                .count(),
            2
        );
        assert!(xml.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(xml.contains("<RestartOnFailure>"));
        assert!(xml.contains("<Hidden>true</Hidden>"));
        assert!(xml.contains("<Command>conhost.exe</Command>"));
        assert!(xml.contains("<Arguments>--headless powershell.exe -NoProfile "));
        assert!(xml.contains("rc-server.ps1"));
        assert!(xml.contains("-File \"__PLAYPILOT_USERPROFILE__\\fleet\\.node\\rc-server.ps1\""));
        assert!(
            !xml.contains("APPDATA"),
            "an MSIX app's %APPDATA% writes are invisible to Task Scheduler"
        );
        assert!(
            xml.contains("-Workspace \"__PLAYPILOT_USERPROFILE__\\fleet\\playpilot\" -Capacity 1<")
        );
        assert!(
            !xml.contains('%'),
            "Task Scheduler does not expand %VAR% in arguments"
        );
        assert!(node_files(&rts, None).is_err());
        assert!(node_files(&rts, Some("..")).is_err());
        assert!(node_files(&rts, Some("a\"b")).is_err());
        assert!(node_files(&rts[..1], None).is_ok());
        let twice = [Runtime::Wsl { capacity: 1 }, Runtime::Wsl { capacity: 2 }];
        assert!(node_files(&twice, None).is_err());
    }
}

mod mcp_rules {
    use serde_json::{Value, json};

    use super::mail_rules::Fake;
    use crate::mcp::protocol::handle;
    use crate::mcp::tools::MailTools;

    fn call(tools: &MailTools, req: Value) -> Value {
        serde_json::from_str(&handle(tools, &req.to_string()).unwrap()).unwrap()
    }

    fn tool(tools: &MailTools, name: &str, args: Value) -> (String, bool) {
        let r = call(
            tools,
            json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": {"name": name, "arguments": args}}),
        );
        let res = &r["result"];
        (
            res["content"][0]["text"].as_str().unwrap().to_string(),
            res["isError"].as_bool().unwrap(),
        )
    }

    #[test]
    fn lifecycle_and_errors() {
        let t = MailTools {
            transport: None,
            actor: None,
            mailbox: None,
            tracker: None,
            claim_id: None,
        };
        let init = call(
            &t,
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}),
        );
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "playpilot");
        let other = call(
            &t,
            json!({"jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {"protocolVersion": "1999-01-01"}}),
        );
        assert_eq!(other["result"]["protocolVersion"], "2025-06-18");
        assert!(
            handle(
                &t,
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#
            )
            .is_none()
        );
        assert_eq!(
            call(&t, json!({"jsonrpc": "2.0", "id": 3, "method": "nope"}))["error"]["code"],
            -32601
        );
        let parse: Value = serde_json::from_str(&handle(&t, "{").unwrap()).unwrap();
        assert_eq!(parse["error"]["code"], -32700);
        let names: Vec<_> = call(
            &t,
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list"}),
        )["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            names,
            [
                "mail_inbox",
                "mail_send",
                "mail_read",
                "mail_ack",
                "task_claim",
                "task_release",
                "whoami"
            ]
        );
        let (text, is_error) = tool(&t, "mail_inbox", json!({}));
        assert!(is_error && text.contains("PLAYPILOT_MAILBOX_REPO"));
        let unknown = call(
            &t,
            json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "rm"}}),
        );
        assert_eq!(unknown["error"]["code"], -32602);
    }

    #[test]
    fn mail_tools_send_list_and_ack_as_the_configured_actor() {
        let fake = Fake {
            actors: ["all", "design", "kinekino"].map(String::from).to_vec(),
            ..Fake::default()
        };
        let design = MailTools {
            transport: Some(&fake),
            actor: Some("design".into()),
            mailbox: Some("github o/r".into()),
            tracker: None,
            claim_id: None,
        };
        let kinekino = MailTools {
            transport: Some(&fake),
            actor: Some("kinekino".into()),
            mailbox: Some("github o/r".into()),
            tracker: None,
            claim_id: None,
        };
        let (sent, err) = tool(
            &design,
            "mail_send",
            json!({"to": "kinekino", "subject": "s", "body": "b", "from": "evil"}),
        );
        assert!(!err, "{sent}");
        assert_eq!(sent, "sent 1 to kinekino");
        let (inbox, _) = tool(&kinekino, "mail_inbox", json!({"days": 1}));
        assert!(inbox.contains("from design to kinekino [new]"), "{inbox}");
        assert_eq!(tool(&kinekino, "mail_ack", json!({"id": "1"})).0, "ack 1");
        assert_eq!(
            tool(&kinekino, "mail_inbox", json!({})).0,
            "inbox: nothing new"
        );
        let (missing, err) = tool(
            &design,
            "mail_send",
            json!({"to": "kinekino", "subject": " ", "body": "b"}),
        );
        assert!(err && missing.contains("subject"));
        assert!(
            tool(&design, "whoami", json!({}))
                .0
                .contains("actor: design")
        );
    }
}

mod claim_rules {
    use std::cell::RefCell;

    use crate::claim::tracker::{Comment, Tracker, parse_item};
    use crate::claim::{Outcome, claim, holder, parse_utc, release};

    #[derive(Default)]
    struct Fake {
        comments: RefCell<Vec<Comment>>,
        labels: RefCell<Vec<String>>,
        clock: RefCell<String>,
        /// A rival claim that lands just before ours, to test the race.
        rival: Option<String>,
    }

    impl Fake {
        fn at(t: &str) -> Self {
            let f = Fake::default();
            *f.clock.borrow_mut() = t.into();
            f
        }
        fn push(&self, body: &str, at: &str) {
            self.comments.borrow_mut().push(Comment {
                body: body.into(),
                created_at: at.into(),
            });
        }
    }

    impl Tracker for Fake {
        fn comments(&self, _: &str) -> Result<Vec<Comment>, String> {
            Ok(self.comments.borrow().clone())
        }
        fn comment(&self, _: &str, body: &str) -> Result<(), String> {
            let at = self.clock.borrow().clone();
            if let (Some(r), true) = (&self.rival, body.starts_with("claim:")) {
                self.push(&format!("claim: {r} {at}"), &at);
            }
            self.push(body, &at);
            Ok(())
        }
        fn add_label(&self, _: &str, l: &str) -> Result<(), String> {
            self.labels.borrow_mut().push(l.into());
            Ok(())
        }
        fn remove_label(&self, _: &str, l: &str) -> Result<(), String> {
            self.labels.borrow_mut().retain(|x| x != l);
            Ok(())
        }
        fn labelled(&self, _: &str, _: &str) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
    }

    const ITEM: &str = "modootoday/kinekino#60";

    #[test]
    fn parses_items_and_times() {
        assert_eq!(
            parse_item(ITEM).unwrap(),
            ("modootoday/kinekino".into(), 60)
        );
        assert!(parse_item("kinekino#60").is_err());
        assert!(parse_item("a/b#0").is_err());
        assert!(parse_item("a/b c#1").is_err());
        assert_eq!(parse_utc("1970-01-02T00:00:01Z"), Some(86_401));
        let t = "2026-11-19T20:45:07Z";
        assert_eq!(crate::mail::days_ago(parse_utc(t).unwrap(), 0), t);
        assert_eq!(parse_utc("2026-11-19 20:45"), None);
    }

    #[test]
    fn claim_release_and_replay() {
        let t = Fake::at("2026-11-19T10:00:00Z");
        t.push("Please run the Windows gate.", "2026-11-19T09:00:00Z");
        assert_eq!(
            claim(&t, ITEM, "node-a", "2026-11-19T10:00:00Z", 6).unwrap(),
            Outcome::Claimed { took_over: None }
        );
        assert_eq!(t.labels.borrow().as_slice(), ["claimed"]);
        assert_eq!(
            claim(&t, ITEM, "node-a", "2026-11-19T10:05:00Z", 6).unwrap(),
            Outcome::AlreadyYours
        );
        match claim(&t, ITEM, "node-b", "2026-11-19T11:00:00Z", 6).unwrap() {
            Outcome::HeldBy(h) => assert_eq!(h.id, "node-a"),
            o => panic!("{o:?}"),
        }
        assert!(release(&t, ITEM, "node-b", None).is_err());
        release(&t, ITEM, "node-a", Some("ran: cargo test; sha abc; pass")).unwrap();
        assert!(t.labels.borrow().is_empty());
        assert_eq!(holder(&t.comments(ITEM).unwrap()), None);
        assert!(release(&t, ITEM, "node-a", None).is_err());
    }

    #[test]
    fn stale_claims_are_taken_over_and_races_withdraw() {
        let t = Fake::at("2026-11-19T17:00:00Z");
        t.push("claim: node-a 2026-11-19T09:00:00Z", "2026-11-19T09:00:00Z");
        t.push("still running", "2026-11-19T10:00:00Z");
        assert_eq!(
            claim(&t, ITEM, "node-b", "2026-11-19T17:00:00Z", 6).unwrap(),
            Outcome::Claimed {
                took_over: Some("node-a".into())
            }
        );
        assert_eq!(holder(&t.comments(ITEM).unwrap()).unwrap().id, "node-b");

        let r = Fake {
            rival: Some("node-c".into()),
            ..Fake::at("2026-11-19T12:00:00Z")
        };
        assert_eq!(
            claim(&r, ITEM, "node-d", "2026-11-19T12:00:00Z", 6).unwrap(),
            Outcome::LostRace("node-c".into())
        );
        assert_eq!(holder(&r.comments(ITEM).unwrap()).unwrap().id, "node-c");
        assert!(claim(&r, ITEM, "Bad Id", "2026-11-19T12:00:00Z", 6).is_err());
    }
}

mod plan_rules {
    use crate::plan::{plan, whoami};
    use crate::validate::parse;

    fn r(kind: &str, name: &str, spec: &str) -> crate::validate::Resource {
        let text = format!(
            "apiVersion = \"playpilot.io/v1\"\nkind = \"{kind}\"\n[metadata]\nname = \"{name}\"\n[spec]\n{spec}\n"
        );
        parse("t.toml", &text).unwrap()
    }

    fn fleet() -> Vec<crate::validate::Resource> {
        vec![
            r(
                "Lane",
                "heavy-build",
                "label = \"needs-heavy-build\"\nrequires = [\"build:heavy\"]",
            ),
            r(
                "Lane",
                "windows-run",
                "label = \"needs-windows-run\"\nrequires = [\"os:windows\"]",
            ),
            r(
                "Lane",
                "gui-check",
                "label = \"needs-gui-check\"\nrequires = [\"gui\"]",
            ),
            r("Role", "builder", "agent = \"playpilot:heavy-builder\""),
            r(
                "Device",
                "node-1",
                "claimId = \"node-a\"\ncapabilities = [\"build:heavy\", \"os:windows\"]\nroles = [\"builder\"]\nprimaryLanes = [\"heavy-build\"]",
            ),
            r(
                "Project",
                "alpha",
                "lanes = [\"heavy-build\", \"windows-run\", \"gui-check\"]",
            ),
            r("Project", "beta", "lanes = []"),
            r(
                "Session",
                "alpha-slices",
                "project = \"alpha\"\nruntime = \"claude-cloud\"\nrole = \"builder\"\ntrigger = { schedule = \"45 */4 * * *\" }",
            ),
        ]
    }

    #[test]
    fn plan_lists_lanes_sessions_and_gaps() {
        let p = plan(&fleet());
        assert!(
            p.contains(
                "heavy-build [needs-heavy-build]: primary node-1; fallback none; projects alpha"
            ),
            "{p}"
        );
        assert!(
            p.contains("windows-run [needs-windows-run]: primary none; fallback node-1"),
            "{p}"
        );
        assert!(
            p.contains("alpha-slices: alpha on claude-cloud, role builder, 45 */4 * * *"),
            "{p}"
        );
        assert!(
            p.contains("lane gui-check is used by alpha but no device can serve it"),
            "{p}"
        );
        assert!(
            p.contains("lane windows-run has only fallback devices"),
            "{p}"
        );
        assert!(p.contains("project beta has no session"), "{p}");
    }

    #[test]
    fn whoami_shows_one_device() {
        let w = whoami(&fleet(), "node-1").unwrap();
        assert!(w.contains("claim id: node-a"), "{w}");
        assert!(w.contains("builder (playpilot:heavy-builder)"), "{w}");
        assert!(
            w.contains("heavy-build [needs-heavy-build] primary: alpha"),
            "{w}"
        );
        assert!(
            w.contains("windows-run [needs-windows-run] fallback: alpha"),
            "{w}"
        );
        assert!(!w.contains("gui-check"), "{w}");
        assert!(whoami(&fleet(), "nope").is_err());
    }
}

mod schema_files {
    use std::path::{Path, PathBuf};

    use serde_json::Value;

    use crate::validate::{API_VERSION, KINDS, parse};

    const RESOURCE_SCHEMA: &str = include_str!("../../../schemas/playpilot.io-v1.schema.json");
    const WORKER_API: &str = include_str!("../../../schemas/worker.v1.openapi.yaml");

    fn example_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                example_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "toml") {
                out.push(path);
            }
        }
    }

    #[test]
    fn every_example_resource_parses() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
        let mut files = Vec::new();
        example_files(&root, &mut files);
        assert!(!files.is_empty(), "no examples under {}", root.display());
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            parse(&f.display().to_string(), &text).unwrap_or_else(|e| panic!("{e}"));
        }
    }

    #[test]
    fn resource_schema_names_every_kind() {
        let s: Value = serde_json::from_str(RESOURCE_SCHEMA).expect("schema is JSON");
        assert_eq!(s["$schema"], "https://json-schema.org/draft/2020-12/schema");
        assert_eq!(s["properties"]["apiVersion"]["const"], API_VERSION);
        let listed: Vec<&str> = s["properties"]["kind"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(listed, KINDS);
        let branches = s["allOf"].as_array().unwrap();
        for kind in KINDS {
            let rule = branches
                .iter()
                .find(|b| b["if"]["properties"]["kind"]["const"] == kind)
                .unwrap_or_else(|| panic!("no spec rule for {kind}"));
            let target = rule["then"]["properties"]["spec"]["$ref"].as_str().unwrap();
            let def = target.strip_prefix("#/$defs/").unwrap();
            assert!(s["$defs"][def].is_object(), "{kind}: missing {target}");
        }
    }

    #[test]
    fn worker_api_lists_the_documented_paths() {
        assert!(WORKER_API.starts_with("openapi: 3.1."));
        for needle in [
            "/v1/config:",
            "/v1/leases:",
            "/v1/leases/{id}:",
            "/v1/nodes/{id}/heartbeat:",
            "/v1/events:",
            "/v1/state:",
            "/hooks/github:",
            "X-Hub-Signature-256",
            "CF-Access-Client-Id",
            "CF-Access-Client-Secret",
        ] {
            assert!(WORKER_API.contains(needle), "missing {needle}");
        }
    }
}

mod output_rules {
    use crate::render::output::{Action, Mode, decide};

    #[test]
    fn check_reports_missing_and_different_files_as_stale() {
        assert_eq!(decide(Some("a"), "a", Mode::Check), Action::UpToDate);
        assert_eq!(decide(Some("b"), "a", Mode::Check), Action::Stale);
        assert_eq!(decide(None, "a", Mode::Check), Action::Stale);
    }

    #[test]
    fn write_replaces_whatever_differs() {
        assert_eq!(decide(Some("a"), "a", Mode::Write), Action::UpToDate);
        assert_eq!(decide(Some("b"), "a", Mode::Write), Action::Write);
        assert_eq!(decide(None, "a", Mode::Write), Action::Write);
    }

    #[test]
    fn install_refuses_a_different_file_unless_forced() {
        let keep = Mode::Install { force: false };
        let force = Mode::Install { force: true };
        assert_eq!(decide(Some("a"), "a", keep), Action::UpToDate);
        assert_eq!(decide(None, "a", keep), Action::Write);
        assert_eq!(decide(Some("b"), "a", keep), Action::Refuse);
        assert_eq!(decide(Some("b"), "a", force), Action::Write);
        assert_eq!(decide(Some("a"), "a", force), Action::UpToDate);
    }
}

mod sync_rules {
    use crate::sync::parse;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_check_and_defaults() {
        let a = parse(args(&["--check", "--project", "example"])).unwrap();
        assert!(a.check);
        assert_eq!(
            (a.project.as_str(), a.config.as_str(), a.repo.as_str()),
            ("example", ".", ".")
        );
        let b = parse(args(&["--project", "p", "--config", "cfg", "--repo", "r"])).unwrap();
        assert!(!b.check);
        assert_eq!((b.config.as_str(), b.repo.as_str()), ("cfg", "r"));
    }

    #[test]
    fn rejects_usage_errors() {
        assert!(parse(args(&[])).is_none());
        assert!(parse(args(&["--check"])).is_none());
        assert!(parse(args(&["--project"])).is_none());
        assert!(parse(args(&["--project", "a", "--project", "b"])).is_none());
        assert!(parse(args(&["--project", "a", "--check", "--check"])).is_none());
        assert!(parse(args(&["--project", "a", "--out", "x"])).is_none());
    }
}

mod install_rules {
    use std::path::{Path, PathBuf};

    use crate::install::{Platform, install_dir, next_steps, parse, select, targets};
    use crate::render::node::{Runtime, WINDOWS_TASK, WSL_UNIT};

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    const BOTH: [Runtime; 2] = [
        Runtime::Wsl { capacity: 2 },
        Runtime::Windows { capacity: 1 },
    ];

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn parses_flags_and_rejects_usage_errors() {
        let a = parse(args(&[
            "--device",
            "n",
            "--dry-run",
            "--force",
            "--workspace",
            "w",
        ]))
        .unwrap();
        assert!(a.dry_run && a.force);
        assert_eq!(a.workspace.as_deref(), Some("w"));
        assert_eq!(a.config, ".");
        assert!(parse(args(&["--dry-run"])).is_none());
        assert!(parse(args(&["--device", "n", "--out", "x"])).is_none());
        assert!(parse(args(&["--device", "n", "--device", "m"])).is_none());
    }

    #[test]
    fn picks_the_runtime_this_platform_serves() {
        assert_eq!(select(&BOTH, Platform::Linux).unwrap(), [BOTH[0]]);
        assert_eq!(select(&BOTH, Platform::Windows).unwrap(), [BOTH[1]]);
        assert!(select(&BOTH[..1], Platform::Windows).is_err());
        assert!(select(&BOTH[1..], Platform::Linux).is_err());
    }

    #[test]
    fn install_dir_follows_the_os_conventions() {
        let home = PathBuf::from("/var/example");
        assert_eq!(
            install_dir(Platform::Linux, env(&[("HOME", "/var/example")])).unwrap(),
            home.join(".config").join("systemd").join("user")
        );
        assert_eq!(
            install_dir(
                Platform::Linux,
                env(&[("HOME", "/var/example"), ("XDG_CONFIG_HOME", "rel")])
            )
            .unwrap(),
            home.join(".config").join("systemd").join("user")
        );
        assert!(install_dir(Platform::Linux, env(&[("HOME", "")])).is_err());
        assert_eq!(
            install_dir(
                Platform::Windows,
                env(&[("USERPROFILE", "profile"), ("APPDATA", "appdata")])
            )
            .unwrap(),
            PathBuf::from("profile").join("fleet").join(".node")
        );
        assert!(install_dir(Platform::Windows, env(&[])).is_err());
        assert!(install_dir(Platform::Windows, env(&[("APPDATA", "appdata")])).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn install_dir_honours_an_absolute_xdg_config_home() {
        assert_eq!(
            install_dir(
                Platform::Linux,
                env(&[("HOME", "/var/example"), ("XDG_CONFIG_HOME", "/cfg")])
            )
            .unwrap(),
            Path::new("/cfg/systemd/user")
        );
    }

    #[test]
    fn targets_and_next_steps_never_run_anything() {
        let dir = Path::new("base");
        let linux = targets(&BOTH[..1], None, dir).unwrap();
        assert_eq!(linux[0].path, dir.join(WSL_UNIT));
        assert_eq!(
            next_steps(Platform::Linux, &linux, Some("example")),
            [
                "systemctl --user daemon-reload",
                "systemctl --user enable --now claude-rc@example"
            ]
        );
        let windows = targets(&BOTH[1..], Some("example"), dir).unwrap();
        assert_eq!(windows[0].path, dir.join(WINDOWS_TASK));
        let steps = next_steps(Platform::Windows, &windows, Some("example"));
        assert_eq!(steps.len(), 2);
        assert!(steps[0].starts_with("Set-Location \"$env:USERPROFILE\\fleet\\example\"; claude"));
        assert!(steps[0].contains("trust"));
        assert!(
            steps[1].starts_with(
                "Register-ScheduledTask -TaskName claude-rc -Xml ((Get-Content -Raw '"
            )
        );
        assert!(
            steps[1]
                .contains("-replace '__PLAYPILOT_TASK_USER__', \"$env:USERDOMAIN\\$env:USERNAME\"")
        );
        assert!(!steps[1].contains("APPDATA"));
        assert!(steps[1].ends_with("-replace '__PLAYPILOT_USERPROFILE__', $env:USERPROFILE)"));
        assert!(targets(&BOTH[1..], None, dir).is_err());
    }
}

mod roles_rules {
    use crate::render::roles::{
        GENERATED, PLUGIN_AGENTS, file_name, is_role_name, project_agents, role_file,
    };
    use crate::validate::parse;

    fn r(kind: &str, name: &str, spec: &str) -> crate::validate::Resource {
        let text = format!(
            "apiVersion = \"playpilot.io/v1\"\nkind = \"{kind}\"\n[metadata]\nname = \"{name}\"\n[spec]\n{spec}\n"
        );
        parse("t.toml", &text).unwrap()
    }

    fn fleet() -> Vec<crate::validate::Resource> {
        vec![
            r("Project", "alpha", "protected = [\"main\"]"),
            r("Project", "beta", "protected = [\"main\"]"),
            r("Role", "builder", "agent = \"playpilot:heavy-builder\""),
            r("Role", "implementer", "agent = \"playpilot:implementer\""),
            r("Role", "local", "agent = \"project-agent\""),
            r(
                "Session",
                "alpha-slices",
                "project = \"alpha\"\nrole = \"implementer\"",
            ),
            r(
                "Session",
                "alpha-local",
                "project = \"alpha\"\nrole = \"local\"",
            ),
            r(
                "Session",
                "alpha-more",
                "project = \"alpha\"\nrole = \"implementer\"",
            ),
        ]
    }

    #[test]
    fn plain_role_names_only() {
        for ok in ["implementer", "heavy-builder", "agent2"] {
            assert!(is_role_name(ok), "{ok}");
        }
        for bad in [
            "",
            "Implementer",
            "-a",
            "a-",
            "a--b",
            "a_b",
            "../x",
            "a/b",
            "2a",
        ] {
            assert!(!is_role_name(bad), "{bad}");
        }
        assert!(role_file("../implementer").is_err());
        assert!(role_file("no-such-agent").is_err());
    }

    #[test]
    fn sessions_pick_the_agents_and_others_fall_back_to_every_role() {
        let f = fleet();
        assert_eq!(project_agents(&f, "alpha").unwrap(), ["implementer"]);
        assert_eq!(
            project_agents(&f, "beta").unwrap(),
            ["heavy-builder", "implementer"]
        );
        assert!(project_agents(&f, "gamma").is_err());

        let mut ghost = fleet();
        ghost.push(r("Role", "ghost", "agent = \"playpilot:ghost\""));
        ghost.push(r(
            "Session",
            "beta-ghost",
            "project = \"beta\"\nrole = \"ghost\"",
        ));
        assert!(
            project_agents(&ghost, "beta")
                .unwrap_err()
                .contains("ghost")
        );
        let mut odd = fleet();
        odd.push(r("Role", "odd", "agent = \"playpilot:Odd_Name\""));
        odd.push(r(
            "Session",
            "beta-odd",
            "project = \"beta\"\nrole = \"odd\"",
        ));
        assert!(project_agents(&odd, "beta").is_err());
        let mut missing = fleet();
        missing.push(r(
            "Session",
            "beta-x",
            "project = \"beta\"\nrole = \"nobody\"",
        ));
        assert!(project_agents(&missing, "beta").is_err());
    }

    #[test]
    fn role_file_marks_the_plugin_text_as_generated() {
        for (name, source) in PLUGIN_AGENTS {
            let text = role_file(name).unwrap();
            assert!(
                text.starts_with(&format!("---\nname: playpilot-{name}\n")),
                "{text}"
            );
            let (_, body) = text[4..].split_once("\n---\n").unwrap();
            assert!(body.starts_with(&format!("{GENERATED}\n")), "{text}");
            let plain = source.replace("\r\n", "\n").replacen(
                &format!("\nname: {name}\n"),
                &format!("\nname: playpilot-{name}\n"),
                1,
            );
            assert_eq!(text.replacen(&format!("{GENERATED}\n"), "", 1), plain);
            assert!(!text.contains('\r'));
        }
        assert_eq!(file_name("implementer"), "playpilot-implementer.md");
    }
}

mod migrate_rules {
    use crate::migrate::cli::parse;
    use crate::migrate::{Outcome, Registry, Step, has_comments, migrate_text};
    use toml::{Table, Value};

    const V0: &str = "test.example/v0";
    const V1: &str = "playpilot.io/v1";
    const V2: &str = "test.example/v2";

    /// Fake v0 -> v1: `spec.lane` (one string) became `spec.lanes` (a list).
    fn lane_to_lanes(t: &mut Table) -> Result<(), String> {
        let spec = t
            .get_mut("spec")
            .and_then(Value::as_table_mut)
            .ok_or("spec is required")?;
        if let Some(v) = spec.remove("lane") {
            spec.insert("lanes".into(), Value::Array(vec![v]));
        }
        Ok(())
    }

    fn no_change(_: &mut Table) -> Result<(), String> {
        Ok(())
    }

    fn fake() -> Registry {
        Registry {
            versions: vec![V0, V1, V2],
            steps: vec![
                Step {
                    from: V1,
                    to: V2,
                    rewrite: no_change,
                },
                Step {
                    from: V0,
                    to: V1,
                    rewrite: lane_to_lanes,
                },
            ],
        }
    }

    fn project(api: &str, body: &str) -> String {
        format!(
            "apiVersion = \"{api}\"   # version line\nkind = \"Project\"\n[metadata]\nname = \"p\"\n[spec]\n{body}"
        )
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn builtin_knows_only_v1_and_v1_is_a_no_op() {
        let r = Registry::builtin();
        assert_eq!(r.newest(), V1);
        assert!(r.plan(V1, V1).unwrap().is_empty());
        let text = project(V1, "lanes = [\"a\"]\n");
        assert_eq!(migrate_text(&r, "f", &text, V1), Ok(Outcome::Unchanged));
    }

    #[test]
    fn unknown_and_newer_versions_are_errors() {
        let r = fake();
        assert!(
            r.plan("other/v9", V1)
                .unwrap_err()
                .contains("unknown apiVersion")
        );
        assert!(
            r.plan(V1, "other/v9")
                .unwrap_err()
                .contains("unknown target")
        );
        assert!(
            r.plan(V2, V1)
                .unwrap_err()
                .contains("newer than the target")
        );
        let builtin = Registry::builtin();
        assert!(migrate_text(&builtin, "f", &project(V2, ""), V1).is_err());
        assert!(migrate_text(&builtin, "f", "kind = \"Lane\"\n", V1).is_err());
        assert!(migrate_text(&builtin, "f", "not toml = = 1", V1).is_err());
    }

    #[test]
    fn plans_chain_steps_in_order() {
        let r = fake();
        let steps = r.plan(V0, V2).unwrap();
        let path: Vec<_> = steps.iter().map(|s| (s.from, s.to)).collect();
        assert_eq!(path, vec![(V0, V1), (V1, V2)]);
        assert_eq!(r.plan(V0, V1).unwrap().len(), 1);
        let gap = Registry {
            versions: vec![V0, V1, V2],
            steps: vec![],
        };
        assert!(gap.plan(V0, V2).unwrap_err().contains("no migration step"));
    }

    #[test]
    fn chained_rewrite_applies_every_step() {
        let out = migrate_text(&fake(), "f", &project(V0, "lane = \"a\"\n"), V2).unwrap();
        let Outcome::Rewrite { from, text, lossy } = out else {
            panic!("expected a rewrite");
        };
        assert_eq!(from, V0);
        assert!(lossy, "the field rewrite cannot keep the comment");
        let t: Table = text.parse().unwrap();
        assert_eq!(t["apiVersion"].as_str(), Some(V2));
        assert_eq!(t["spec"]["lanes"], Value::Array(vec!["a".into()]));
        assert!(t["spec"].get("lane").is_none());
    }

    #[test]
    fn version_only_bump_keeps_comments() {
        let text = project(V1, "# keep me\nlanes = [\"a\"]  # and me\n");
        let out = migrate_text(&fake(), "f", &text, V2).unwrap();
        let Outcome::Rewrite {
            text: new, lossy, ..
        } = out
        else {
            panic!("expected a rewrite");
        };
        assert!(!lossy);
        assert_eq!(new, text.replace(V1, V2));
    }

    #[test]
    fn rewrite_without_comments_is_not_lossy() {
        let text = "apiVersion = \"test.example/v0\"\nkind = \"Project\"\n[metadata]\nname = \"p#1\"\n[spec]\nlane = \"a\"\n";
        let out = migrate_text(&fake(), "f", text, V1).unwrap();
        assert!(
            matches!(out, Outcome::Rewrite { lossy: false, .. }),
            "{out:?}"
        );
    }

    #[test]
    fn finds_comments_outside_strings_only() {
        assert!(has_comments("a = 1 # c\n"));
        assert!(has_comments("# top\na = 1\n"));
        assert!(!has_comments("a = \"x#y\"\nb = 'p#q'\n"));
        assert!(!has_comments("a = \"\"\"\nx # y\n\"\"\"\nb = '''#'''\n"));
        assert!(!has_comments("a = \"q\\\"#\"\n"));
        assert!(has_comments("a = \"q\\\\\" # c\n"));
    }

    #[test]
    fn check_refuse_force_and_write_on_disk() {
        use crate::migrate::cli::{Args, run};
        let dir = std::env::temp_dir().join(format!("playpilot-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("nested")).unwrap();
        let bump = dir.join("bump.toml");
        let field = dir.join("nested").join("field.toml");
        std::fs::write(&bump, project(V1, "lanes = []\n")).unwrap();
        std::fs::write(&field, project(V0, "lane = \"a\"\n")).unwrap();
        let a = |check, force| Args {
            dir: dir.display().to_string(),
            to: Some(V2.into()),
            check,
            force,
        };
        let before = std::fs::read_to_string(&field).unwrap();
        assert_eq!(run(&a(true, false), &fake()), Ok(false));
        assert_eq!(
            run(&a(false, false), &fake()),
            Ok(false),
            "lossy needs --force"
        );
        assert_eq!(std::fs::read_to_string(&field).unwrap(), before);
        assert_eq!(run(&a(false, true), &fake()), Ok(true));
        assert!(
            std::fs::read_to_string(&bump)
                .unwrap()
                .contains("# version line")
        );
        assert!(
            std::fs::read_to_string(&field)
                .unwrap()
                .contains("lanes = [\"a\"]")
        );
        assert_eq!(run(&a(true, false), &fake()), Ok(true), "now clean");
        std::fs::write(dir.join("bad.toml"), project("other/v9", "")).unwrap();
        assert!(run(&a(true, false), &fake()).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parses_cli_arguments() {
        let a = parse(args(&["--check", "--to", V1, "fleet"])).unwrap();
        assert!(a.check && !a.force);
        assert_eq!((a.dir.as_str(), a.to.as_deref()), ("fleet", Some(V1)));
        let b = parse(args(&["fleet", "--force"])).unwrap();
        assert!(b.force && !b.check && b.to.is_none());
        assert!(parse(args(&[])).is_none());
        assert!(parse(args(&["--check"])).is_none());
        assert!(parse(args(&["--to"])).is_none());
        assert!(parse(args(&["a", "b"])).is_none());
        assert!(parse(args(&["--check", "--check", "a"])).is_none());
        assert!(parse(args(&["--help"])).is_none());
    }
}

#[test]
fn policy_plugins_run_only_after_the_core_allows() {
    let p = Policy::default();
    let value = format!("{}=missing.wasm", "0".repeat(64));
    let plugins = Some(std::ffi::OsStr::new(&value));
    let core = decide_with_plugins(&p, &bash("git push --force origin main"), plugins).unwrap_err();
    assert!(!core.0.contains("policy plugins"), "{}", core.0);
    let gate = decide_with_plugins(&p, &bash("git status"), plugins).unwrap_err();
    assert!(gate.0.contains("policy plugins fail closed"), "{}", gate.0);
    let edit = serde_json::json!({"tool_name": "Edit", "tool_input": {}}).to_string();
    assert!(decide_with_plugins(&p, &edit, plugins).is_ok());
    assert!(decide_with_plugins(&p, &bash("git status"), None).is_ok());
}
