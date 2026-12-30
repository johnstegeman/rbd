//! Formula search and `formula list` (spec: molecules-and-formulas, "Search
//! and `formula list`").
//!
//! The search reads `RBD_FORMULA_PATH` and the account home from the process
//! environment, so the tests in this binary serialise on one lock and restore
//! every variable they set.

mod common;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use rbd_core::{
    canonicalize, find_formula, formula_dirs, list_formulas, read_formula_file, split_formula_path,
    Error, FormulaHit,
};

/// Process env is global: one test at a time sees the variables it sets.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn lock() -> MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

/// Set environment variables for one test and restore them on drop.
struct EnvGuard {
    saved: Vec<(OsString, Option<OsString>)>,
}

impl EnvGuard {
    fn set(vars: &[(&str, Option<PathBuf>)]) -> EnvGuard {
        let saved = vars
            .iter()
            .map(|(key, value)| {
                let key = OsString::from(key);
                let previous = std::env::var_os(&key);
                match value {
                    Some(value) => std::env::set_var(&key, value),
                    None => std::env::remove_var(&key),
                }
                (key, previous)
            })
            .collect();
        EnvGuard { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, previous) in &self.saved {
            match previous {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

/// A fresh store directory and its account home: `common::fresh` gives the
/// store's `data` path, so the store (`.rbd`) directory is its parent. Both
/// paths are canonical, as the account-home lookup canonicalises `HOME`.
fn workspace(tag: &str) -> (PathBuf, PathBuf) {
    let data = common::fresh(tag);
    let root = canonicalize(data.parent().expect("the data path has a parent"));
    let home = root.join("home");
    std::fs::create_dir_all(&home).expect("create the fixture home");
    (root, home)
}

/// A minimal valid formula with one step.
fn formula(name: &str, description: &str, version: &str) -> String {
    format!(
        r#"
formula = "{name}"
description = "{description}"
version = {version}

[[steps]]
id = "only"
title = "Only step"
"#
    )
}

fn write(dir: &Path, file: &str, text: &str) {
    std::fs::create_dir_all(dir).expect("create the formula dir");
    std::fs::write(dir.join(file), text).expect("write the formula file");
}

fn path_env(value: &Path) -> Option<PathBuf> {
    Some(value.to_path_buf())
}

/// One expected `formula list` row.
fn hit(
    name: &str,
    description: Option<&str>,
    version: Option<&str>,
    source: &Path,
    shadowed: bool,
) -> FormulaHit {
    FormulaHit {
        name: name.to_string(),
        description: description.map(str::to_string),
        version: version.map(str::to_string),
        source: source.display().to_string(),
        shadowed,
    }
}

#[test]
fn split_formula_path_splits_on_the_given_separator() {
    assert_eq!(
        split_formula_path("/a::/b", ':'),
        vec![PathBuf::from("/a"), PathBuf::from("/b")]
    );
    assert_eq!(
        split_formula_path(r"C:\x;C:\y", ';'),
        vec![PathBuf::from(r"C:\x"), PathBuf::from(r"C:\y")]
    );
    assert!(split_formula_path("", ':').is_empty());
}

#[test]
fn formula_dirs_orders_the_path_entries_then_the_store_dir_then_the_home_dir() {
    let _locked = lock();
    let (store, home) = workspace("formula-dirs");
    let first = store.join("first");
    let second = store.join("second");
    std::fs::create_dir_all(&first).expect("create first");
    std::fs::create_dir_all(&second).expect("create second");
    let path_value = PathBuf::from(format!("{}:{}", first.display(), second.display()));
    let _env = EnvGuard::set(&[
        ("HOME", Some(home.clone())),
        ("USERPROFILE", Some(home.clone())),
        ("RBD_FORMULA_PATH", Some(path_value)),
    ]);

    assert_eq!(
        formula_dirs(&store),
        vec![
            first,
            second,
            store.join("formulas"),
            home.join(".rbd").join("formulas"),
        ]
    );
}

#[test]
fn a_relative_path_entry_resolves_against_the_working_directory() {
    let _locked = lock();
    let (store, home) = workspace("formula-relative");
    let _env = EnvGuard::set(&[
        ("HOME", Some(home.clone())),
        ("USERPROFILE", Some(home.clone())),
        ("RBD_FORMULA_PATH", path_env(Path::new("rel"))),
    ]);

    let cwd = std::env::current_dir().expect("the current directory");
    assert_eq!(
        formula_dirs(&store).first(),
        Some(&cwd.join("rel")),
        "a relative entry is resolved against the working directory"
    );
}

#[test]
fn a_directory_named_twice_on_the_path_is_visited_once() {
    let _locked = lock();
    let (store, home) = workspace("formula-dedup");
    let env_dir = store.join("env");
    let store_dir = store.join("formulas");
    write(
        &env_dir,
        "demo.formula.toml",
        &formula("demo", "From the env dir", "1"),
    );
    write(
        &store_dir,
        "other.formula.toml",
        &formula("other", "From the store dir", "2"),
    );
    // The env dir twice, and the store dir named as well although
    // `<store>/formulas` is on the search path anyway.
    let path_value = PathBuf::from(format!(
        "{}:{}:{}",
        env_dir.display(),
        env_dir.display(),
        store_dir.display()
    ));
    let _env = EnvGuard::set(&[
        ("HOME", Some(home.clone())),
        ("USERPROFILE", Some(home.clone())),
        ("RBD_FORMULA_PATH", Some(path_value)),
    ]);

    let hits = list_formulas(&store).expect("list the formulas");
    assert_eq!(
        hits,
        vec![
            hit("demo", Some("From the env dir"), Some("1"), &env_dir, false),
            hit(
                "other",
                Some("From the store dir"),
                Some("2"),
                &store_dir,
                false
            ),
        ],
        "a directory named twice is visited once, so nothing shadows itself"
    );
    assert_eq!(
        find_formula(&store, "other").expect("other is found"),
        store_dir.join("other.formula.toml")
    );
}

#[test]
fn find_formula_finds_the_first_hit_and_reports_every_dir_when_missing() {
    let _locked = lock();
    let (store, home) = workspace("formula-find");
    let env_dir = store.join("env");
    let store_dir = store.join("formulas");
    let home_dir = home.join(".rbd").join("formulas");
    write(
        &env_dir,
        "demo.formula.toml",
        &formula("demo", "From the env dir", "1"),
    );
    write(
        &store_dir,
        "demo.formula.toml",
        &formula("demo", "From the store dir", "2"),
    );
    write(
        &home_dir,
        "other.formula.toml",
        &formula("other", "From the home dir", "3"),
    );
    let _env = EnvGuard::set(&[
        ("HOME", Some(home.clone())),
        ("USERPROFILE", Some(home.clone())),
        ("RBD_FORMULA_PATH", path_env(&env_dir)),
    ]);

    // The first directory in search order wins.
    let found = find_formula(&store, "demo").expect("demo is found");
    assert_eq!(found, env_dir.join("demo.formula.toml"));
    let parsed = read_formula_file(&found, "demo").expect("read the hit");
    assert_eq!(parsed.description.as_deref(), Some("From the env dir"));
    assert_eq!(parsed.version.as_deref(), Some("1"));

    // A name only the user directory holds is still found.
    let found = find_formula(&store, "other").expect("other is found");
    assert_eq!(found, home_dir.join("other.formula.toml"));

    // No hit anywhere is exit 3 and names every candidate directory, with no
    // marking when every candidate was searched.
    let err = find_formula(&store, "missing").expect_err("missing is not found");
    assert!(matches!(err, Error::NotFound(_)), "got {err:?}");
    assert_eq!(err.exit_code(), 3);
    for dir in [&env_dir, &store_dir, &home_dir] {
        assert!(
            err.message().contains(&dir.display().to_string()),
            "message {:?} should name {}",
            err.message(),
            dir.display()
        );
    }
    for dir in [&env_dir, &store_dir, &home_dir] {
        assert!(
            !err.message().contains(&format!("{} (", dir.display())),
            "a directory that was searched carries no marking: {:?}",
            err.message()
        );
    }
}

#[test]
fn find_formula_marks_a_missing_path_entry() {
    let _locked = lock();
    let (store, home) = workspace("formula-typo");
    let store_dir = store.join("formulas");
    let home_dir = home.join(".rbd").join("formulas");
    write(
        &store_dir,
        "demo.formula.toml",
        &formula("demo", "From the store dir", "1"),
    );
    write(
        &home_dir,
        "other.formula.toml",
        &formula("other", "From the home dir", "2"),
    );
    // A typo in `RBD_FORMULA_PATH`: the entry names a directory that is not
    // there, so it is a candidate the search cannot read.
    let typo = store.join("formlulas");
    let _env = EnvGuard::set(&[
        ("HOME", Some(home.clone())),
        ("USERPROFILE", Some(home.clone())),
        ("RBD_FORMULA_PATH", path_env(&typo)),
    ]);

    let err = find_formula(&store, "missing").expect_err("missing is not found");
    assert!(matches!(err, Error::NotFound(_)), "got {err:?}");
    assert_eq!(err.exit_code(), 3);
    let message = err.message();
    let marked = format!("{} (does not exist)", typo.display());
    assert!(
        message.contains(&marked),
        "message {message:?} should name the typo'd entry marked as missing"
    );
    for dir in [&store_dir, &home_dir] {
        let plain = dir.display().to_string();
        assert!(
            message.contains(&plain),
            "message {message:?} should name {plain}"
        );
        assert!(
            !message.contains(&format!("{plain} (")),
            "the directories that were read carry no marking: {message:?}"
        );
    }
    assert!(
        message.find(&typo.display().to_string()) < message.find(&store_dir.display().to_string()),
        "the message lists the candidates in search order: {message:?}"
    );
}

#[test]
fn find_formula_names_the_candidates_when_none_is_readable() {
    let _locked = lock();
    let (store, home) = workspace("formula-none-readable");
    let _env = EnvGuard::set(&[
        ("HOME", Some(home.clone())),
        ("USERPROFILE", Some(home.clone())),
        ("RBD_FORMULA_PATH", None),
    ]);

    // Neither candidate exists, so the search can read no directory at all;
    // both are still named and each is marked as missing.
    let err = find_formula(&store, "demo").expect_err("nothing is readable");
    assert!(matches!(err, Error::NotFound(_)), "got {err:?}");
    assert_eq!(err.exit_code(), 3);
    for dir in [store.join("formulas"), home.join(".rbd").join("formulas")] {
        let marked = format!("{} (does not exist)", dir.display());
        assert!(
            err.message().contains(&marked),
            "message {:?} should name {marked}",
            err.message()
        );
    }
}

#[test]
fn find_formula_skips_a_regular_file_in_the_path() {
    let _locked = lock();
    let (store, home) = workspace("formula-skip");
    let not_a_dir = store.join("notes.toml");
    std::fs::write(&not_a_dir, "formula = \"notes\"\n").expect("write the file");
    let store_dir = store.join("formulas");
    write(
        &store_dir,
        "demo.formula.toml",
        &formula("demo", "From the store dir", "1"),
    );
    let _env = EnvGuard::set(&[
        ("HOME", Some(home.clone())),
        ("USERPROFILE", Some(home.clone())),
        ("RBD_FORMULA_PATH", path_env(&not_a_dir)),
    ]);

    let found = find_formula(&store, "demo").expect("demo is found in the store dir");
    assert_eq!(found, store_dir.join("demo.formula.toml"));

    // The regular file is a candidate on the search path, so the not-found
    // message names it too, marked as not a directory.
    let err = find_formula(&store, "missing").expect_err("missing is not found");
    let marked = format!("{} (not a directory)", not_a_dir.display());
    assert!(
        err.message().contains(&marked),
        "message {:?} should name {marked}",
        err.message()
    );
}

#[test]
fn read_formula_file_reports_a_missing_file_as_not_found() {
    let data = common::fresh("formula-read-missing");
    let path = data.parent().expect("parent").join("nope.formula.toml");
    let err = read_formula_file(&path, "nope").expect_err("the file does not exist");
    assert_eq!(err.exit_code(), 3);
    assert!(
        err.message().contains("nope.formula.toml"),
        "message {:?} should name the file",
        err.message()
    );
}

#[test]
fn list_formulas_marks_later_hits_shadowed() {
    let _locked = lock();
    let (store, home) = workspace("formula-shadow");
    let env_dir = store.join("env");
    let store_dir = store.join("formulas");
    let home_dir = home.join(".rbd").join("formulas");
    write(
        &env_dir,
        "alpha.formula.toml",
        &formula("alpha", "Alpha from the env", "1"),
    );
    write(
        &store_dir,
        "alpha.formula.toml",
        &formula("alpha", "Alpha from the store", "2"),
    );
    write(
        &store_dir,
        "beta.formula.toml",
        &formula("beta", "Beta from the store", "3"),
    );
    write(
        &home_dir,
        "beta.formula.toml",
        &formula("beta", "Beta from home", "4"),
    );
    write(
        &home_dir,
        "gamma.formula.toml",
        &formula("gamma", "Gamma from home", "5"),
    );
    let _env = EnvGuard::set(&[
        ("HOME", Some(home.clone())),
        ("USERPROFILE", Some(home.clone())),
        ("RBD_FORMULA_PATH", path_env(&env_dir)),
    ]);

    let hits = list_formulas(&store).expect("list the formulas");
    assert_eq!(
        hits,
        vec![
            hit(
                "alpha",
                Some("Alpha from the env"),
                Some("1"),
                &env_dir,
                false
            ),
            hit(
                "alpha",
                Some("Alpha from the store"),
                Some("2"),
                &store_dir,
                true
            ),
            hit(
                "beta",
                Some("Beta from the store"),
                Some("3"),
                &store_dir,
                false
            ),
            hit("beta", Some("Beta from home"), Some("4"), &home_dir, true),
            hit(
                "gamma",
                Some("Gamma from home"),
                Some("5"),
                &home_dir,
                false
            ),
        ]
    );
}

#[test]
fn list_formulas_lists_a_broken_file_with_null_fields() {
    let _locked = lock();
    let (store, home) = workspace("formula-broken");
    let store_dir = store.join("formulas");
    // An unknown key: not in the strict subset.
    write(
        &store_dir,
        "broken.formula.toml",
        "formula = \"broken\"\nnope = 1\n\n[[steps]]\nid = \"only\"\ntitle = \"Only\"\n",
    );
    // The `formula` key does not match the file base.
    write(
        &store_dir,
        "renamed.formula.toml",
        &formula("elsewhere", "Not the file's name", "1"),
    );
    // Not a formula file at all: ignored.
    write(&store_dir, "notes.toml", "formula = \"notes\"\n");
    let _env = EnvGuard::set(&[
        ("HOME", Some(home.clone())),
        ("USERPROFILE", Some(home.clone())),
        ("RBD_FORMULA_PATH", None),
    ]);

    let hits = list_formulas(&store).expect("a broken file is listed, not an error");
    assert_eq!(
        hits,
        vec![
            hit("broken", None, None, &store_dir, false),
            hit("renamed", None, None, &store_dir, false),
        ]
    );
}
