# Deploy from GitHub

Link a site (or a function) to a GitHub repository: every push to its production branch builds and publishes with the same rules as `npx zarpa deploy`, every pull request gets a preview, and GitHub shows each commit's result (pending, then success or failure) with a link to the console. Build logs stay in the console. A server without it answers `403 general_service_disabled`.

## Connect the account

A person who is owner or admin does it once per organization: console → organization settings → GitHub → Connect, install the Zarpa app on the GitHub account that owns the repositories, and come back. Choose "Only select repositories": developers of the organization see the names of the repositories the app can reach. One GitHub account can serve several organizations, each connected on its own. Agents never connect accounts.

## Link

Console: the site's (or function's) Git tab. CLI, from the app folder:

```sh
npx zarpa github connect [--repo owner/name] [--branch main] [--root apps/web] [--no-previews] [--silent]
npx zarpa github status [--json]
npx zarpa github deploy [--branch <name>] [--no-wait]
npx zarpa github disconnect
```

Each takes `--site <id>` or `--function <id>` (default: the site of `zarpa.json`). `connect` reads the origin remote and the folder from git; the branch is the repository's default one (if yours differs, it says so: `--branch` picks another). Linking deploys the branch tip once. MCP: the `site` tool ops `git` (link and last runs), `git.link` (`repo`, `branch`, `root`), `git.unlink`, `git.deploy` (`branch`, default the production branch).

Only a login or agent token writes links, never a project API key. An agent's link (or change) waits for an owner or admin ([approvals](approvals.md)): report the approval id. Unlinking never waits.

## What publishes

- Push to the production branch: build, then the deployment goes live. A failed build leaves the site as it was. Only the newest commit counts: a newer push cancels older ones still running; an older push arriving late is skipped.
- Pull request opened, updated or reopened: a preview deployment (never live) at its own preview address, the commit status and one comment with the link, edited on each push (none with `--silent`). Closing the pull request removes its previews. Functions get no previews.
- The site's saved settings rule (commands, output folder, variables). The repository's `zarpa.json` is not read: change settings in the console or with `npx zarpa deploy`. Builds count in the organization's daily builds.

## Root folder and monorepos

Only what is under the root folder is deployed (empty: the whole repository); a symbolic link leaving it is refused. A static site without build commands does not publish dot files or folders (`.github`, `.gitignore`) nor the root `zarpa.json`. A monorepo app that imports sibling packages uses an empty root, workspace commands (`npm ci && npm run build -w web`) and output folder `apps/web/dist`. The repository archive may be 60 MB; the root folder must fit an upload (30 000 000 bytes, 20 000 files).

## Free plan

Links work: static sites without build commands publish. Build commands, apps with a server and functions need a paid plan (`code_needs_paid_plan`).

## Runs

Each commit makes a run: `production`, `preview` or `manual` (deploy now). States: `queued`, `fetching`, `deploying`, `ready`, `failed`, `canceled`, `skipped`. Reasons:

| Reason | Means |
| --- | --- |
| `superseded` | a newer commit of the branch won |
| `fork` | pull request from a fork: never built |
| `rate_limited` | over 120 runs an hour per GitHub account or 60 per link |
| `disconnected` | the app lost access |
| `branch_missing` | the branch no longer exists |
| `pr_closed` | the pull request closed first |
| a fix id | see [errors](errors.md), such as `github_root_missing` or `builds_limit_reached` |

## Disconnect

`npx zarpa github disconnect` (or the Git tab, or `git.unlink`) unlinks; what is published stays online. Removing the account from the organization, uninstalling the app or taking a repository away from it on GitHub disconnects its links (`github_disconnected`): give access again, then link again.

## Not done

Pull requests from forks (a preview of a server app would run with the site's secrets), deploying a single commit, previews for a branch without a pull request, GitLab, Bitbucket and GitHub Enterprise Server.
