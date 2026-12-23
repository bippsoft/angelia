# GitHub configuration for `bippsoft/angelia`

This directory holds the repository ruleset and merge settings that [ADR 0005](../adr/0005-signed-fast-forward-landing-for-this-repository.md) requires on `main`. It is also the template that [ADR 0020](../adr/0020-landing-flow.md) promises to repositories that land through Angelia.

| File | Applied with |
| --- | --- |
| `ruleset-main.json` | `POST` or `PUT` on `repos/{owner}/{repo}/rulesets` |
| `repository-settings.json` | `PATCH` on `repos/{owner}/{repo}` |
| `ruleset-signature-test.json` | `POST` during the refusal check, deleted afterwards |

The field names follow the GitHub REST API at version `2026-03-10`, and every command below pins that version. The same fields carry the same shape in version `2022-11-28`.

## What the ruleset enforces

The ruleset in `ruleset-main.json` targets `refs/heads/main`, runs with enforcement `active` and lists no bypass actors, so its rules bind the maintainer as well.

- **`required_signatures`**: every commit that reaches `main` must carry a signature GitHub verifies.
- **`required_linear_history`**: no merge commit can be pushed to `main`.
- **`non_fast_forward`**: `main` cannot be force pushed, so a landed commit stays landed.
- **`deletion`**: `main` cannot be deleted.
- **`required_status_checks`**: `nix flake check (x86_64-linux)`, `nix flake check (aarch64-linux)` and `cargo deny check advisories` must have passed on a commit before `main` can point at it. Each check must come from integration `15368`, the GitHub Actions app, so a status posted by any other source does not count.

`nix flake check (aarch64-darwin)` still runs on every pull request and stays visible, while it is not required. GitHub's macOS runners have left jobs of that check unrun, and a required check that never reports would block every landing.

The ruleset has no `pull_request` rule. Since nothing demands a pull request merge, the maintainer can land by pushing to `main`, and no bypass actor is needed for it. `strict_required_status_checks_policy` is `false`. The API requires the field, and the strict policy adds nothing here because a landed head is a fast-forward of `main` and has already passed its checks.

Job names in `.github/workflows/check.yml` are the check contexts. Renaming a job means editing `ruleset-main.json` and applying it again.

## Merge settings

`repository-settings.json` turns off squash merging and merge commits, which are the two buttons that would write a commit signed by GitHub instead of the maintainer. It also sets `delete_branch_on_merge` so the head branch goes away once its pull request is merged.

Rebase merging stays enabled. GitHub only allows `required_linear_history` while the repository allows squash merging or rebase merging, and with squash merging off, rebase is the one left. It cannot move `main`, because a rebase merge on GitHub writes new commits that GitHub cannot sign, and `required_signatures` refuses unsigned commits on `main`.

## Landing flow

1. Work is committed unsigned on a branch.
2. The maintainer shapes the history, signs it with the YubiKey, pushes the branch and opens a pull request.
3. CI runs `.github/workflows/check.yml` against the pull request, and the check runs attach to the head SHA.
4. Once the three required checks pass, the maintainer pushes that same SHA to `main`.

   ```sh
   git push origin "$sha:refs/heads/main"
   ```

   The push is a fast-forward. If `main` has moved in the meantime, the push is no longer a fast-forward and is refused, and the branch has to be rebased, signed again and checked again.
5. GitHub sees the pull request's head on `main` and marks the pull request merged.

## Applying the configuration

Run these from a checkout of `main` that contains this directory, with `gh` logged in as a repository administrator.

```sh
repo=bippsoft/angelia
v='X-GitHub-Api-Version: 2026-03-10'
```

### 1. Merge settings

```sh
gh api -H "$v" --method PATCH "repos/$repo" \
  --input docs/github/repository-settings.json \
  --jq '{allow_squash_merge, allow_merge_commit, allow_rebase_merge, delete_branch_on_merge}'
```

The output echoes the four settings as the repository now holds them.

### 2. Ruleset on `main`

The ruleset is found by its name. If none has that name, the command creates it, and otherwise it replaces the existing one by id.

```sh
name=$(jq -r .name docs/github/ruleset-main.json)
id=$(gh api -H "$v" --paginate "repos/$repo/rulesets?includes_parents=false" \
  | jq -r --arg name "$name" '.[] | select(.name == $name) | .id')

if [ -z "$id" ]; then
  gh api -H "$v" --method POST "repos/$repo/rulesets" \
    --input docs/github/ruleset-main.json --jq .id
else
  gh api -H "$v" --method PUT "repos/$repo/rulesets/$id" \
    --input docs/github/ruleset-main.json --jq .id
fi
```

Then list the rules GitHub applies to `main`.

```sh
gh api -H "$v" "repos/$repo/rules/branches/main" --jq '.[].type'
```

The output names `required_signatures`, `required_linear_history`, `non_fast_forward`, `deletion` and `required_status_checks`.

### 3. Check that an unsigned commit is refused

The check runs on a throwaway branch, `ruleset-test/unsigned`, under a temporary ruleset in `ruleset-signature-test.json` that holds only `required_signatures`. Testing on `main` itself would put an unsigned commit on `main` if the ruleset were missing or wrong, and `non_fast_forward` with no bypass actors would then keep it there until the ruleset was disabled.

1. Create the branch at the signed tip of `main`, before the test ruleset exists.

   ```sh
   git fetch origin main
   git push origin origin/main:refs/heads/ruleset-test/unsigned
   ```

2. Create the test ruleset and keep its id.

   ```sh
   test_id=$(gh api -H "$v" --method POST "repos/$repo/rulesets" \
     --input docs/github/ruleset-signature-test.json --jq .id)
   echo "$test_id"
   ```

3. Build an empty unsigned commit on top of `main`. `git commit-tree` writes the object without touching the working tree or any local branch.

   ```sh
   unsigned=$(git commit-tree --no-gpg-sign -p origin/main \
     -m "Test Ruleset Refusal of an Unsigned Commit." 'origin/main^{tree}')
   git verify-commit "$unsigned"
   ```

   `git verify-commit` fails, which confirms the commit has no signature.

4. Push it. GitHub refuses the push with a repository rule violation for `refs/heads/ruleset-test/unsigned`, and the branch stays at the tip of `main`.

   ```sh
   git push origin "$unsigned:refs/heads/ruleset-test/unsigned"
   ```

5. Push a signed commit the same way. This push succeeds, which shows the refusal came from the missing signature.

   ```sh
   signed=$(git commit-tree -S -p origin/main \
     -m "Test Ruleset Acceptance of a Signed Commit." 'origin/main^{tree}')
   git push origin "$signed:refs/heads/ruleset-test/unsigned"
   ```

6. Delete the test ruleset and the branch.

   ```sh
   gh api -H "$v" --method DELETE "repos/$repo/rulesets/$test_id"
   git push origin --delete ruleset-test/unsigned
   ```

The next landing on `main` then exercises the full ruleset with a signed fast-forward that has passed its checks.
