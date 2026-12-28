# The agent, version control, environment and signature binaries the daemon
# runs, per ADRs 0015, 0016, 0017, 0032, 0061 and 0076. `claude` and `codex`
# come from the `llm-agents` input and `jj`, `git`, `direnv` and `gpg` from
# `nixpkgs`, so a bump is a `flake.lock` change to one of those two inputs.
# GnuPG also brings the `gpgv` that verifies a landing's signature.
#
# `packages.daemon-tools` joins the six into one `bin/` for the daemon package
# and the NixOS module, and its `testTools` holds the four that are not
# agents and, on Linux, the fake agent as `claude` inside the same
# `buildFHSEnv` wrapper as the real one. Its `tools` and `versions` attributes give each package
# and its version by name, and `devShell` gives the jj and full git the
# devShell uses under the same floors. `checks.daemon-tools` runs each binary's
# `--version` in the sandbox, and on Linux it also hashes the `claude` binary.
# `packages.codex-app-server-schema` holds the App Server schema the pinned
# `codex` writes, which `crates/angelia-codex-protocol` is generated from.
#
# `llm-agents` licenses `claude-code` as nixpkgs' `unfree` with `free = true`,
# so it evaluates without `allowUnfree`. Its `meta.license.shortName` stays
# `unfree`. `codex` is Apache-2.0.
{ inputs, lib, ... }:
{
  perSystem =
    {
      config,
      pkgs,
      system,
      ...
    }:
    let
      llmAgents = inputs.llm-agents.packages.${system};

      inherit (pkgs.stdenv.hostPlatform) isLinux;

      # On darwin the `llm-agents` package installs Anthropic's release
      # unchanged. On Linux it patches the ELF, so `claude` here takes the
      # release file that package fetches, which its updater pins to the
      # checksum in Anthropic's manifest, and copies it unpatched. A
      # `buildFHSEnv` wrapper provides the glibc loader at the path it expects.
      upstreamClaude = llmAgents.claude-code;

      claudeRelease = pkgs.runCommandLocal "claude-code-release-${upstreamClaude.version}" { } ''
        install -D -m 0555 ${upstreamClaude.src} $out/bin/claude
      '';

      # The same environment the `llm-agents` wrapper sets on Linux, so the
      # binary is the only difference between the two.
      claudeLauncher = pkgs.writeShellScript "claude-launcher" ''
        export DISABLE_AUTOUPDATER=1
        export DISABLE_INSTALLATION_CHECKS=1
        export FORCE_AUTOUPDATE_PLUGINS=''${FORCE_AUTOUPDATE_PLUGINS-1}
        export DISABLE_NON_ESSENTIAL_MODEL_CALLS=''${DISABLE_NON_ESSENTIAL_MODEL_CALLS-1}
        export CLAUDE_CODE_CERT_STORE=''${CLAUDE_CODE_CERT_STORE-system}
        export PATH=${
          lib.makeBinPath [
            pkgs.bubblewrap
            pkgs.socat
          ]
        }''${PATH:+:$PATH}
        exec -a claude ${claudeRelease}/bin/claude "$@"
      '';

      # The environment's `/etc/profile` prepends `/usr/bin` to PATH and sets
      # compiler flags, which would leak into the task environment of ADR
      # 0018. The caller's environment is saved before bubblewrap starts and
      # restored in full before the launcher runs.
      #
      # The `bwrap` parent shares the agent's process group, so the SIGINT of
      # an interrupt and the SIGTERM of a stop would kill it, and
      # `--die-with-parent` would then kill the agent with SIGKILL before it
      # ends the turn. The parent ignores both, and the agent gets them back
      # at their defaults, under ADR 0070.
      wrapClaude =
        {
          pname,
          version,
          launcher,
          ...
        }@args:
        pkgs.buildFHSEnv (
          removeAttrs args [ "launcher" ]
          // {
            executableName = "claude";
            extraPreBwrapCmds = ''
              trap "" INT TERM
              ANGELIA_CALLER_ENV=$(${pkgs.coreutils}/bin/env -0 | ${pkgs.coreutils}/bin/base64 -w 0)
              export ANGELIA_CALLER_ENV
            '';
            runScript = pkgs.writeShellScript "${pname}-fhs-run" ''
              mapfile -d "" -t caller_env < <(${pkgs.coreutils}/bin/base64 -d <<< "$ANGELIA_CALLER_ENV")
              exec ${pkgs.coreutils}/bin/env --default-signal=INT,TERM -i "''${caller_env[@]}" ${launcher} "$@"
            '';
          }
        );

      claudeFHS = wrapClaude {
        pname = "claude-code";
        inherit (upstreamClaude) version;
        launcher = claudeLauncher;
        passthru = {
          release = claudeRelease;
          inherit (upstreamClaude) src;
          inherit (upstreamClaude.src) outputHash;
        };
        inherit (upstreamClaude) meta;
      };

      # The fake agent of ADR 0040 in the wrapper of the real `claude`, so the
      # NixOS VM test runs a session through bubblewrap without the unfree
      # binary, under ADR 0070.
      fakeClaudeFHS = wrapClaude {
        pname = "angelia-fake-claude";
        inherit (config.packages.fake-agent) version;
        launcher = pkgs.writeShellScript "fake-claude-launcher" ''
          export ANGELIA_FAKE_AGENT_PROTOCOL=claude
          exec -a claude ${config.packages.fake-agent}/bin/angelia-fake-agent "$@"
        '';
      };

      # ADR 0017 sets the jj and git floors. The claude, codex, direnv and
      # gpg floors are the versions first locked, so a lock change cannot
      # move them backwards.
      floors = {
        claude = "2.1.356";
        codex = "0.179.0";
        jj = "0.47";
        git = "2.42";
        direnv = "2.38.2";
        gpg = "2.4.9";
      };

      # The daemon takes `gitMinimal` for a smaller closure, and the devShell
      # keeps full `git`. Both come from the same source and version.
      packages = {
        claude = if isLinux then claudeFHS else upstreamClaude;
        codex = llmAgents.codex;
        jj = pkgs.jujutsu;
        git = pkgs.gitMinimal;
        direnv = pkgs.direnv;
        gpg = pkgs.gnupg;
      };

      pin =
        name: package:
        let
          floor = floors.${name};
        in
        assert lib.assertMsg (lib.versionAtLeast package.version floor)
          "${name} must be ${floor} or later, the lock has ${package.version}";
        package;

      tools = lib.mapAttrs pin packages;

      daemon-tools = config.packages.daemon-tools;
    in
    {
      packages.daemon-tools = pkgs.buildEnv {
        name = "angelia-daemon-tools";
        paths = lib.attrValues tools;
        pathsToLink = [ "/bin" ];
        passthru = {
          inherit tools floors;
          versions = lib.mapAttrs (_: package: package.version) tools;
          # Every tool the daemon runs itself, without the agents, so the
          # module tests need no unfree `claude`. The VM tests put it on the
          # daemon's `PATH` in place of `daemon-tools`, and taking it from
          # here keeps that `PATH` in step with what the module ships.
          testTools = pkgs.buildEnv {
            name = "angelia-test-tools";
            paths =
              lib.attrValues (
                removeAttrs tools [
                  "claude"
                  "codex"
                ]
              )
              ++ lib.optional isLinux fakeClaudeFHS;
            pathsToLink = [ "/bin" ];
          };
          devShell = {
            inherit (tools) jj direnv gpg;
            git = pin "git" pkgs.git;
          };
        };
      };

      # The App Server schema of the pinned `codex`, under ADR 0044. The
      # binary runs with an empty `HOME` and `CODEX_HOME`, so it reads no login
      # and no configuration, and the build sandbox gives it no network. The
      # stable surface is kept without `--experimental`, and only the bundle
      # that holds every definition is kept, beside the version that wrote it.
      # The bundle carries Codex's Apache-2.0 description text, so `NOTICE` and
      # `LICENSE` come along from the root of the pinned source, as section
      # 4(d) of that license requires. `xtask codex-codegen` reads this
      # directory. The build reads only `codex` and its source, so the Cachix
      # filter of ADR 0032 does not apply.
      packages.codex-app-server-schema =
        pkgs.runCommand "codex-app-server-schema-${tools.codex.version}"
          { nativeBuildInputs = [ tools.codex ]; }
          ''
            export HOME=$TMPDIR/home CODEX_HOME=$TMPDIR/codex-home
            mkdir -p "$HOME" "$CODEX_HOME" schema "$out"
            codex app-server generate-json-schema --out schema
            cp schema/codex_app_server_protocol.schemas.json "$out"/
            echo ${tools.codex.version} > "$out"/codex-version
            cp ${tools.codex.src}/NOTICE ${tools.codex.src}/LICENSE "$out"/
          '';

      # Each binary must print the version its package declares, and that
      # version must meet its floor. HOME points at the build directory since
      # `claude` writes its configuration there. Only stdout is parsed, since
      # `codex` warns on stderr when CODEX_HOME sits under a temporary directory.
      checks.daemon-tools = pkgs.runCommand "angelia-daemon-tools-versions" { } ''
        export HOME=$TMPDIR

        check() {
          local name=$1 expected=$2 floor=$3 output reported
          if ! output=$(${daemon-tools}/bin/$name --version 2> stderr); then
            echo "$name --version failed: $output $(< stderr)"
            exit 1
          fi
          reported=$(grep -oE '[0-9]+\.[0-9]+(\.[0-9]+)?' <<< "$output" | head -n 1)
          if [ "$reported" != "$expected" ]; then
            echo "$name reports '$output', the package declares $expected"
            exit 1
          fi
          if ! printf '%s\n%s\n' "$floor" "$reported" | sort --version-sort --check=quiet; then
            echo "$name $reported is below its floor $floor"
            exit 1
          fi
          echo "$name $reported, floor $floor"
        }

        ${lib.concatMapStrings (name: ''
          check ${name} ${tools.${name}.version} ${floors.${name}}
        '') (lib.attrNames tools)}

        ${lib.optionalString isLinux ''
          # The binary the wrapper runs must hash to the checksum `llm-agents`
          # pins from Anthropic's manifest. Lix has no `builtins.convertHash`,
          # so the hex digest is turned into the SRI form here.
          expected=${tools.claude.outputHash}
          digest=$(sha256sum ${tools.claude.release}/bin/claude | cut -d ' ' -f 1)
          actual=sha256-$(tr a-f A-F <<< "$digest" | basenc --base16 --decode | base64 --wrap 0)
          if [ "$actual" != "$expected" ]; then
            echo "claude binary hashes to $actual, the manifest checksum is $expected"
            exit 1
          fi
          echo "claude binary matches the manifest checksum $digest"
        ''}
        touch $out
      '';
    };
}
