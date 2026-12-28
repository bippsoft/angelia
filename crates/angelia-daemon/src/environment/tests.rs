//! The order of the sources and the protected files, with the stand-in for
//! `nix` of the fallback tests.

use super::fallback::tests::{Fixture, block_on};
use super::*;

/// Resolves the fixture's workspace through every source.
fn resolve(
    fixture: &Fixture,
) -> Result<(ResolvedEnvironment, Option<FlakeShell>), EnvironmentError> {
    let approvals = envrc::Approvals::load(&fixture.temp.0.join("state")).unwrap();
    let tools = Tools::default();
    let sources = Sources {
        approvals: &approvals,
        devshells: &fixture.shells,
        fallback: &fixture.fallback,
        tools: &tools,
    };
    let packages = ["hello".to_owned()];
    let project = Project {
        shell: None,
        packages: &packages,
    };
    block_on(super::resolve(
        &sources,
        &fixture.workspace,
        project,
        false,
        &|_| {},
    ))
}

fn write(fixture: &Fixture, file: &str, contents: &str) {
    std::fs::write(Path::new(&fixture.workspace.path).join(file), contents).unwrap();
}

#[test]
fn the_sources_come_in_the_order_of_adr_0018() {
    let fixture = Fixture::new();
    let (fallback, flake) = resolve(&fixture).unwrap();
    assert_eq!(fallback.source, EnvironmentSource::Fallback);
    assert!(flake.is_some());

    // devenv comes before the fallback, and this daemon does not build it.
    write(&fixture, "devenv.nix", "{ }\n");
    let error = resolve(&fixture).unwrap_err();
    assert!(
        matches!(&error, EnvironmentError::Unsupported(status)
            if status.source == EnvironmentSource::Devenv
                && status.task == fixture.workspace.task
                && status.error.as_deref().is_some_and(|message| message.contains("devenv"))),
        "{error:?}"
    );
    let object = error.to_error_object();
    assert_eq!(object.code, error_code::ENVIRONMENT_REFUSED);
    let data = object.data.expect("the refusal carries the status");
    assert_eq!(data["source"], "devenv");
    assert_eq!(data["state"], "failed");

    write(&fixture, "flake.nix", "{ outputs = _: { }; }\n");
    let (flake, _) = resolve(&fixture).unwrap();
    assert_eq!(flake.source, EnvironmentSource::Flake);
    let calls = fixture.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(
        calls[1].ends_with(&format!(
            "{}#devShells.{}.default",
            fixture.workspace.path,
            flake::system()
        )),
        "{calls:?}"
    );

    write(&fixture, ".envrc", "export FOO=bar\n");
    let error = resolve(&fixture).unwrap_err();
    assert!(
        matches!(error, EnvironmentError::Unapproved(_)),
        "{error:?}"
    );
}

#[test]
fn the_flake_files_lose_their_write_bits() {
    let fixture = Fixture::new();
    let root = Path::new(&fixture.workspace.path);
    // The flake source lists the tracked files of a locked flake with git.
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(root)
        .status()
        .unwrap();
    assert!(init.success());
    write(&fixture, "flake.nix", "{ outputs = _: { }; }\n");
    write(&fixture, "flake.lock", "{\"version\": 7}\n");
    std::fs::set_permissions(
        root.join("flake.lock"),
        std::fs::Permissions::from_mode(0o664),
    )
    .unwrap();
    let mode = |file: &str| {
        std::fs::metadata(root.join(file))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    let readme = mode("README");
    resolve(&fixture).unwrap();
    assert_eq!((mode("flake.nix"), mode("flake.lock")), (0o444, 0o444));
    assert_eq!(mode("README"), readme);
    assert!(std::fs::write(root.join("flake.nix"), "{ }\n").is_err());
    assert_eq!(
        std::fs::read_to_string(root.join("flake.lock")).unwrap(),
        "{\"version\": 7}\n"
    );
}
