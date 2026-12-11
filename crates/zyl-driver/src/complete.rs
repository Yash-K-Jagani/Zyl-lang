//! The command table: one source for usage text, shell completions,
//! and the man page. Adding a command means adding a row here (and
//! the handler in `main`); nothing else is hand-maintained.

/// One subcommand of `zyl`.
pub struct CommandSpec {
    pub name: &'static str,
    /// One-line usage (also shown by `--help`).
    pub usage: &'static str,
    pub summary: &'static str,
}

pub const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "doctor",
        usage: "zyl doctor [--json]",
        summary: "Report toolchain health (LLVM, linker, runtime archive).",
    },
    CommandSpec {
        name: "check",
        usage: "zyl check <file>... [--json] [--level=check|strict|prove]",
        summary: "Type-check files without building. --json emits schema-v1 diagnostics.",
    },
    CommandSpec {
        name: "bindgen",
        usage: "zyl bindgen <header.h>",
        summary: "Generate Zyl extern declarations from a restricted C header subset.",
    },
    CommandSpec {
        name: "fmt",
        usage: "zyl fmt <file> [--check] [--stdout]",
        summary: "Format a source file in place (or check formatting with --check).",
    },
    CommandSpec {
        name: "run",
        usage: "zyl run [--engine=native|jit|interp] [--workers=N] <file> [--json]",
        summary: "Run a program. --json appends a schema-v1 exit envelope.",
    },
    CommandSpec {
        name: "test",
        usage: "zyl test [--engine=native|jit|interp] [--workers=N] <dir-or-file> [--json]",
        summary: "Run every .zyl program in a directory/file; exit 0 is a pass.",
    },
    CommandSpec {
        name: "doc",
        usage: "zyl doc [--check] [dir]",
        summary: "Print the stdlib catalogue; --check fails on undocumented public items.",
    },
    CommandSpec {
        name: "fix",
        usage: "zyl fix <file>",
        summary: "Apply structured diagnostic fixes (hash-validated) until clean.",
    },
    CommandSpec {
        name: "explain",
        usage: "zyl explain <CODE>",
        summary: "Print the contract page entry for a diagnostic code, offline.",
    },
    CommandSpec {
        name: "query",
        usage: "zyl query <callers|impls|effects|type> <target> [file-or-dir] [--json]",
        summary: "Semantic queries over the checked program (schema-v1 JSON).",
    },
    CommandSpec {
        name: "build",
        usage: "zyl build <file> [-o <path>] [--release] [--debug-info] [--json] [--emit=obj|llvm-ir|mir] [--sanitize=address]",
        summary: "Compile to a native binary, object file, LLVM IR, or MIR text.",
    },
    CommandSpec {
        name: "completions",
        usage: "zyl completions <bash|zsh|fish|powershell>",
        summary: "Print a shell completion script generated from the command table.",
    },
    CommandSpec {
        name: "man",
        usage: "zyl man",
        summary: "Print the zyl(1) man page generated from the command table.",
    },
    CommandSpec {
        name: "grammar",
        usage: "zyl grammar",
        summary: "Print the TextMate editor grammar generated from the lexer tables.",
    },
    CommandSpec {
        name: "lsp",
        usage: "zyl lsp",
        summary: "Run the language server on stdio (diagnostics, hover, definition, references, completion, code actions).",
    },
    CommandSpec {
        name: "new",
        usage: "zyl new <name>",
        summary: "Create a project directory with zyl.toml and src/main.zyl.",
    },
    CommandSpec {
        name: "lock",
        usage: "zyl lock [--check]",
        summary: "Regenerate zyl.lock, or verify it against the manifest with --check.",
    },
    CommandSpec {
        name: "add",
        usage: "zyl add <name@version|name@path>",
        summary: "Add a dependency to zyl.toml and re-pin the lockfile.",
    },
    CommandSpec {
        name: "remove",
        usage: "zyl remove <name>",
        summary: "Remove a dependency from zyl.toml and re-pin the lockfile.",
    },
    CommandSpec {
        name: "tree",
        usage: "zyl tree",
        summary: "Print the dependency tree.",
    },
    CommandSpec {
        name: "why",
        usage: "zyl why <name>",
        summary: "Print the dependency chain that pulls in a package.",
    },
    CommandSpec {
        name: "outdated",
        usage: "zyl outdated",
        summary: "List registry dependencies with newer versions in the local registry.",
    },
    CommandSpec {
        name: "vendor",
        usage: "zyl vendor",
        summary: "Copy dependency sources into vendor/ for offline builds.",
    },
    CommandSpec {
        name: "audit",
        usage: "zyl audit",
        summary: "Verify lockfile hashes and write zyl.sbom.json.",
    },
    CommandSpec {
        name: "cache",
        usage: "zyl cache verify",
        summary: "Recompute the build cache key and compare with the recorded entry.",
    },
    CommandSpec {
        name: "release",
        usage: "zyl release keygen | zyl release sign <file> --key <seed-hex> [--out <sig>] | zyl release verify <file> [--sig <path>] [--public-key <hex>]",
        summary: "Generate a signing key, sign a release archive, or verify its signature.",
    },
    CommandSpec {
        name: "registry",
        usage: "zyl registry serve <dir> [--addr <host:port>] | zyl registry publish <dir> --key <seed-hex> [--registry <dir>] | zyl registry yank <name@version> [--registry <dir>] | zyl registry rotate <name> --key <new-seed-hex> [--registry <dir>] | zyl registry list [<dir>]",
        summary: "Serve, publish, yank, or list signed package-registry versions.",
    },
];

