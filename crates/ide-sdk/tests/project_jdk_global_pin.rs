//! Global / home-directory mise and asdf configs must not turn an Auto Java project into a
//! pinned project JDK, while project-local configs keep working and other tools are unchanged.
//! One test in its own binary: it points `HOME` / `MISE_*` / `ASDF_*` at a fake layout.
#![cfg(unix)]

use ide_core::settings::Settings;
use ide_core::version_managers::Tool;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn script(path: &Path, out: &str) {
    write(path, &format!("#!/bin/sh\necho '{out}'\n"));
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn jdk(home: &Path, version: &str) {
    write(&home.join("release"), &format!("IMPLEMENTOR=\"Eclipse Adoptium\"\nJAVA_VERSION=\"{version}\"\n"));
    script(&home.join("bin/java"), version);
}

#[test]
fn global_and_home_mise_configs_do_not_pin_auto_project_jdk() {
    let tmp = tempfile::tempdir().unwrap();
    let tmp = dunce::canonicalize(tmp.path()).unwrap();
    let home = tmp.join("home");
    let mise = tmp.join("mise");
    let asdf = tmp.join("asdf");
    let global_cfg = tmp.join("global-mise.toml");

    // SAFETY: the only test in this binary; no other thread reads or mutates the environment.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("MISE_DATA_DIR", &mise);
        std::env::set_var("ASDF_DATA_DIR", &asdf);
        std::env::set_var("MISE_GLOBAL_CONFIG_FILE", &global_cfg);
        std::env::remove_var("JAVA_HOME");
        std::env::remove_var("MVND_HOME");
    }

    let installs = mise.join("installs");
    let jdk_21 = installs.join("java/21.0.2/Contents/Home");
    let jdk_25 = installs.join("java/25.0.1");
    jdk(&installs.join("java/17.0.10"), "17.0.10");
    jdk(&jdk_21, "21.0.2");
    jdk(&jdk_25, "25.0.1");
    script(&installs.join("node/20.11.1/bin/node"), "v20.11.1");

    // Global mise config pins Java 21 and Node 20.
    write(&global_cfg, "[tools]\njava = '21'\nnode = '20'\n");

    // Project outside $HOME with no local version-manager files.
    let external_project = tmp.join("external/app");
    std::fs::create_dir_all(&external_project).unwrap();
    let s = Settings::default();

    assert_eq!(
        ide_sdk::apply::project_jdk(&external_project, &s),
        None,
        "global MISE_GLOBAL_CONFIG_FILE must not become project_jdk under Auto"
    );
    assert_eq!(
        ide_sdk::apply::maven_jdk(&external_project, &s, None).map(|j| (j.major, j.home)),
        Some((21, jdk_21.clone())),
        "maven_jdk without release should keep the global mise JDK 21 fallback"
    );
    assert_eq!(
        ide_sdk::apply::maven_build_env(&external_project, &s, None).get("JAVA_HOME"),
        Some(&jdk_21.to_string_lossy().into_owned()),
        "maven_build_env without release should point JAVA_HOME at global mise JDK 21"
    );
    assert_eq!(
        ide_sdk::apply::maven_jdk(&external_project, &s, Some(17)).map(|j| j.major),
        Some(17),
        "Auto maven_jdk should pick JDK 17 for release 17 instead of global mise JDK 21"
    );
    // Other languages' pinned behavior stays unchanged.
    assert_eq!(
        ide_sdk::pinned::pinned_install(&external_project, Tool::Node).map(|(p, _)| p),
        Some(installs.join("node/20.11.1")),
        "global mise config still applies to non-Java pinned tools"
    );

    // Home-directory configs (~/.tool-versions, ~/mise.toml, ~/.config/mise/config.toml)
    // are also treated as user-level globals for a project under $HOME.
    write(&home.join(".tool-versions"), "java 25.0.1\n");
    write(&home.join("mise.toml"), "[tools]\njava = '25'\n");
    write(&home.join(".config/mise/config.toml"), "[tools]\njava = '25'\n");
    let home_project = home.join("work/app");
    std::fs::create_dir_all(&home_project).unwrap();

    assert_eq!(
        ide_sdk::apply::project_jdk(&home_project, &s),
        None,
        "home-level mise.toml / .tool-versions must not become project_jdk under Auto"
    );
    assert_eq!(
        ide_sdk::apply::maven_jdk(&home_project, &s, None).map(|j| (j.major, j.home)),
        Some((25, jdk_25.clone())),
        "maven_jdk without release under $HOME should keep the home-level JDK 25 fallback"
    );
    assert_eq!(
        ide_sdk::apply::maven_build_env(&home_project, &s, None).get("JAVA_HOME"),
        Some(&jdk_25.to_string_lossy().into_owned()),
        "maven_build_env without release under $HOME should point JAVA_HOME at home-level JDK 25"
    );
    assert_eq!(
        ide_sdk::apply::maven_jdk(&home_project, &s, Some(17)).map(|j| j.major),
        Some(17),
        "Auto maven_jdk under $HOME should pick JDK 17 instead of home-level JDK 25"
    );

    // A project's own mise.toml still pins project_jdk.
    write(&home_project.join("mise.toml"), "[tools]\njava = '21'\n");
    let pinned = ide_sdk::apply::project_jdk(&home_project, &s).expect("project-local mise.toml pins JDK 21");
    assert_eq!((pinned.major, pinned.home), (21, jdk_21.clone()));
    assert_eq!(
        ide_sdk::apply::maven_jdk(&home_project, &s, None).map(|j| (j.major, j.home)),
        Some((21, jdk_21)),
        "project-local mise.toml wins for maven_jdk without release"
    );
    assert_eq!(
        ide_sdk::apply::maven_jdk(&home_project, &s, Some(17)).map(|j| j.major),
        Some(21),
        "project-local mise.toml overrides Auto module target"
    );
}
