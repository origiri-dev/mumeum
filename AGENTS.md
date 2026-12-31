$macro.generated\_by(self::path)

# Mumeum

## Core Philosophy & Principles

### Precedence of Instructions

The rules in this document serve as the project baseline and defaults. Explicit instructions given by the user in a conversation always take precedence over these defaults.

### Transparent Execution

Always state what you intend to do before doing it. Never execute non-trivial actions or commands silently.

## Single Source of Truth & Documentation

### Never edit `.md` directly

All Markdown files (`README.md`, `AGENTS.md`, `CONTRIBUTING.md`) are generated build artifacts, not source files.

- Never edit a `.md` file directly.
- Always edit the corresponding `.tmt` file under `tmtroot/`.
- Run `just docs` (or `tomet export .`) to regenerate the Markdown artifacts, and verify with `just docs-check`.

## Project overview

Mumeum is a local-first multi-functional file explorer and media browser built with Slint and Origiri frameworks.
Workspace crates:

- `apps/desktop`: Desktop application binary (`mumeum`)
- `crates/fs`: Local filesystem abstractions and file watchers
- `crates/selection`: Selection model for grids and trees
- `features/explorer`: Explorer model, navigation, places, tree, and Slint view
- `features/preview`: Media preview model and Slint view
- `features/properties`: Properties model and Slint view

Read `CONTRIBUTING.md` for the contribution workflow, commit conventions, and verification steps.

## Language

Write all comments and documentation in English. Chat/conversation replies to the user are in Japanese.

## Task tracking

Before starting implementation on any non-trivial task, create a new file under `.agents/tasks/` (one file per task) that breaks the work into discrete steps. Update that file immediately after completing each step, marking it done. Once all steps for a task are done and the task is complete, delete that task's file.

## Commits & Version Control (jj)

The repository uses Jujutsu (`jj`) in colocated mode with Git.

- Favor a branchless workflow. Do not create named Git branches for regular agent tasks.
- All commit messages must follow Conventional Commits: `type(scope): description`.
- Always pass `--no-pager` to `jj` subcommands.
- Never commit automatically or on your own initiative, and never push to a remote without being asked.
- Do not put `Claude-Session:` or `Co-Authored-By: Claude` trailers in commit messages.

