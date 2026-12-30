//! Performing effects, without Python.

use europa_core::DiscoveryError;

use crate::runner::{Backend, LocalBackend};
use crate::session::FindError;
use crate::tests::scripted::case_dir;

#[tokio::test]
async fn every_search_reads_the_configuration_again() {
    let dir = case_dir("find");
    let config = dir.join("config.toml");
    std::fs::write(&config, "[kernel").expect("write");
    let backend = LocalBackend {
        notebook: dir.join("nb.ipynb"),
        config: Some(config.clone()),
    };
    let Err(FindError::Config(error)) = backend.find().await else {
        panic!("the broken file is not reported");
    };
    assert_eq!(error.path, config);

    let text = "[kernel]\npython = \"py/bin/python\"\n";
    std::fs::write(&config, text).expect("write");
    let relative = DiscoveryError::ConfigNotAbsolute {
        path: "py/bin/python".into(),
    };
    let expected = Err(FindError::Discovery {
        error: relative,
        config: Some(config),
    });
    assert_eq!(backend.find().await, expected);
}