const GLOBAL_FLAGS: &[&str] = &["--help", "--version", "-h", "-V"];

fn command_words() -> String {
    let mut words: Vec<&str> = COMMANDS.iter().map(|command| command.name).collect();
    words.extend(GLOBAL_FLAGS.iter().copied());
    words.join(" ")
}

/// Shell completion script for `shell`, generated from the table.
pub fn completions(shell: &str) -> Option<String> {
    let words = command_words();
    let script = match shell {
        "bash" => format!(
            "# zyl completions (generated by `zyl completions bash`)\n\
             _zyl() {{\n    local cur=\"${{COMP_WORDS[COMP_CWORD]}}\"\n    COMPREPLY=( $(compgen -W \"{words}\" -- \"$cur\") )\n}}\ncomplete -F _zyl zyl\n"
        ),
        "zsh" => format!(
            "#compdef zyl\n# zyl completions (generated by `zyl completions zsh`)\n_zyl() {{\n  local -a commands\n  commands=({})\n  _arguments '1:command:->cmds' '*::arg:->args'\n  case $state in\n    cmds) compadd -- $commands ;;\n  esac\n}}\n_zyl \"$@\"\n",
            COMMANDS
                .iter()
                .map(|command| format!("'{}:{}'", command.name, command.summary.replace('\'', "")))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        "fish" => {
            let mut out = String::from("# zyl completions (generated by `zyl completions fish`)\n");
            for command in COMMANDS {
                out.push_str(&format!(
                    "complete -c zyl -n '__fish_use_subcommand' -a {} -d '{}'\n",
                    command.name,
                    command.summary.replace('\'', "")
                ));
            }
            out
        }
        "powershell" => format!(
            "# zyl completions (generated by `zyl completions powershell`)\nRegister-ArgumentCompleter -CommandName zyl -ScriptBlock {{\n    param($wordToComplete)\n    \"{words}\".Split(' ') | Where-Object {{ $_ -like \"$wordToComplete*\" }} | ForEach-Object {{ [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }}\n}}\n"
        ),
        _ => return None,
    };
    Some(script)
}

/// The `zyl(1)` man page (roff), generated from the table.
pub fn man_page(version: &str) -> String {
    let mut out = format!(
        ".TH ZYL 1 \"\" \"zyl {version}\"\n.SH NAME\nzyl \\- the Zyl compiler\n.SH SYNOPSIS\n.B zyl\n.I command\n.RI [ options ]\n.SH DESCRIPTION\nZyl is a statically typed native language. This page is generated from the compiler's command table by `zyl man`.\n.SH COMMANDS\n"
    );
    for command in COMMANDS {
        out.push_str(&format!(
            ".TP\n.B {}\n{}\n.I {}\n",
            command.name,
            escape_roff(command.summary),
            escape_roff(command.usage)
        ));
    }
    out.push_str(".SH OPTIONS\n.TP\n.B \\-\\-help, \\-h\nPrint usage.\n.TP\n.B \\-\\-version, \\-V\nPrint the compiler version.\n.SH FILES\n.I zyl.toml\nThe project manifest.\n.I zyl.lock\nThe pinned lockfile.\n");
    out
}

fn escape_roff(text: &str) -> String {
    text.replace('\\', "\\\\").replace('-', "\\-")
}

/// The TextMate grammar for Zyl, generated from the lexer's keyword
/// and primitive-type tables — the single source editor grammars
/// derive from. Printed by `zyl grammar`.
pub fn textmate_grammar() -> String {
    let keywords: Vec<&str> = zyl_lexer::Keyword::ALL
        .iter()
        .map(|keyword| keyword.as_str())
        .collect();
    let primitives: Vec<&str> = zyl_lexer::PrimitiveType::ALL
        .iter()
        .map(|ty| ty.as_str())
        .collect();
    let quote = zyl_common::json::quote;
    format!(
        "{{\n  \"name\": \"Zyl\",\n  \"scopeName\": \"source.zyl\",\n  \"fileTypes\": [\"zyl\"],\n  \"patterns\": [\n    {{ \"name\": \"comment.line.double-slash.zyl\", \"match\": \"//.*$\" }},\n    {{ \"name\": \"comment.block.zyl\", \"begin\": \"/\\\\*\", \"end\": \"\\\\*/\" }},\n    {{ \"name\": \"string.quoted.double.zyl\", \"begin\": \"\\\"\", \"end\": \"\\\"\" }},\n    {{ \"name\": \"constant.character.zyl\", \"match\": \"'(?:\\\\.|[^'\\\\])'\" }},\n    {{ \"name\": \"constant.numeric.zyl\", \"match\": \"\\\\b(?:0[xX][0-9a-fA-F_]+|0[bB][01_]+|0[oO][0-7_]+|[0-9][0-9_]*(?:\\\\.[0-9_]+)?(?:[eE][+-]?[0-9_]+)?)\\\\b\" }},\n    {{ \"name\": \"storage.type.zyl\", \"match\": {} }},\n    {{ \"name\": \"keyword.control.zyl\", \"match\": {} }}\n  ]\n}}\n",
        quote(&format!("\\b(?:{})\\b", primitives.join("|"))),
        quote(&format!("\\b(?:{})\\b", keywords.join("|"))),
    )
}
