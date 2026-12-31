//! Reading the configuration file.

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;

use crate::config;
use crate::tests::scripted::case_dir;

#[test]
fn the_config_file_is_under_xdg_or_home() {
    let os = |text: &str| Some(OsString::from(text));
    let under_xdg = Some("/x/europa/config.toml".into());
    assert_eq!(config::path(os("/x"), os("/h")), under_xdg);
    assert_eq!(config::path(os("/x"), None), under_xdg);
    for xdg in [None, os(""), os("x")] {
        let under_home = Some("/h/.config/europa/config.toml".into());
        assert_eq!(config::path(xdg.clone(), os("/h")), under_home, "{xdg:?}");
    }
    for home in [None, os(""), os("h")] {
        assert_eq!(config::path(None, home.clone()), None, "{home:?}");
    }
}

#[test]
fn only_kernel_python_is_taken() {
    let text = "[kernel]\npython = \"/p/bin/python\"\n";
    assert_eq!(config::parse(text), Ok(Some("/p/bin/python".into())));
    for text in [
        "",
        "[editor]\ntheme = \"x\"\n",
        "[kernel]\n",
        "[kernel]\nother = 1\n",
    ] {
        assert_eq!(config::parse(text), Ok(None), "{text:?}");
    }
    // The search judges paths, so they are handed on as written.
    for value in ["~/py", "py/bin/python"] {
        let text = format!("[kernel]\npython = \"{value}\"\n");
        assert_eq!(config::parse(&text), Ok(Some(value.into())));
    }
}

#[test]
fn a_config_that_cannot_be_used_says_why() {
    let reason = config::parse("a = 1\n[kernel\n").expect_err("not TOML");
    assert!(reason.contains("line 2"), "{reason}");
    let not_a_table = Err("kernel is not a table".to_owned());
    assert_eq!(config::parse("kernel = 1\n"), not_a_table);
    let not_a_string = Err("kernel.python is not a string".to_owned());
    assert_eq!(config::parse("[kernel]\npython = 1\n"), not_a_string);
}

#[test]
fn a_missing_config_file_is_no_config() {
    let path = case_dir("config-missing").join("config.toml");
    assert_eq!(config::read(&path), Ok(None));
    assert!(!path.exists());
}

#[test]
fn a_config_file_that_cannot_be_read_is_an_error() {
    let dir = case_dir("config-broken");
    let latin1 = dir.join("latin1.toml");
    std::fs::write(&latin1, b"[kernel]\npython = \"\xe9\"\n").expect("write");
    let directory = dir.join("directory.toml");
    std::fs::create_dir(&directory).expect("create");
    let broken = dir.join("broken.toml");
    std::fs::write(&broken, "[kernel").expect("write");
    let mut paths = vec![latin1, directory, broken];
    let hidden = dir.join("hidden.toml");
    std::fs::write(&hidden, "").expect("write");
    let none = std::fs::Permissions::from_mode(0o000);
    std::fs::set_permissions(&hidden, none).expect("chmod");
    // Root reads it anyway, which leaves nothing to check.
    if std::fs::read(&hidden).is_err() {
        paths.push(hidden);
    }

    for path in paths {
        let modified = || std::fs::metadata(&path).and_then(|data| data.modified());
        let before = modified().expect("metadata");
        let error = config::read(&path).expect_err("cannot be used");
        assert_eq!(error.path, path);
        assert!(!error.reason.is_empty(), "{path:?}");
        assert_eq!(modified().expect("metadata"), before, "{path:?}");
    }
}
