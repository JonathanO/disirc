# CLAUDE.md — disirc project instructions

## What this project is

`disirc` is a Discord ↔ IRC bridge daemon written in Rust. It relays messages bidirectionally between mapped Discord channels and IRC channels, running as a single async process. It peers with UnrealIRCd using the server-to-server (S2S) protocol, presenting Discord users as real IRC pseudoclients on the network.

## Current project phase

All specs (01–10), including DM bridging and state persistence, are implemented. The project is in integration and hardening phase:

- End-to-end integration testing with real IRC and Discord connections
- Bug fixes discovered during integration and code audits (write a failing test first, then fix)
- Performance profiling and optimization if needed

## Session continuity

At the **start** of every session:
1. Re-read this file (`CLAUDE.md`) in full.
2. Read `TODO.md` to understand what was in progress and what is pending.
3. Read `LAYOUT.md` for a map of every source module and what belongs in it.
4. If `TODO.md` shows tasks in progress, load them into the in-session task tracker so work can resume.

At the **start of each new implementation task** (new spec, new module, new bug fix), re-read the relevant spec and the **Spec-driven development workflow** and **Done means** sections of this file before writing any code.

Rules for `TODO.md`:
- Track only open work: unfinished tasks, unfixed bugs, deferred items, pending upgrades, and future feature ideas.
- Never add an item for work finished in the same pull request.
- Delete an item when a pull request finishes it. Do not change `- [ ]` to `- [x]` and keep it.
- Never record test runs, test counts, mutation run summaries, or session logs in `TODO.md`. Keep completed history in `git log` and pull requests.
- Update `TODO.md` only when a pull request leaves new open work behind or finishes an existing item.

## General coding principles

- **Ask before implementing.** When the user asks a question about the codebase (e.g. "can we improve X?", "is there a way to fix Y?"), present the analysis and proposed approach first — do not start writing code until the user confirms. Only proceed directly when given an explicit instruction to implement (e.g. "do it", "go ahead", "make that change").
- Use subagents when tasks can run in parallel, require isolated context, or involve independent workstreams that don't need to share state. For simple tasks, sequential operations, single-file edits, or tasks where you need to maintain context across steps, work directly rather than delegating.
- Write high-quality, general-purpose solutions using the standard tools available. Do not create helper scripts or workarounds. Implement solutions that work correctly for all valid inputs, not just test cases. Do not hard-code values or create solutions that only work for specific test inputs.
- Focus on understanding the problem requirements and implementing the correct algorithm. Tests verify correctness, not define the solution. Provide principled implementations that follow best practices and software design principles.
- If a task is unreasonable or infeasible, or if any tests are incorrect, inform me rather than working around them. Solutions should be robust, maintainable, and extendable.
- If you intend to call multiple tools and there are no dependencies between the tool calls, make all of the independent tool calls in parallel. Prioritize calling tools simultaneously whenever the actions can be done in parallel rather than sequentially. Never use placeholders or guess missing parameters in tool calls.
- **Tests are mandatory.** For new features: write unit tests for new functions/traits (before or after implementation, but always before considering the task done). For bug fixes: write a **property-based test** that captures the class of bug before writing a unit test for the specific instance. The property test should fail on the unfixed code. Then add a targeted unit test for the exact regression case. Only then fix the code and verify both tests pass. Run `cargo mutants` on changed modules before considering a task done.

## Writing style — ASD-STE100 Simplified Technical English

Write all English in ASD-STE100 Simplified Technical English. This applies to:

- Chat replies
- Commit messages
- Code comments and doc comments
- Pull request titles and descriptions
- Specs, research notes, and Markdown files

The rules are:

- **Use short sentences.** Keep procedural sentences to 20 words or fewer. Keep
  descriptive sentences to 25 words or fewer.
- **Write one instruction in one sentence.** Do not join two instructions with
  "and" or a semicolon.
- **Use the active voice.** Write "the parser rejects the line", not "the line is
  rejected by the parser".
- **Use simple tenses.** Prefer the present tense.
- **Use one word for one meaning.** If you call it a "pseudoclient", always call
  it a "pseudoclient". Do not change to "fake user" or "bot".
- **Keep noun clusters to three words or fewer.** Write "the timeout for the
  channel", not "the channel idle timeout value".
- **Keep the articles.** Write "the counter", not "counter".
- **Do not use slang, idioms, or metaphors.** Write "this hides the problem",
  not "this papers over the cracks".
- **Keep paragraphs to six sentences or fewer.**
- **Start a warning or a caution with the condition.** Write "If the link is
  down, the bridge drops the message."

