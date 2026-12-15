# Issue tracker: GitHub

Issues and PRDs for this repo live as GitHub issues. Use the `gh` CLI for all operations.

## Conventions

- **Create an issue**: `gh issue create -R carabalonepedro/Winrust-Carabalone-Fork --title "..." --body "..."`. Use a heredoc for multi-line bodies.
- **Read an issue**: `gh issue view <number> -R carabalonepedro/Winrust-Carabalone-Fork --comments`, filtering comments by `jq` and also fetching labels.
- **List issues**: `gh issue list -R carabalonepedro/Winrust-Carabalone-Fork --state open --json number,title,body,labels,comments --jq '[.[] | {number, title, body, labels: [.labels[].name], comments: [.comments[].body]}]'` with appropriate `--label` and `--state` filters.
- **Comment on an issue**: `gh issue comment <number> -R carabalonepedro/Winrust-Carabalone-Fork --body "..."`
- **Apply / remove labels**: `gh issue edit <number> -R carabalonepedro/Winrust-Carabalone-Fork --add-label "..."` / `--remove-label "..."`
- **Close**: `gh issue close <number> -R carabalonepedro/Winrust-Carabalone-Fork --comment "..."`

**Always pass `-R carabalonepedro/Winrust-Carabalone-Fork`.** This clone also has an `upstream` remote (`Lemxy/WinRust`, public), and `gh` may pick that one by itself. Never create, edit or comment anything on `Lemxy/WinRust`.

## When a skill says "publish to the issue tracker"

Create a GitHub issue.

## When a skill says "fetch the relevant ticket"

Run `gh issue view <number> -R carabalonepedro/Winrust-Carabalone-Fork --comments`.
