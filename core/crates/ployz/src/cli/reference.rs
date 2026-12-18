use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use clap::{Arg, Command};

const DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../docs/user/reference/cli"
);

fn tree() -> Command {
    let published = crate::published::Published::parse(include_bytes!(
        "../../tests/fixtures/published-manifest.json"
    ))
    .unwrap();
    let mut root = crate::published::attach(super::compiled(), &published);
    root.build();
    root
}

fn shown(command: &Command) -> impl Iterator<Item = &Command> {
    command
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
}

fn listed(arg: &Arg, globals: bool) -> bool {
    !arg.is_hide_set()
        && arg.is_global_set() == globals
        && !["help", "version"].contains(&arg.get_id().as_str())
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn escaped(text: &str) -> String {
    text.replace('<', "&lt;")
        .replace('*', "\\*")
        .replace('|', "\\|")
}

fn cell(text: &str) -> String {
    escaped(&flat(text))
}

fn name(arg: &Arg) -> String {
    let value = arg
        .get_value_names()
        .map(|names| {
            names
                .iter()
                .map(|n| format!("<{n}>"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_else(|| format!("<{}>", arg.get_id()));
    let Some(long) = arg.get_long() else {
        return value;
    };
    let mut name = arg
        .get_short()
        .map(|short| format!("-{short}, "))
        .unwrap_or_default();
    name.push_str(&format!("--{long}"));
    if arg.get_action().takes_values() {
        name.push_str(&format!(" {value}"));
    }
    name
}

fn arguments(out: &mut String, command: &Command, globals: bool) {
    let args = command
        .get_arguments()
        .filter(|arg| listed(arg, globals))
        .collect::<Vec<_>>();
    if args.is_empty() {
        return;
    }
    out.push_str("| Argument | What it does |\n| --- | --- |\n");
    for arg in args {
        let mut what = cell(
            &arg.get_long_help()
                .or(arg.get_help())
                .map(ToString::to_string)
                .unwrap_or_default(),
        );
        if !what.ends_with(['.', '!', '?']) {
            what.push('.');
        }
        let aliases = arg.get_visible_aliases().unwrap_or_default();
        if !aliases.is_empty() {
            let aliases = aliases
                .iter()
                .map(|a| format!("`--{a}`"))
                .collect::<Vec<_>>();
            write!(what, " Also {}.", aliases.join(", ")).unwrap();
        }
        let choices = arg
            .get_possible_values()
            .into_iter()
            .filter(|value| !value.is_hide_set())
            .map(|value| format!("`{}`", value.get_name()))
            .collect::<Vec<_>>();
        if !choices.is_empty() && arg.get_action().takes_values() {
            write!(what, " One of {}.", choices.join(", ")).unwrap();
        }
        let defaults = arg.get_default_values();
        if !defaults.is_empty()
            && !arg.is_hide_default_value_set()
            && arg.get_action().takes_values()
        {
            let defaults = defaults
                .iter()
                .map(|d| format!("`{}`", d.to_string_lossy()))
                .collect::<Vec<_>>();
            write!(what, " Default {}.", defaults.join(", ")).unwrap();
        }
        if let Some(env) = arg.get_env() {
            write!(what, " Reads `{}`.", env.to_string_lossy()).unwrap();
        }
        writeln!(
            out,
            "| `{}` | {} |",
            name(arg).replace('|', "\\|"),
            what.trim()
        )
        .unwrap();
    }
    out.push('\n');
}

fn after(out: &mut String, command: &Command, page: &str) {
    let Some(help) = command.get_after_help().map(ToString::to_string) else {
        return;
    };
    let mut text = Vec::new();
    let mut notes = Vec::new();
    for line in help.lines() {
        if let Some(permission) = line.strip_prefix("Needs ") {
            notes.push(format!("Needs `{permission}`."));
        } else if let Some(docs) = line.strip_prefix("Docs: ployz docs ") {
            if docs != page {
                notes.push(format!("See [{docs}](../../{docs})."));
            }
        } else {
            text.push(line);
        }
    }
    let text = text.join("\n");
    if !text.trim().is_empty() {
        writeln!(out, "```text\n{}\n```\n", text.trim()).unwrap();
    }
    if !notes.is_empty() {
        writeln!(out, "{}\n", notes.join(" ")).unwrap();
    }
}

fn section(out: &mut String, command: &Command, page: &str) {
    let mut usage = command.clone();
    let usage = usage.render_usage().to_string();
    let usage = usage.strip_prefix("Usage: ").unwrap_or(&usage);
    let about = command
        .get_long_about()
        .or(command.get_about())
        .map(ToString::to_string)
        .unwrap_or_default();
    writeln!(
        out,
        "## {}\n\n{}\n\n```sh\n{usage}\n```\n",
        command.get_bin_name().unwrap(),
        escaped(about.trim())
    )
    .unwrap();
    arguments(out, command, false);
    after(out, command, page);
    for sub in shown(command) {
        section(out, sub, page);
    }
}

fn front(title: &str, description: &str) -> String {
    format!(
        "---\ntitle: {title}\ndescription: {}\n---\n\n",
        serde_json::to_string(&flat(description)).unwrap()
    )
}

fn pages() -> BTreeMap<String, String> {
    let root = tree();
    let mut pages = BTreeMap::new();
    let mut index = front(
        "CLI reference",
        "Every ployz command and flag, from the CLI itself.",
    );
    index.push_str("Every `ployz` command, with its flags. The [CLI guide](../../cli/overview.md) shows how to install, sign in and script it.\n\nEvery command takes these flags:\n\n");
    arguments(&mut index, &root, true);
    index.push_str("| Command | What it does |\n| --- | --- |\n");
    let mut commands = shown(&root).collect::<Vec<_>>();
    commands.sort_by_key(|command| command.get_name());
    for command in commands {
        let page = format!("reference/cli/{}.md", command.get_name());
        let about = command
            .get_about()
            .map(ToString::to_string)
            .unwrap_or_default();
        let about = about.split(". ").next().unwrap_or_default();
        writeln!(
            index,
            "| [`ployz {}`]({}.md) | {} |",
            command.get_name(),
            command.get_name(),
            cell(about)
        )
        .unwrap();
        let mut out = front(&format!("ployz {}", command.get_name()), about);
        section(&mut out, command, &page);
        pages.insert(
            format!("{}.md", command.get_name()),
            out.trim_end().to_owned() + "\n",
        );
    }
    pages.insert("ployz.md".to_owned(), index.trim_end().to_owned() + "\n");
    pages
}

#[test]
fn reference_pages_match_the_cli() {
    let dir = Path::new(DIR);
    let pages = pages();
    if std::env::var_os("PLOYZ_BLESS").is_some() {
        std::fs::create_dir_all(dir).unwrap();
        for entry in std::fs::read_dir(dir).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        for (name, page) in &pages {
            std::fs::write(dir.join(name), page).unwrap();
        }
    }
    let on_disk = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .map(|entry| {
                    let path = entry.unwrap().path();
                    let name = path.file_name().unwrap().to_string_lossy().into_owned();
                    (name, std::fs::read_to_string(&path).unwrap())
                })
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    let stale = pages
        .keys()
        .chain(on_disk.keys())
        .filter(|name| pages.get(*name) != on_disk.get(*name))
        .collect::<std::collections::BTreeSet<_>>();
    assert!(
        stale.is_empty(),
        "docs/user/reference/cli is stale ({stale:?}); rerun with PLOYZ_BLESS=1 and commit it"
    );
}
