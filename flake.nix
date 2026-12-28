{
  description = "Angelia, a Nix-native environment for agentic software development";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

    flake-parts = {
      url = "github:hercules-ci/flake-parts";
      inputs.nixpkgs-lib.follows = "nixpkgs";
    };

    crane.url = "github:ipetkov/crane";

    treefmt-nix = {
      url = "github:numtide/treefmt-nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    git-hooks = {
      url = "github:cachix/git-hooks.nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    # Pins `claude` and `codex`. It keeps its own nixpkgs so that its packages
    # match what `cache.numtide.com` holds, see `nix/agents.nix`.
    llm-agents.url = "github:numtide/llm-agents.nix";

    # Only the checks in `nix/user-modules.nix` read these two. They evaluate
    # the nix-darwin and Home Manager modules and build the launchd property
    # lists and systemd user units those generate, and the modules need neither.
    nix-darwin = {
      url = "github:nix-darwin/nix-darwin";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    home-manager = {
      url = "github:nix-community/home-manager";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    # Only `nix/postgres.nix` reads these two. services-flake starts the
    # Postgres server that the coordinator's storage tests run against, and
    # process-compose-flake runs it in `nix flake check` and in
    # `just crates::test-postgres`, under ADR 0042.
    process-compose-flake.url = "github:Platonic-Systems/process-compose-flake";
    services-flake.url = "github:juspay/services-flake";
  };

  outputs =
    inputs@{ flake-parts, ... }:
    flake-parts.lib.mkFlake { inherit inputs; } {
      imports = [
        inputs.treefmt-nix.flakeModule
        inputs.git-hooks.flakeModule
        ./nix/rust.nix
        ./nix/web.nix
        ./nix/packages.nix
        ./nix/licenses.nix
        ./nix/agents.nix
        ./nix/nixos.nix
        ./nix/user-modules.nix
        ./nix/postgres.nix
        ./nix/playwright.nix
        ./nix/desktop.nix
      ];

      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];

      perSystem =
        { config, pkgs, ... }:
        let
          craneLib = inputs.crane.mkLib pkgs;

          # The jj, direnv and gpg the daemon runs and full git, under the
          # floors in `nix/agents.nix`.
          inherit (config.packages.daemon-tools.devShell)
            jj
            git
            direnv
            gpg
            ;
        in
        {
          treefmt = {
            projectRootFile = "flake.nix";
            settings.on-unmatched = "info";

            programs.nixfmt.enable = true;

            programs.rustfmt = {
              enable = true;
              # `xtask codex-codegen` writes this, and the
              # `codex-protocol-codegen` check compares it byte for byte with
              # a fresh generation.
              excludes = [ "crates/angelia-codex-protocol/src/generated.rs" ];
            };

            programs.prettier = {
              enable = true;
              # `xtask codegen` writes these, and the `protocol-codegen` check
              # compares them byte for byte with a fresh generation.
              excludes = [ "packages/protocol/src/generated/*" ];
              includes = [
                "*.cjs"
                "*.cts"
                "*.js"
                "*.jsx"
                "*.mjs"
                "*.mts"
                "*.ts"
                "*.tsx"
              ];
            };
          };

          pre-commit.settings.hooks.treefmt.enable = true;

          devShells.default = craneLib.devShell {
            name = "angelia";

            packages = [
              pkgs.rust-analyzer
              pkgs.cargo-nextest
              pkgs.cargo-deny
              pkgs.nodejs_24
              pkgs.pnpm
              pkgs.just
              jj
              git
              direnv
              gpg
            ]
            ++ config.pre-commit.settings.enabledPackages;

            RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";

            # `just apps::e2e` runs Playwright on the browsers from nixpkgs, per ADR 0046.
            PLAYWRIGHT_BROWSERS_PATH = "${config.playwright.browsers}";
            PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS = "true";

            shellHook = config.pre-commit.shellHook;
          };
        };
    };
}
