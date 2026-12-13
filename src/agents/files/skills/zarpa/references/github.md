# Deploy from GitHub

Link a site (or function) to a GitHub repository: each push to its production branch publishes with the rules of `npx @zarpa/cli deploy`, each pull request gets a preview, and GitHub shows each commit's result with a link to the console. Build logs stay in the console. Without it, site routes answer `403 general_service_disabled`, function routes `501 general_not_implemented`.

## Connect the account

An owner or admin does it once per organization: console → organization settings → GitHub → Connect, install the Zarpa app on the account owning the repositories, come back. Prefer "Only select repositories": the organization's developers see the names of every repository the app reaches. One GitHub account can serve several organizations. Agents never connect accounts.

## Link

Console: the site's (or function's) Git tab. CLI, from the app folder:

```sh
npx @zarpa/cli github connect [--repo owner/name] [--branch main] [--root apps/web] [--no-previews] [--silent]
npx @zarpa/cli github status [--json]
npx @zarpa/cli github deploy [--branch <name>] [--no-wait]
npx @zarpa/cli github disconnect
```

Each takes `--site <id>` or `--function <id>` (default: the site of `zarpa.json`). `connect` reads the origin remote and folder from git; the branch is the repository's default (if yours differs, it says so: `--branch` picks another). Linking deploys the branch tip once. MCP: `site` tool ops `git` (link, last runs), `git.link` (`repo`, `branch`, `root`), `git.unlink`, `git.deploy` (`branch`, default production).

Only a login or agent token writes links, never a project API key. An agent's link (or change) waits for an owner or admin ([approvals](approvals.md)): report the approval id. Unlinking never waits. Any key with `sites.write` (functions: their scopes) can deploy now any branch of the linked repository live: guard such keys like the repository.

## What publishes

- Push to the production branch: build, then it goes live; a failed build leaves the site as it was. Only the newest commit counts: a newer push cancels older ones still running; an older one arriving late is skipped. A push back to a commit published before makes that build live again, no rebuild.
- Pull request opened, updated or reopened: a preview (never live) at its own address, the commit status and one comment with the link, edited on each push (none with `--silent`). Closing it removes its previews. Functions get none.
- The site's saved settings rule (commands, output folder, variables); the repository's `zarpa.json` is not read: change them in the console or with `npx @zarpa/cli deploy`. Builds count in the daily builds.

## Root folder and monorepos

Only the root folder is deployed (empty: the whole repository); a symbolic link leaving it is refused. A static site without build commands publishes no dot files or folders (`.github`, `.gitignore`) nor the root `zarpa.json`. A monorepo app importing sibling packages uses an empty root, workspace commands (`npm ci && npm run build -w web`) and output folder `apps/web/dist`. Repository archive: 60 MB at most; the root folder must fit an upload (30 000 000 bytes, 20 000 files).

## Free plan

Static sites without build commands publish. Build commands, server apps and functions need a paid plan (`code_needs_paid_plan`).

## Runs

Each push makes a run: `production`, `preview` or `manual` (deploy now). States: `queued`, `fetching`, `deploying`, `ready`, `failed`, `canceled`, `skipped`. Reasons:

| Reason | Means |
| --- | --- |
| `superseded` | a newer commit won |
| `fork` | pull request from a fork: never built |
| `rate_limited` | over 120 runs an hour per account or 60 per link |
| `disconnected` | the app lost access |
| `branch_missing` | the branch is gone |
| `pr_closed` | the pull request closed first |
| `attempts_exhausted` | kept failing: deploy now |
| `github_unavailable` | GitHub silent for a day: deploy now |
| a fix id | see [errors](errors.md), e.g. `github_root_missing` |

## Disconnect

`npx @zarpa/cli github disconnect` (or the Git tab, or `git.unlink`) unlinks; what is published stays online. Removing the account from the organization, uninstalling the app or taking a repository from it on GitHub disconnects its links (`github_disconnected`): give access again, then link again.

## Not done

Pull requests from forks (a server app's preview would run with the site's secrets), deploying one commit, previews of a branch without a pull request, GitLab, Bitbucket, GitHub Enterprise Server.
