# The desktop app of ADR 0053, which is its own Cargo workspace in
# `apps/desktop`. `cargo tauri build` embeds the web build of `nix/web.nix`
# and bundles a `.app` on macOS and the `.deb` tree on Linux. `desktop-deny`
# runs cargo-deny on that workspace beside `rust-deny` in `nix/licenses.nix`.
{ inputs, lib, ... }:
{
  perSystem =
    { config, pkgs, ... }:
    let
      craneLib = inputs.crane.mkLib pkgs;
      inherit (pkgs.stdenv.hostPlatform) isLinux;

      dir = ../apps/desktop;
      fileset = lib.fileset.unions [
        (dir + "/Cargo.toml")
        (dir + "/Cargo.lock")
        (dir + "/deny.toml")
        (dir + "/build.rs")
        (dir + "/tauri.conf.json")
        (dir + "/capabilities")
        (dir + "/icons")
        (dir + "/src")
      ];

      # Rooted at the repository, since `frontendDist` names `../web/dist`.
      src = lib.fileset.toSource {
        root = ../.;
        inherit fileset;
      };

      desktop = pkgs.rustPlatform.buildRustPackage {
        pname = "angelia-desktop";
        version = "0.0.0";
        inherit src;
        cargoRoot = "apps/desktop";
        buildAndTestSubdir = "apps/desktop";
        # One vendored derivation for the whole `Cargo.lock`. Set this to
        # `lib.fakeHash` and build once to read the new hash after the lockfile changes.
        cargoHash = "sha256-3pxC78Iuso076FuJ5MiwwQdknvsKU8JknI4zQpptXME=";

        nativeBuildInputs = [
          pkgs.cargo-tauri.hook
        ]
        ++ lib.optionals isLinux [
          pkgs.pkg-config
          pkgs.wrapGAppsHook4
        ];

        # The signer's unit tests make keys and signatures with the `gpg` of
        # `daemon-tools`, under ADR 0082.
        nativeCheckInputs = [ config.packages.daemon-tools.tools.gpg ];

        buildInputs = lib.optionals isLinux [
          pkgs.glib-networking
          pkgs.webkitgtk_4_1
        ];

        preBuild = ''
          mkdir -p apps/web
          cp -r ${config.packages.web} apps/web/dist
          chmod -R u+w apps/web/dist
          # The cargo setup hook asks `aws-lc-sys` for a system AWS-LC. The
          # crate compiles its own, as the server workspace does under ADR 0034.
          unset AWS_LC_SYS_USE_SYSTEM
        '';

        # The hook installs only the `.app` on macOS, so `nix run` needs a link.
        postInstall = lib.optionalString pkgs.stdenv.hostPlatform.isDarwin ''
          mkdir -p $out/bin
          ln -s $out/Applications/Angelia.app/Contents/MacOS/angelia-desktop $out/bin/angelia-desktop
        '';

        meta = {
          description = "The Angelia desktop app";
          license = lib.licenses.asl20;
          mainProgram = "angelia-desktop";
          platforms = lib.platforms.darwin ++ lib.platforms.linux;
        };
      };
    in
    {
      packages.desktop = desktop;

      # The default devShell with `cargo tauri` and, on Linux, the WebKitGTK
      # libraries the app links against.
      devShells.desktop = pkgs.mkShell {
        inputsFrom = [
          config.devShells.default
          desktop
        ];
      };

      checks = {
        desktop = desktop;

        # Clippy on the desktop workspace, as `rust-clippy` runs it on the
        # server workspace. It keeps the vendored crates, the web build and
        # `preBuild` of the package, and replaces `cargo tauri build`.
        desktop-clippy = desktop.overrideAttrs (old: {
          pname = "angelia-desktop-clippy";
          nativeBuildInputs = old.nativeBuildInputs ++ [ pkgs.clippy ];
          buildPhase = ''
            runHook preBuild
            (cd apps/desktop && cargo clippy --offline --all-targets -- --deny warnings)
            runHook postBuild
          '';
          doCheck = false;
          dontTauriFixup = true;
          dontWrapGApps = true;
          installPhase = "mkdir $out";
          postInstall = "";
        });

        desktop-deny = craneLib.cargoDeny {
          src = lib.fileset.toSource {
            root = dir;
            inherit fileset;
          };
          pname = "angelia-desktop";
          version = "0.0.0";
          strictDeps = true;
        };
      };
    };
}