Technical terms, protocol names, function names, and code are always permitted.
Do not simplify them.

## Spec-driven development workflow

1. **Specs live in `specs/<name>/spec.md`**. Before implementing any feature, read the relevant spec file(s).
2. **No spec = no implementation**. If a feature has no spec, write or extend the spec first, get it reviewed, then implement.
3. **Update `SPECS.md`** when a spec moves from Pending → In Progress → Implemented.

## Key dependencies

| Crate | Purpose |
|-------|---------|
| `tokio` | Async runtime |
| `tokio-rustls` | TLS for the UnrealIRCd server link |
| `serenity` | Discord Gateway + REST client |
| `serde` + `toml` | Config deserialization |
| `tracing` + `tracing-subscriber` | Structured logging (with `env-filter` feature for `RUST_LOG`) |
| `jiff` | Timestamp handling (the `IRCv3` `server-time` tag) |
| `thiserror` | Derive macros for typed error enums in each module |
| `anyhow` | Error propagation with context chains in the application/connection layer |
| `rand` | Random jitter for reconnect backoff |
| `hegeltest` | Property-based testing with Hegel (dev). Uses the `static-engine` feature, so the engine is in `Cargo.lock` and `cargo deny` checks it |
| `tracing-test` | Test harness for tracing assertions (dev) |
| `cargo-deny` | Dependency audit — CVEs, licences, duplicates (CI) |

## Prerequisites

`cargo-deny` and `cargo-mutants` are CLI tools that must be installed separately:

```
cargo install cargo-deny cargo-mutants
```

## Project structure

```
src/                    — implementation (see LAYOUT.md for per-module detail)
  irc/                  — IRC abstraction layer + UnrealIRCd S2S implementation
  discord/              — Discord Gateway handler, webhook sender, event/command types
specs/                  — behavioral specs (source of truth)
  <name>/spec.md        — the spec itself
research/               — research notes, protocol analysis, prior art (source material for specs)
tests/                  — integration tests
config.example.toml     — example config with dummy values (copy to config.toml)
SPECS.md                — spec implementation status tracker
TODO.md                 — open tasks, unfixed bugs, and deferred items
deny.toml               — cargo-deny configuration
hegel.toml              — Hegel property-test settings (case counts per profile)
```

## Code style

- Unit tests go inline with `#[cfg(test)]` modules.
- Integration tests that require real network connections or credentials must be annotated `#[ignore]` until a mock harness exists.
- Integration tests that don't require external connections go in `tests/` (e.g., `tests/config.rs`, `tests/formatting.rs`).
- Use **property-based tests** (Hegel, crate `hegeltest`) wherever a function has edge-case-prone input domains — formatting transforms, string validation, message splitting, and routing logic are all good candidates. Prefer `#[hegel::test]` functions over hand-picked example inputs for these cases. Import `hegel::prelude::*`. Hegel regexes use Python `re` syntax, which has no Unicode classes such as `\PC`; use `gs::text()` with `exclude_categories` instead. To keep a known failing input, add `#[hegel::explicit_test_case(...)]`. `hegel.toml` sets the case count for each profile. When fixing a bug, write the property test **before** the fix — a good property (e.g., "no-`@`-input is identity", "underscore-delimited word mid-sentence always converts") would have caught the class of bug, not just the specific instance. The property test should fail on the unfixed code, confirming it captures the defect.
- **Async event serialization**: IRC and Discord events must be funnelled through `tokio::sync::mpsc` channels to a single processing task per direction. Do not `tokio::spawn` a new task per incoming event — concurrent handlers will race on shared state.
- `#![deny(unsafe_code)]` must appear at the crate root, and `unsafe_code = "forbid"` is set in `[lints.rust]` in `Cargo.toml`. There is no justified use of `unsafe` in this project.

### Error handling

- **`thiserror`** for typed error enums in library/module code. Each module that can fail defines its own error enum with `#[derive(thiserror::Error)]`.
- **`anyhow`** for error propagation in the application/connection layer (`main.rs`, connection loops) where the caller only needs a human-readable error chain, not programmatic matching.
- **Never `unwrap()` or `expect()` in non-test code** unless the invariant is provably upheld by construction and a comment explains why. Prefer `?`, `ok_or()`, `ok_or_else()`, or `unwrap_or()`.
- In test code, `unwrap()` and `expect()` are fine — a panic is the correct failure mode.

### What to test

**Test behaviour, not construction.** Do not write tests that merely construct a struct or enum variant and assert that the fields have the values you set — there is no logic there and the compiler already guarantees it. The rule of thumb: if removing the test would not catch any real bug, the test should not exist.

