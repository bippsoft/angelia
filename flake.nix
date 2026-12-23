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
      ];

      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];

      perSystem =
        { config, pkgs, ... }:
        let
          inherit (pkgs) lib;

          craneLib = inputs.crane.mkLib pkgs;

          # ADR 0017 pins jj 0.47 or later and git 2.42 or later.
          jujutsu =
            assert lib.assertMsg (lib.versionAtLeast pkgs.jujutsu.version "0.47") "jj must be 0.47 or later";
            pkgs.jujutsu;
          git =
            assert lib.assertMsg (lib.versionAtLeast pkgs.git.version "2.42") "git must be 2.42 or later";
            pkgs.git;
        in
        {
          treefmt = {
            projectRootFile = "flake.nix";
            settings.on-unmatched = "info";

            programs.nixfmt.enable = true;

            programs.rustfmt.enable = true;

            programs.prettier = {
              enable = true;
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
              jujutsu
              git
            ]
            ++ config.pre-commit.settings.enabledPackages;

            RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";

            shellHook = config.pre-commit.shellHook;
          };
        };
    };
}
