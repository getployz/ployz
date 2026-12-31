# Coding standards

Apply to new and touched code.

Architecture and the current compatibility policy live in [DESIGN.md](DESIGN.md).

## Types

A type cannot represent an illegal state. If two cases cannot both be true, they are not bools, string modes, or paired `Option`s. If two fields must stay consistent, they are one type, not two a caller can desync. Replace those shapes with a type that cannot hold the illegal combination.

A domain identifier or scalar value is a newtype, not `String` or a primitive. `MachineId` and `MachineName` are different types.

A method that is only legal in some states lives on a type that only exists in that state. Observer-relative phases stay enums: they are runtime facts.

## Errors

Library and daemon errors are `thiserror` types. The CLI maps those into `Failure`.

## CLI output

Every command that produces a result takes `--json` and prints it through `crate::ui`: one JSON object on stdout, keyed by noun (`{"servers": […]}`). Streams print one object per line. Anything human output reports is also in the JSON result. A mutation emits its outcome even when nothing changed. A command that cannot produce one JSON result refuses `--json` in the handler table; it never ignores the flag. A question goes to `/dev/tty`, never stdout. Under `--json`, or with nobody to ask (no terminal, `CI` or a coding agent), nothing asks or waits for a person, and `ployz_ui::unasked()` alone decides that. A choice then takes its documented default or fails with exit 4, naming the flag that settles it and the `ui::Unasked` reason, coded `confirmation_required`, `choice_required` or `secret_required`.

A command's entry in `VERBS` names its kind of output, and its handler gets that kind's writer from `ui::out` and returns the `ui::Done` only the writer makes: `Run::Result` answers once, `Run::Events` says what happens and then answers once, `Run::Lines` prints one item per line with no closing result, and `Run::Raw` passes on another program's bytes. Nothing else hands out a writer: outside unit tests, only dispatch's own answers (`--version`, a published command) and the installer seam the `cloud_init` tests drive take one, through constructors Clippy bans without a reason. A published command is a `result` whose JSON is the one value its manifest shapes, which can be an array. `ployz schema --json` shows the kind as `output`, and `tests/output_contract.rs` runs every command that names one, so a new command adds its call to `CALLS` there.

The result goes to stdout and everything else to stderr. Under `--json` stderr stays quiet: `ui::note` and `ui::warn` land in the result's `notes` and `warnings` (or the error's), a `Run::Events` command sends each note as a `note` event as it happens, and a `Run::Lines` command, which has no result, sends warnings as `warning` events too; only what is said after the result printed reaches stderr, and what a child program (`ssh`, the installer) writes there itself. A result finishes through its `ui::Answer`: `list` (a `Table`), `fields` (a `Fields` record), `done` (a sentence) or `reply`; side text goes through `ui::note`, `ui::warn`, `ui::warn_cause` and `ui::hint`. A fan-out finishes with `Answer::fanout`, whose `Gaps` warns once per unanswered Server by name and exits 3. Human output names Servers and shows Deployments as `#N`; an ID appears only to tell apart rows that would otherwise read the same, or where the ID is what the next command takes. A success `next:` hint appears only when the next step isn't obvious.

A fan-out result carries its per-Machine `failures` and `omitted`; a per-Machine `not_found` is not a failure. A fan-out answers `not_found` only when every Machine answered; otherwise it prints the partial result (a null value plus `failures`/`omitted`). A printed result with a part missing exits 3; a printed result that is itself a failure, such as a failed Deployment, exits by its code (`Failure::outcome`). A failure before any result prints `{"error": {code, message, details, cause}}` in the RPC error vocabulary. Give a `Failure` its real code (`not_found`, `ambiguous`, `conflict`, `unavailable`); `usage` means the input was wrong.

The exit code comes from the code, through the one table in `ui::exit_code`: `invalid_argument` and `ambiguous` exit 2, `confirmation_required`, `choice_required`, `secret_required` and `approval_required` exit 4, `forbidden` exits 5, every other failure (`unsupported` included) exits 1. An answer nobody could be asked for takes the code of what was missing: a yes is `confirmation_required`, a pick or a typed value `choice_required`, a secret `secret_required`. `usage` is for input that was given and is wrong. Exit 3 means only a partial result: part of what printed is missing because a Server failed or didn't answer, or the output stopped partway. Handlers never pick an exit code; only `exec` passes its process's code through `Failure::exit`.

A failure's first line is our sentence about the domain thing, capitalized and ending with a period. The raw cause (OS, HTTP, Docker text) is the error's `#[source]`. Human output prints the deepest source on one `cause:` line, and `--json` lists every source in `cause`, outermost first; never interpolate a source into `#[error]`, and never flatten an error with `to_string()` on its way to a `Failure`. Wrap a lower failure with `Failure::context` to keep its code and chain it as the cause.

The command that fixes or follows a failure is a typed hint, `Failure::hint(Hint::Next | Inspect | Retry | Undo | Closest | Valid)`, never prose in the message. Human output prints each hint on its own line: `next:`, `inspect:`, `retry:`, `undo:` and `valid:` lead with their label, and the near-miss prints unlabelled as `did you mean NAME?`. Only `inspect:` can repeat, so `valid:` prints once. JSON carries the hints in `details`.

JSON fields are only added, never renamed or repurposed. A short flag has one meaning across the whole tree.

## Decisions

A decision a model checks lives in `ployz-decide` as a pure function; the model calls it, never re-states it. Statement order across processes (the upgrade receipt and marker, the credential temp file and rename, pool ownership, removal marks, volume marks, Cloud's TypeScript walks) stays a model and links to the code by symbol path.

## Asking Servers

Any Server can be off or hung, so nothing the others can do waits for it.

- A read of one Server has a time limit, waits `.while_answering()`, or names why it can do neither in a `NoLimit`. Any other does not compile.
- Ask several Servers at once with `cluster::fan_out`. Its `PartialResult` names the Servers that didn't answer, and the caller says what each missing answer means. `scripts/server-loop-lint.py` refuses a loop that asks them one at a time.
- A step that is safe only when every Server answered, such as a Volume's first copy, refuses and names the silent ones. Never shorten that wait or treat silence as "no".

## Docs

A field or variant whose name and type already say what it holds takes no doc; when one has a doc, it says what the type cannot, such as units, who sets it, or what `None` means. `//` explains why (workaround, design), not what the next line does.