Write tests for:
- Functions with non-trivial logic (parsing, translation, transformation, routing).
- Edge cases and error paths of those functions.
- Any invariant that the compiler cannot enforce.

Do **not** write tests for:
- Constructing plain data types (`struct Foo { x: 1, y: 2 }` round-trips).
- Enum variant existence or field names.
- Trivial getters or `Clone`/`Debug` derives.

## Done means

A task is not done until all of the following pass with no errors or warnings:

```
cargo test                              # all non-ignored tests green
cargo clippy --all-targets -- -D warnings   # zero warnings in lib, bins, AND all test code
cargo fmt --check
cargo deny check                        # no CVEs, licence violations, or banned crates
```

Clippy pedantic and cargo lint groups should be enabled. If `Cargo.toml` does not yet contain a `[lints.clippy]` section, add one:

```toml
[lints.clippy]
pedantic = "warn"
cargo = "warn"
```

## Closing out a spec (Implemented)

Before marking a spec as Implemented in `SPECS.md`, run mutation testing scoped to the relevant module and address any surviving mutants:

```
HEGEL_DEFAULT_PROFILE=mutants cargo mutants -p disirc --file <module-path>
```

The `mutants` profile in `hegel.toml` makes the Hegel tests derandomized and turns off shrinking, so each mutant gets a stable result and a failing property stops at the first counterexample.

On a local machine, limit the memory of each process. A mutant can make a loop run for ever and allocate without limit; one such mutant used 12 GB in two minutes. Run the command in a subshell, so that the limit does not stay on your shell:

```
(ulimit -v 4000000; MALLOC_ARENA_MAX=2 HEGEL_DEFAULT_PROFILE=mutants cargo mutants -j 4 -p disirc --file <module-path>)
```

- `ulimit -v 4000000` limits each process to 4 GB of address space. A runaway test then fails to allocate and aborts. The limit applies to each process. The build and the tests need about 1.3 GB, so with `-j 4`, one runaway test and three normal ones use about 8 GB.
- `MALLOC_ARENA_MAX=2` is required. Without it, glibc reserves 64 MB of address space for each thread, and the tests fail with "failed to spawn thread".
- CI does not use this limit. If a CI runner "lost communication with the server" during a mutation run, look for a new runaway loop.

Zero surviving mutants that represent real test gaps. Equivalent mutants and integration-only survivors (e.g., thin shims that require live network context, non-deterministic clock functions, async event loops) must be excluded with a brief justification next to `#[mutants::skip]` in code or next to `exclude_re` in `.cargo/mutants.toml`. If a mutant survives and is not equivalent, either fix the test gap or update the spec to explicitly exclude that case.

### Excluding equivalent mutants

Exclusions must be as specific as possible to avoid accidentally hiding real test gaps.

- **Whole-function exclusions**: Use the `#[mutants::skip]` attribute on the function, with a comment explaining why the function is excluded. This is appropriate when every possible mutation of the function is equivalent or untestable (e.g., non-deterministic clock functions, thin shims that require live network connections, `main` entry points).

  ```rust
  /// Returns the current Unix timestamp.
  // mutants::skip — non-deterministic clock function; cannot be tested deterministically.
  #[mutants::skip]
  fn unix_now() -> u64 { ... }
  ```

- **Specific mutation exclusions**: Add a regex to `exclude_re` in `.cargo/mutants.toml` with an adjacent comment explaining why. This is appropriate when only certain mutations of a function are equivalent while others are real test targets.

  ```toml
  exclude_re = [
      # sentinel_to_char: input values are always in-range (produced by
      # strip_irc_formatting), so < vs <= is equivalent.
      "replace < with <= in sentinel_to_char",
  ]
  ```

Prefer `#[mutants::skip]` over config-file exclusions when the entire function should be skipped — it keeps the rationale next to the code. Use config-file exclusions for specific mutation patterns within otherwise-testable functions.

### Scrutinising "equivalent" mutants

Most surviving mutants are **not** truly equivalent — they indicate real test gaps. Before classifying a mutant as equivalent:

1. **Trace the mutation manually** through at least two concrete inputs, including edge cases. Show that the mutated code produces identical observable output for every reachable path, not just the common case.
2. **Consider writing a test first.** If you can construct any input where the mutation changes the output, it is not equivalent — write that test.
3. **Consider a code change.** If a guard or condition is genuinely redundant (e.g., `end > 0` when `end >= 1` is guaranteed by a prior check), removing the redundant code eliminates the mutant target entirely and is preferable to adding an exclusion.
4. **Exclusion is a last resort.** Only exclude after exhausting both "write a test" and "simplify the code" options, and document the reasoning in the exclusion comment with enough detail that a reviewer can verify the equivalence claim.

