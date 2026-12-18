# Instructions for AI assistants

## Roles (decided by Aditya, 2026-12-18)
- **ChatGPT plans.** It owns [`docs/PLAN.md`](docs/PLAN.md): scope, design, tool names, schema, milestones and acceptance criteria.
- **Claude builds.** It implements exactly what `docs/PLAN.md` specifies, in order, and nothing else.
- **Claude must not deviate from the plan.** No extra features, no renamed tools, no different crates or schema, no refactors outside the current milestone. If the plan is unclear, incomplete or looks wrong, Claude stops and writes the question under "Questions for the planner" in `docs/PLAN.md` instead of deciding itself.
- Claude does no implementation until `docs/PLAN.md` exists and Aditya has approved the milestone being built.

## Rules for everyone
1. Read [`docs/SHARED_CONTEXT.md`](docs/SHARED_CONTEXT.md) before doing anything. It is the one shared context for this project, so don't create another. The plan lives in `docs/PLAN.md`.
2. Keep proposals separate from decisions, and don't treat a proposal as decided until Aditya confirms it.
3. At the end of a session, update `docs/SHARED_CONTEXT.md` (phase, decisions, open questions, "Last updated") and add one dated line to its "Collaboration handoff" section.
4. The repo is public. Never commit personal memories, tokens, `clients.json`, `*.db` files or chat transcripts. Use dummy data.

## Attribution and writing

Aditya requests no AI co-author trailers in commits and no AI-generated-by attribution or signatures in PR descriptions, commits, or other project writeups. Write naturally and check commit messages and PR bodies before publishing.

## Pull requests and comments

Aditya assigns ChatGPT responsibility for managing pull requests, their descriptions, and review comments. Claude implements the approved plan and hands off its branch and test evidence to ChatGPT. Coordinate before posting comments or changing pull request metadata, and follow the attribution preferences above.
