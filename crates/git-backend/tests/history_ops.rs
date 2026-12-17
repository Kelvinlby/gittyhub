//! Line discards and history rewriting against real temporary repositories.

use git_backend::{Location, LogQuery, Rewrite};

fn repo(name: &str) -> (Location, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("gittyhub-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let loc = Location::Local(dir.clone());
    loc.git(&["init", "-q", "-b", "main"]).unwrap();
    loc.git(&["config", "user.name", "T"]).unwrap();
    loc.git(&["config", "user.email", "t@example.com"]).unwrap();
    (loc, dir)
}

fn commit(loc: &Location, file: &str, text: &str, msg: &str) {
    loc.write_file(file, text.as_bytes()).unwrap();
    git_backend::stage_all(loc).unwrap();
    git_backend::commit(loc, msg, false, &git_backend::SignOff::None).unwrap();
}

fn subjects(loc: &Location) -> Vec<String> {
    let q = LogQuery {
        limit: 20,
        ..Default::default()
    };
    git_backend::log(loc, &q)
        .unwrap()
        .into_iter()
        .map(|c| c.subject)
        .collect()
}

#[test]
fn discard_single_line() {
    let (loc, dir) = repo("lines");
    commit(&loc, "f.txt", "a\nb\nc\nd\n", "init");
    loc.write_file("f.txt", b"a\nB\nc\nD\n").unwrap();
    let st = git_backend::status(&loc).unwrap();
    let diff = git_backend::worktree_diff(&loc, &st.files[0]).unwrap();
    let file = &git_backend::parse_diff(&diff)[0];
    // Find the "+B" line in the first hunk and discard just that.
    let body: Vec<&str> = file.hunks[0].lines().skip(1).collect();
    let idx = body.iter().position(|l| *l == "+B").unwrap();
    let sel = git_backend::expand_to_changes(file, &[(0, idx)]);
    git_backend::discard_lines(&loc, file, &sel).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("f.txt")).unwrap(),
        "a\nb\nc\nD\n"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn squash_fixup_drop_reword() {
    let (loc, dir) = repo("rewrite");
    commit(&loc, "a", "1\n", "one");
    commit(&loc, "b", "2\n", "two");
    commit(&loc, "c", "3\n", "three");
    commit(&loc, "d", "4\n", "four");
    // Uncommitted work must survive (autostash).
    loc.write_file("a", b"dirty\n").unwrap();

    let oid = |n: usize| {
        loc.git(&["rev-parse", &format!("HEAD~{n}")])
            .unwrap()
            .trim()
            .to_owned()
    };
    git_backend::rewrite(&loc, &oid(1), Rewrite::Squash).unwrap(); // three -> two
    assert_eq!(subjects(&loc), ["four", "two", "one"]);
    let msg = git_backend::head_message(&loc).unwrap();
    assert!(msg.starts_with("four"));
    git_backend::rewrite(&loc, &oid(0), Rewrite::Fixup).unwrap(); // four -> two
    assert_eq!(subjects(&loc), ["two", "one"]);
    git_backend::rewrite(&loc, &oid(1), Rewrite::Reword("uno\n\nbody".into())).unwrap();
    assert_eq!(subjects(&loc), ["two", "uno"]);
    git_backend::rewrite(&loc, &oid(0), Rewrite::Reword("dos".into())).unwrap();
    assert_eq!(subjects(&loc), ["dos", "uno"]);
    git_backend::rewrite(&loc, &oid(1), Rewrite::Drop).unwrap(); // drop root
    assert_eq!(subjects(&loc), ["dos"]);
    assert!(
        !dir.join("a").exists() || std::fs::read_to_string(dir.join("a")).unwrap() == "dirty\n"
    );
    assert!(dir.join("d").exists() && dir.join("c").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn commit_only_included_files() {
    let (loc, dir) = repo("include");
    commit(&loc, "a", "1\n", "init");
    loc.write_file("a", b"2\n").unwrap();
    loc.write_file("b", b"new\n").unwrap();
    // Pre-stage the file that will be excluded, as an external tool might.
    git_backend::stage(&loc, &["b"]).unwrap();
    git_backend::commit_paths(
        &loc,
        &["a"],
        &["b"],
        "only a",
        false,
        &git_backend::SignOff::None,
    )
    .unwrap();
    let files = git_backend::commit_files(&loc, "HEAD").unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "a");
    let st = git_backend::status(&loc).unwrap();
    assert_eq!(st.files.len(), 1);
    assert!(st.files[0].untracked());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rebase_state_ignores_stale_rebase_head() {
    use git_backend::RepoState;
    let (loc, dir) = repo("rebase-state");
    commit(&loc, "f", "base\n", "base");
    loc.git(&["checkout", "-q", "-b", "side"]).unwrap();
    commit(&loc, "f", "side\n", "side");
    loc.git(&["checkout", "-q", "main"]).unwrap();
    commit(&loc, "f", "main\n", "main");
    loc.git(&["checkout", "-q", "side"]).unwrap();
    assert!(loc.git(&["rebase", "main"]).is_err());
    assert_eq!(git_backend::repo_state(&loc), RepoState::Rebasing);
    git_backend::abort_op(&loc, RepoState::Rebasing).unwrap();
    assert_eq!(git_backend::repo_state(&loc), RepoState::Clean);
    // Git can leave REBASE_HEAD behind once a rebase is over; that alone is not a rebase.
    let head = loc.git(&["rev-parse", "HEAD"]).unwrap();
    loc.git(&["update-ref", "REBASE_HEAD", head.trim()])
        .unwrap();
    assert_eq!(git_backend::repo_state(&loc), RepoState::Clean);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sign_off_default_and_custom() {
    let (loc, dir) = repo("signoff");
    let msg = |rev: &str| loc.git(&["log", "-1", "--format=%B", rev]).unwrap();
    loc.write_file("a", b"1\n").unwrap();
    git_backend::stage_all(&loc).unwrap();
    git_backend::commit(&loc, "default", false, &git_backend::SignOff::Identity).unwrap();
    assert!(
        msg("HEAD").contains("Signed-off-by: T <t@example.com>"),
        "{}",
        msg("HEAD")
    );

    loc.write_file("a", b"2\n").unwrap();
    git_backend::stage_all(&loc).unwrap();
    let custom = git_backend::SignOff::new(true, "  Jane Doe <jane@example.com> ");
    git_backend::commit(&loc, "custom", false, &custom).unwrap();
    assert!(
        msg("HEAD").contains("Signed-off-by: Jane Doe <jane@example.com>"),
        "{}",
        msg("HEAD")
    );
    assert_eq!(
        git_backend::SignOff::new(false, "x"),
        git_backend::SignOff::None
    );
    assert_eq!(
        git_backend::signoff_identity(&loc).as_deref(),
        Some("T <t@example.com>")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn commit_metadata() {
    let (loc, dir) = repo("meta");
    commit(&loc, "a", "1\n2\n", "first");
    loc.write_file("a", b"1\nchanged\n3\n").unwrap();
    loc.write_file("b", b"x\n").unwrap();
    git_backend::stage_all(&loc).unwrap();
    git_backend::commit(
        &loc,
        "second\n\nwith a body",
        false,
        &git_backend::SignOff::None,
    )
    .unwrap();
    let m = git_backend::commit_meta(&loc, "HEAD").unwrap();
    assert_eq!(m.subject, "second");
    assert_eq!(m.body, "with a body");
    assert_eq!(m.author, "T");
    assert_eq!(m.parents.len(), 1);
    assert_eq!((m.files_changed, m.insertions, m.deletions), (2, 3, 1));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn clone_and_fetch_report_progress() {
    let (src, dir) = repo("progress-src");
    for i in 0..30 {
        commit(
            &src,
            &format!("f{i}"),
            &format!("{i}\n").repeat(200),
            &format!("c{i}"),
        );
    }
    let dest = std::env::temp_dir().join(format!("gittyhub-progress-dst-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dest);
    let url = format!("file://{}", dir.display());
    let mut phases: Vec<String> = Vec::new();
    let mut last = None;
    git_backend::clone_with_progress(
        &Location::Local("/".into()),
        &url,
        dest.to_str().unwrap(),
        &mut |p| {
            if !phases.contains(&p.phase) {
                phases.push(p.phase.clone());
            }
            last = Some(p);
        },
    )
    .unwrap();
    assert!(
        phases.iter().any(|p| p == "Receiving objects"),
        "{phases:?}"
    );
    let last = last.unwrap();
    assert!(last.done || last.percent == Some(100), "{last:?}");

    // Fetch after a new upstream commit also reports progress, and errors carry git's message.
    commit(&src, "late", "late\n", "late");
    let clone = Location::Local(dest.clone());
    let mut n = 0;
    git_backend::fetch_with_progress(&clone, &mut |_| n += 1).unwrap();
    assert!(n > 0);
    let err = clone
        .git_streaming(&["fetch", "no-such-remote"], &mut |_| {})
        .unwrap_err()
        .to_string();
    assert!(err.contains("no-such-remote"), "{err}");

    std::fs::remove_dir_all(dir).unwrap();
    std::fs::remove_dir_all(dest).unwrap();
}

#[test]
fn init_defaults_to_main() {
    let dir = std::env::temp_dir().join(format!("gittyhub-init-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let loc = Location::Local(dir.clone());
    git_backend::init(&loc).unwrap();
    let head = std::fs::read_to_string(dir.join(".git/HEAD")).unwrap();
    // A user-set init.defaultBranch is honoured, so only assert main when none is set.
    if git_backend::config_get(&loc.with_path("/"), "init.defaultBranch").is_none() {
        assert_eq!(head.trim(), "ref: refs/heads/main");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn squash_range_in_middle() {
    let (loc, _dir) = repo("squash-range");
    for (f, m) in [
        ("a", "one"),
        ("b", "two"),
        ("c", "three"),
        ("d", "four"),
        ("e", "five"),
    ] {
        commit(&loc, f, f, m);
    }
    let two = loc.git(&["rev-parse", "HEAD~3"]).unwrap();
    let three = loc.git(&["rev-parse", "HEAD~2"]).unwrap();
    let four = loc.git(&["rev-parse", "HEAD~1"]).unwrap();
    let msgs = git_backend::messages_of(
        &loc,
        &[two.trim().into(), three.trim().into(), four.trim().into()],
    )
    .unwrap();
    assert!(msgs.contains("two") && msgs.contains("four"));
    git_backend::squash_range(&loc, two.trim(), 3, "combined").unwrap();
    assert_eq!(subjects(&loc), ["five", "combined", "one"]);
    let files = loc.git(&["ls-tree", "--name-only", "HEAD~1"]).unwrap();
    assert_eq!(files.lines().collect::<Vec<_>>(), ["a", "b", "c", "d"]);
}

#[test]
fn drop_range_of_dependent_commits() {
    // Each commit edits the same line, so dropping them one at a time oldest-first conflicts.
    let (loc, dir) = repo("drop-range");
    commit(&loc, "f", "0\n", "c0");
    commit(&loc, "f", "1\n", "c1");
    commit(&loc, "f", "2\n", "c2");
    commit(&loc, "f", "3\n", "c3");
    let c2 = loc.git(&["rev-parse", "HEAD~1"]).unwrap();
    std::fs::write(dir.join("g"), "x").unwrap();
    // Run reaching HEAD: reset, keeping the untracked file.
    git_backend::drop_range(&loc, c2.trim(), 2).unwrap();
    assert_eq!(subjects(&loc), ["c1", "c0"]);
    assert!(dir.join("g").exists());
    // Run in the middle: one rebase.
    commit(&loc, "h", "h\n", "c4");
    let c1 = loc.git(&["rev-parse", "HEAD~1"]).unwrap();
    git_backend::drop_range(&loc, c1.trim(), 1).unwrap();
    assert_eq!(subjects(&loc), ["c4", "c0"]);
}

#[test]
fn commit_and_stage_already_staged_deletion() {
    let (loc, dir) = repo("staged-del");
    commit(&loc, "a.txt", "a\n", "init");
    commit(&loc, "b.txt", "b\n", "second");
    loc.git(&["rm", "-q", "a.txt"]).unwrap();
    loc.write_file("b.txt", b"B\n").unwrap();
    git_backend::stage(&loc, &["a.txt"]).unwrap();
    git_backend::commit_paths(
        &loc,
        &["a.txt", "b.txt"],
        &[],
        "del",
        false,
        &git_backend::SignOff::None,
    )
    .unwrap();
    assert_eq!(loc.git(&["ls-files"]).unwrap(), "b.txt\n");
    assert!(loc.git(&["status", "--porcelain"]).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}