## When to commit

Commit at these natural boundaries — not before:

1. **Spec approved** — after a spec has been written and reviewed, before any implementation begins. Message: `spec: add/update <spec-name>`.
2. **Task complete** — after each individual implementation task passes `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `cargo fmt --check`. Message: `feat(<module>): <task description>`.
3. **Spec implemented** — after all tasks for a spec are done and mutation testing is clean, mark the spec Implemented in `SPECS.md`. Message: `chore: mark <spec-name> as Implemented`.

Valid commit message prefixes: `feat(<module>)`, `fix(<module>)`, `refactor(<module>)`, `chore(<scope>)`, `spec:`, `test(<module>)`.

Each task should be a single focused commit. Do not batch multiple tasks into one commit.

Do **not** commit:
- Failing tests or clippy warnings.
- Work in progress mid-implementation.
- Spec drafts that haven't been reviewed.

## Before raising a PR

1. After the "Done means" checks pass, run the `pr-reviewer` agent (`.claude/agents/pr-reviewer.md`) on the branch. Give it the draft PR description. It reports correctness findings and reductions in two lists.
2. Fix each finding, or decide not to. Fix every `bug` finding.
3. Put each fix in a commit. The commit message says which finding it fixes.
4. If anything changed, run the "Done means" checks again.
5. In the PR description, list only the findings that you did not fix, with the reason. If you fixed all of them, write nothing about the review.

The agent is told not to change files, but it has `Bash`, so this is not enforced. It preloads the `hegel-review` and `ponytail-review` skills. These come from plugins that each user installs. Without them, the agent runs without those checklists.

### PR descriptions

A PR description is for the person who reviews the final diff. It describes the change as it is now.

- Say what the change does, why, and what a reviewer must decide or check.
- Do not describe earlier drafts, review rounds, or fixes to code that the diff does not contain. That history belongs in the commit messages.
- Do not describe how you did the work (which agents ran, at which effort, or in which session).
- Keep every statement true of the final diff. When a later commit changes something, update the description in the same step.
- Check a test-plan item only when you ran it. Remove items that no longer apply.

## Research workflow

### When to do research

Before writing or updating a spec that touches an external protocol, API, or prior art, research the topic and record findings in `research/`. Specs cite research files; research files cite primary sources (URLs, RFCs, commit hashes).

**Always check `research/INDEX.md` first.** If the topic is already covered, read the existing file rather than re-investigating. After completing new research, add a row to `research/INDEX.md` before proceeding.

### Parallelise research with subagents

When a task involves multiple independent research questions, launch them as parallel subagents in a single message rather than sequentially. Examples of parallelisable work:
- Analysing multiple prior-art repositories simultaneously
- Fetching protocol documentation alongside API documentation
- Checking multiple external sources for the same fact

Do not serialise research steps that have no dependency on each other.

### Research files (`research/`)

Each research file covers one topic and follows this structure:

```markdown
# <Topic>

## Summary
Two or three sentences: what was investigated and the key conclusion.

## Findings
Detailed notes, relevant quotes, code snippets, gotchas.

## References
- [Title](URL) — accessed YYYY-MM-DD
- [RFC NNNN §N.N](https://tools.ietf.org/html/rfcNNNN#section-N.N) — accessed YYYY-MM-DD
```

### References in specs

Every spec that draws on external sources must include a `## References` section at the bottom. Cite either:
- A `research/` file: `[research/topic.md](../../research/topic.md)` (two levels up from `specs/<name>/spec.md`)
- A primary source directly if no research file exists: `[Title](URL) — accessed YYYY-MM-DD`

Do not write spec behaviour from memory alone when a primary source exists and is fetchable.

The same applies to **tool and library recommendations**: always provide links to the project/docs, and do not claim specific projects use a tool without verifying (e.g. by checking their repo).

## Security

- Never commit `config.toml` containing real tokens. Use `config.example.toml` for examples.
- The Discord bot token and IRC connection passwords are secrets — treat them accordingly.
- Webhook URLs contain authentication tokens — treat them as secrets equivalent to the bot token.
- The IRC TLS connection uses `AcceptAnyCert` because IRC servers commonly use self-signed certificates. The link password is the real authentication mechanism. Do not weaken this further (e.g., by disabling TLS entirely).
- `@everyone` and `@here` must be suppressed on all IRC → Discord paths by default. This is a mandatory safety rule, not an operator option.
