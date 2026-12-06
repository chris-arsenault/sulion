use serde::Serialize;

pub const HELP_TEXT: &str = r#"Sulion code intelligence

Usage:
  sulion-code [--json] [--budget small|normal|large] <command> ...

Commands:
  help | status | index-status
  refresh [path]
  outline [path]
  prepare <path> <snapshot> <hunks-json> | prepare - [--action N]
    hunks: [{"block":7,"new":"..."}] or [{"start":7,"end":10,"new":"..."}]
  find <symbol-or-name> | locate '<behavior>' [path]
  def <path:line[:col] | symbol-id>
  refs <path:line[:col] | symbol-id>
  implementation | type-def | hover <path:line[:col] | symbol-id>
  rename <target> <new-name> | actions <target> | diagnostics <path:1>
  search <lang> <pattern> [path]
  patch <lang> <pattern> <rewrite> [path]
  pack <file | path:line-line | symbol-id> [1-8,20-24 | block=N]

Rules:
  scope is inferred from cwd; cd to change root
  pipe patch or rename --json into sulion-code prepare - for native editing
  def/refs use persistent semantic language servers; fallback is explicit

Start:
  sulion-code help
  sulion-code status
  sulion-code outline .
  sulion-code find <symbol-or-name>"#;

pub const OPTIONS: &[&str] = &["--json", "--budget small|normal|large"];

pub const RULES: &[&str] = &[
    "scope is inferred from cwd; cd to change root",
    "pipe patch or rename --json into sulion-code prepare - for native editing",
    "def/refs use persistent semantic language servers; fallback is explicit",
];

pub const EXAMPLES: &[&str] = &[
    "sulion-code help",
    "sulion-code status",
    "sulion-code outline .",
    "sulion-code find <symbol-or-name>",
];

pub const COMMANDS: &[HelpCommand] = &[
    HelpCommand {
        name: "rename",
        usage: "sulion-code rename <target> <new-name>",
        summary: "request language-server workspace edits",
    },
    HelpCommand {
        name: "actions",
        usage: "sulion-code actions <target>",
        summary: "read available language-server code actions",
    },
    HelpCommand {
        name: "diagnostics",
        usage: "sulion-code diagnostics <path:1>",
        summary: "compare a fresh file diagnostic report with the previous read",
    },
    HelpCommand {
        name: "prepare",
        usage: "sulion-code prepare <path> <snapshot> <hunks-json> | prepare - [--action N]",
        summary: "prepare an anchored replacement for the native editor",
    },
    HelpCommand {
        name: "locate",
        usage: "sulion-code locate '<behavior>' [path]",
        summary: "rank source passages for a behavior description",
    },
    HelpCommand {
        name: "implementation",
        usage: "sulion-code implementation <target>",
        summary: "find implementations through the language server",
    },
    HelpCommand {
        name: "type-def",
        usage: "sulion-code type-def <target>",
        summary: "find the type definition through the language server",
    },
    HelpCommand {
        name: "hover",
        usage: "sulion-code hover <target>",
        summary: "read language-server documentation and types",
    },
    HelpCommand {
        name: "help",
        usage: "sulion-code help",
        summary: "print this concise command reference",
    },
    HelpCommand {
        name: "status",
        usage: "sulion-code status",
        summary: "show root, index freshness, languages, and semantic availability",
    },
    HelpCommand {
        name: "index-status",
        usage: "sulion-code index-status",
        summary: "show index backlog and latest indexing job for the current root",
    },
    HelpCommand {
        name: "refresh",
        usage: "sulion-code refresh [path]",
        summary: "mark the current root or path dirty for background indexing",
    },
    HelpCommand {
        name: "outline",
        usage: "sulion-code outline [path]",
        summary: "list structural symbols for a file or directory",
    },
    HelpCommand {
        name: "find",
        usage: "sulion-code find <symbol-or-name>",
        summary: "find symbols by name",
    },
    HelpCommand {
        name: "def",
        usage: "sulion-code def <path:line[:col] | symbol-id>",
        summary: "find a definition through the persistent semantic runtime",
    },
    HelpCommand {
        name: "refs",
        usage: "sulion-code refs <path:line[:col] | symbol-id>",
        summary: "find references through the persistent semantic runtime",
    },
    HelpCommand {
        name: "search",
        usage: "sulion-code search <lang> <pattern> [path]",
        summary: "run structural ast-grep search",
    },
    HelpCommand {
        name: "patch",
        usage: "sulion-code patch <lang> <pattern> <rewrite> [path]",
        summary: "preview a structural rewrite and prepare its matched native edits",
    },
    HelpCommand {
        name: "pack",
        usage: "sulion-code pack <file | path:line-line | symbol-id> [1-8,20-24 | block=N]",
        summary: "read versioned source by file, selection, or symbol with indexed context for ranges and symbols",
    },
];

#[derive(Debug, Serialize)]
pub struct HelpResponse {
    pub schema_version: u32,
    pub command: &'static str,
    pub usage: &'static str,
    pub options: &'static [&'static str],
    pub commands: &'static [HelpCommand],
    pub rules: &'static [&'static str],
    pub examples: &'static [&'static str],
}

#[derive(Debug, Serialize)]
pub struct HelpCommand {
    pub name: &'static str,
    pub usage: &'static str,
    pub summary: &'static str,
}

pub fn help_response(schema_version: u32) -> HelpResponse {
    HelpResponse {
        schema_version,
        command: "help",
        usage: "sulion-code [--json] [--budget small|normal|large] <command> ...",
        options: OPTIONS,
        commands: COMMANDS,
        rules: RULES,
        examples: EXAMPLES,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_text_is_compact_and_teaches_one_entrypoint() {
        assert!(HELP_TEXT.contains("sulion-code help"));
        assert!(HELP_TEXT.contains("sulion-code prepare -"));
        assert!(HELP_TEXT.lines().count() <= 30);
        assert!(!HELP_TEXT.contains("sulion code "));
    }

    #[test]
    fn help_response_matches_text_contract() {
        let response = help_response(1);
        assert_eq!(response.command, "help");
        assert!(response
            .commands
            .iter()
            .any(|command| command.name == "pack"));
        assert_eq!(response.options, OPTIONS);
    }
}
