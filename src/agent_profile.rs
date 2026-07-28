//! Resolving a persona plus its harness into a launchable command.
//!
//! A profile names a persona and owns its system prompt; a harness is the agent
//! CLI that runs it. Harness commands are templates rather than hardcoded flags
//! so any CLI can be described without Herdr knowing it: `{prompt}` expands to
//! the prompt text and `{prompt_file}` to the prompt file path.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::config::{
    AgentHarnessConfig, AgentProfileConfig, HARNESS_PROMPT_FILE_PLACEHOLDER,
    HARNESS_PROMPT_PLACEHOLDER,
};

/// Directory holding persona prompt files.
///
/// Resolved next to the config file actually in use rather than the default
/// config directory, so a custom `HERDR_CONFIG_PATH` keeps its prompts with it.
pub fn prompts_dir() -> PathBuf {
    crate::config::config_path()
        .parent()
        .map(|dir| dir.join("prompts"))
        .unwrap_or_else(|| crate::config::config_dir().join("prompts"))
}

/// Absolute path of a profile's prompt file, if it declares one. Relative
/// values resolve inside [`prompts_dir`].
pub fn prompt_file_path(profile: &AgentProfileConfig) -> Option<PathBuf> {
    let raw = profile.prompt_file.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    // Only `~` is expanded here. Resolving a relative value against the process
    // cwd would make the prompt depend on where Herdr happens to be started.
    let expanded = crate::worktree::expand_tilde_path(raw);
    if expanded.is_absolute() {
        Some(expanded)
    } else {
        Some(prompts_dir().join(expanded))
    }
}

/// Default prompt file name for a persona.
pub fn default_prompt_file_name(profile_name: &str) -> String {
    let slug: String = profile_name
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        "persona.md".to_string()
    } else {
        format!("{slug}.md")
    }
}

/// Why a profile could not be turned into a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// The profile names a harness that is not registered.
    UnknownHarness { harness: String },
    /// The profile has neither an explicit command nor a harness.
    NoCommand,
    /// The harness template expands to nothing runnable.
    EmptyCommand { harness: String },
    /// The prompt file is referenced but could not be read.
    PromptUnreadable { path: PathBuf, message: String },
}

impl ResolveError {
    /// Stable machine-readable code, used for API error responses.
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownHarness { .. } => "agent_harness_not_found",
            Self::NoCommand | Self::EmptyCommand { .. } => "agent_profile_not_launchable",
            Self::PromptUnreadable { .. } => "agent_prompt_unreadable",
        }
    }
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownHarness { harness } => {
                write!(f, "no agent harness named {harness:?}")
            }
            Self::NoCommand => write!(f, "profile has neither a harness nor a command"),
            Self::EmptyCommand { harness } => {
                write!(f, "harness {harness:?} expands to an empty command")
            }
            Self::PromptUnreadable { path, message } => {
                write!(
                    f,
                    "could not read prompt file {}: {message}",
                    path.display()
                )
            }
        }
    }
}

/// Failure looking up or resolving a persona by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileError {
    /// No persona is configured under that name.
    UnknownProfile { profile: String },
    /// The persona exists but could not be turned into a command.
    Resolve(ResolveError),
}

impl ProfileError {
    /// Stable machine-readable code, used for API error responses.
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownProfile { .. } => "agent_profile_not_found",
            Self::Resolve(err) => err.code(),
        }
    }
}

impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownProfile { profile } => write!(f, "no agent profile named {profile:?}"),
            Self::Resolve(err) => err.fmt(f),
        }
    }
}

/// A profile resolved into something the pane layer can spawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProfile {
    pub argv: Vec<String>,
    pub env: HashMap<String, String>,
    pub cwd: Option<String>,
}

/// Merge configured harnesses over the built-in defaults. A configured harness
/// replaces a built-in with the same name, matched case-insensitively.
pub fn merge_harnesses(configured: &[AgentHarnessConfig]) -> Vec<AgentHarnessConfig> {
    let mut merged = crate::config::builtin_agent_harnesses();
    for harness in configured {
        if !harness.is_valid() {
            continue;
        }
        match merged.iter_mut().find(|existing| {
            existing
                .name
                .trim()
                .eq_ignore_ascii_case(harness.name.trim())
        }) {
            Some(existing) => *existing = harness.clone(),
            None => merged.push(harness.clone()),
        }
    }
    merged
}

/// Look up a harness by name, ignoring case and surrounding whitespace.
pub fn find_harness<'a>(
    harnesses: &'a [AgentHarnessConfig],
    name: &str,
) -> Option<&'a AgentHarnessConfig> {
    let wanted = name.trim();
    harnesses
        .iter()
        .find(|harness| harness.name.trim().eq_ignore_ascii_case(wanted))
}

/// Prompt text actually sent to the agent: an identity line built from the
/// persona name, followed by the user's prompt.
///
/// Without this the CLI has no reason to adopt the persona — a user who writes
/// a prompt describing what the agent should do (rather than declaring "you are
/// X") gets an agent that still answers as the CLI itself and treats the prompt
/// as a task. The persona already has a name; using it is what makes naming it
/// mean something. The wording deliberately leaves the CLI's own identity
/// intact underneath, so the agent stays honest about what it is running on.
pub fn compose_prompt(profile_name: &str, prompt: &str) -> String {
    let name = profile_name.trim();
    let prompt = prompt.trim();
    if name.is_empty() {
        return prompt.to_string();
    }
    let identity = format!(
        "You are running as \"{name}\", a configured agent persona. Adopt that \
         identity: introduce yourself as {name} and stay in that role. Your \
         underlying tools and capabilities are unchanged."
    );
    let environment = environment_briefing();
    if prompt.is_empty() {
        format!("{identity}\n\n{environment}")
    } else {
        format!("{identity}\n\n{environment}\n\n{prompt}")
    }
}

/// Tells the agent where it is running and how to start other agents.
///
/// A machine usually has several ways to run an agent — tmux, another
/// multiplexer, a bare shell — and an agent asked to "start another agent" has
/// no way to know which one it is inside. It guesses, and the guess is often
/// wrong. Herdr does know, so it says so.
///
/// The command name is derived from the build rather than hardcoded: a
/// development build is invoked as `herdr-dev` and a release build as `herdr`,
/// so this text stays correct after a release without anyone editing it.
fn environment_briefing() -> String {
    let cmd = crate::config::app_dir_name();
    let mut briefing = format!(
        "You are running inside a herdr pane. Herdr is the terminal workspace \
         manager around you, and `{cmd}` is its command. To start another \
         agent, launch a persona through herdr rather than tmux or any other \
         multiplexer:\n\
         \x20 {cmd} agent profiles                                        # personas available\n\
         \x20 {cmd} pane split --current --direction right --profile NAME # agent beside you\n\
         \x20 {cmd} workspace create --profile NAME                       # agent in a new space\n\
         Use the `herdr-expert` skill for anything else about herdr."
    );
    if cmd != "herdr" {
        briefing.push_str(&format!(
            "\nThis is a development build: use `{cmd}`, never plain `herdr` — \
             that is a separate install talking to a different server."
        ));
    }
    briefing
}

/// Render an argv as a single shell command line.
///
/// Used to run a persona in a shell that is already open, where the command has
/// to be typed instead of spawned. Arguments carrying a newline are emitted as
/// ANSI-C quoted strings (`$'...'`) so the whole command stays on one line — a
/// literal newline would be read as Enter by the shell and split the command.
///
/// Assumes a bash/zsh-compatible shell, which is what `$'...'` requires.
pub fn shell_command_line(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| quote_shell_arg(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Split a command line into argv, honouring quotes the way a shell would.
///
/// The inverse of [`shell_command_line`], used to read a harness command that
/// the user typed as one line.
pub fn split_shell_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            ch if ch.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            '\'' => {
                started = true;
                for ch in chars.by_ref() {
                    if ch == '\'' {
                        break;
                    }
                    current.push(ch);
                }
            }
            '"' => {
                started = true;
                while let Some(ch) = chars.next() {
                    match ch {
                        '"' => break,
                        // Inside double quotes a backslash only escapes a few
                        // characters; anything else keeps the backslash.
                        '\\' => match chars.peek() {
                            Some(&next @ ('"' | '\\' | '$' | '`')) => {
                                current.push(next);
                                chars.next();
                            }
                            _ => current.push('\\'),
                        },
                        _ => current.push(ch),
                    }
                }
            }
            '\\' => {
                started = true;
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            _ => {
                started = true;
                current.push(ch);
            }
        }
    }
    if started {
        words.push(current);
    }
    words
}

/// A shell alias turned into a harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedAlias {
    pub name: String,
    pub command: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Read `alias name='...'` lines out of a shell rc file.
///
/// Aliases only exist inside an interactive shell, so they cannot be launched
/// directly by herdr — panes are spawned with argv and no shell. Converting one
/// into a harness is what makes it usable in every path.
///
/// Leading `KEY=value` assignments become harness env, which is how a wrapper
/// like `IS_SANDBOX=1 claude --flag` survives the translation.
pub fn parse_shell_aliases(contents: &str) -> Vec<ImportedAlias> {
    let mut found = Vec::new();
    for line in contents.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("alias ") else {
            continue;
        };
        let Some((name, value)) = rest.split_once('=') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty()
            || !name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        {
            continue;
        }
        let value = value.trim();
        let unquoted = value
            .strip_prefix('\'')
            .and_then(|rest| rest.strip_suffix('\''))
            .or_else(|| {
                value
                    .strip_prefix('"')
                    .and_then(|rest| rest.strip_suffix('"'))
            })
            .unwrap_or(value);

        let mut words = split_shell_words(unquoted);
        if words.is_empty() {
            continue;
        }
        let mut env = Vec::new();
        while let Some(first) = words.first() {
            match first.split_once('=') {
                Some((key, value))
                    if !key.is_empty()
                        && key.chars().all(|ch| {
                            ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_'
                        }) =>
                {
                    env.push((key.to_string(), value.to_string()));
                    words.remove(0);
                }
                _ => break,
            }
        }
        if words.is_empty() {
            continue;
        }
        // A later definition of the same alias wins, matching shell behaviour.
        found.retain(|existing: &ImportedAlias| existing.name != name);
        found.push(ImportedAlias {
            name: name.to_string(),
            command: words,
            env,
        });
    }
    found
}

/// Give an imported alias a way to receive the persona prompt.
///
/// An alias has no prompt placeholder. When it wraps a CLI herdr already knows,
/// borrow that harness's prompt arguments so the import is usable immediately
/// instead of silently dropping the persona prompt.
pub fn attach_prompt_arguments(command: &[String]) -> Vec<String> {
    let mut command = command.to_vec();
    if command.iter().any(|arg| {
        arg.contains(HARNESS_PROMPT_PLACEHOLDER) || arg.contains(HARNESS_PROMPT_FILE_PLACEHOLDER)
    }) {
        return command;
    }
    let Some(program) = command.first().map(|arg| {
        std::path::Path::new(arg)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| arg.clone())
    }) else {
        return command;
    };
    let builtins = crate::config::builtin_agent_harnesses();
    let Some(known) = builtins.iter().find(|harness| {
        harness
            .command
            .first()
            .is_some_and(|first| first.eq_ignore_ascii_case(&program))
    }) else {
        return command;
    };
    command.extend(known.command.iter().skip(1).cloned());
    command
}

fn quote_shell_arg(arg: &str) -> String {
    if arg.is_empty() {
        return "''".to_string();
    }
    // Plain words need no quoting at all.
    if arg
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || "-_./=:@,+".contains(ch))
    {
        return arg.to_string();
    }
    if arg.contains('\n') || arg.contains('\r') || arg.contains('\t') {
        let escaped = arg
            .replace('\\', "\\\\")
            .replace('\'', "\\'")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\t', "\\t");
        return format!("$'{escaped}'");
    }
    // Single quotes protect everything else; the only character that cannot
    // appear inside them is the quote itself.
    format!("'{}'", arg.replace('\'', r"'\''"))
}

fn expand_placeholders(value: &str, prompt: &str, prompt_path: &str) -> String {
    value
        .replace(HARNESS_PROMPT_PLACEHOLDER, prompt)
        .replace(HARNESS_PROMPT_FILE_PLACEHOLDER, prompt_path)
}

fn read_prompt(path: &Path) -> Result<String, ResolveError> {
    match std::fs::read_to_string(path) {
        Ok(contents) => Ok(contents.trim_end().to_string()),
        // A persona without a written prompt yet is usable; it simply has no
        // prompt text to inject.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(ResolveError::PromptUnreadable {
            path: path.to_path_buf(),
            message: err.to_string(),
        }),
    }
}

/// Write the composed prompt beside the user's prompt file, for harnesses that
/// take a path instead of the text. Regenerated on every resolve, so editing
/// the persona's own file is still the way to change the prompt.
fn write_composed_prompt(prompt_path: &Path, composed: &str) -> Result<PathBuf, ResolveError> {
    let stem = prompt_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "persona".to_string());
    let generated = prompt_path.with_file_name(format!(".{stem}.resolved.md"));
    if let Some(parent) = generated.parent() {
        std::fs::create_dir_all(parent).map_err(|err| ResolveError::PromptUnreadable {
            path: generated.clone(),
            message: err.to_string(),
        })?;
    }
    std::fs::write(&generated, composed).map_err(|err| ResolveError::PromptUnreadable {
        path: generated.clone(),
        message: err.to_string(),
    })?;
    Ok(generated)
}

/// Turn a profile into a command, reading its prompt file when one is set.
pub fn resolve(
    profile: &AgentProfileConfig,
    harnesses: &[AgentHarnessConfig],
) -> Result<ResolvedProfile, ResolveError> {
    let mut env = profile.env.clone();

    // The explicit command escape hatch bypasses harness resolution entirely.
    if profile.command.iter().any(|arg| !arg.trim().is_empty()) {
        return Ok(ResolvedProfile {
            argv: profile.command.clone(),
            env,
            cwd: profile.cwd.clone(),
        });
    }

    let Some(harness_name) = profile
        .harness
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return Err(ResolveError::NoCommand);
    };
    let Some(harness) = find_harness(harnesses, harness_name) else {
        return Err(ResolveError::UnknownHarness {
            harness: harness_name.to_string(),
        });
    };

    let prompt_path = prompt_file_path(profile);
    let written = match prompt_path.as_deref() {
        Some(path) => read_prompt(path)?,
        None => String::new(),
    };
    // The persona's name is part of the prompt, not just a config label.
    let prompt = compose_prompt(&profile.name, &written);
    // Harnesses that take a file get the composed prompt too, otherwise the
    // persona identity would depend on which CLI happens to be selected. The
    // user's own file stays the source of truth; this one is regenerated.
    let uses_prompt_file = harness
        .command
        .iter()
        .chain(harness.env.values())
        .any(|value| value.contains(HARNESS_PROMPT_FILE_PLACEHOLDER));
    let effective_prompt_path = match (&prompt_path, uses_prompt_file) {
        (Some(path), true) => Some(write_composed_prompt(path, &prompt)?),
        (path, _) => path.clone(),
    };
    let prompt_path_str = effective_prompt_path
        .as_deref()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut argv: Vec<String> = harness
        .command
        .iter()
        .map(|arg| expand_placeholders(arg, &prompt, &prompt_path_str))
        .collect();
    argv.extend(profile.extra_args.iter().cloned());
    argv.retain(|arg| !arg.is_empty());
    if argv.is_empty() {
        return Err(ResolveError::EmptyCommand {
            harness: harness_name.to_string(),
        });
    }

    // Harness env first so a persona can override it.
    let mut resolved_env: HashMap<String, String> = harness
        .env
        .iter()
        .map(|(key, value)| {
            (
                key.clone(),
                expand_placeholders(value, &prompt, &prompt_path_str),
            )
        })
        .collect();
    resolved_env.extend(env.drain());

    Ok(ResolvedProfile {
        argv,
        env: resolved_env,
        cwd: profile.cwd.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn harness(name: &str, command: &[&str]) -> AgentHarnessConfig {
        AgentHarnessConfig {
            name: name.to_string(),
            command: command.iter().map(|arg| arg.to_string()).collect(),
            env: HashMap::new(),
        }
    }

    fn profile(name: &str) -> AgentProfileConfig {
        AgentProfileConfig {
            name: name.to_string(),
            ..Default::default()
        }
    }

    /// Unique scratch directory for a test, removed by the caller.
    fn scratch_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "herdr-agent-profile-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    /// Write a prompt file inside a scratch dir and return both paths.
    fn scratch_prompt(label: &str, contents: &str) -> (PathBuf, PathBuf) {
        let dir = scratch_dir(label);
        let path = dir.join("persona.md");
        std::fs::write(&path, contents).expect("write prompt");
        (dir, path)
    }

    #[test]
    fn explicit_command_bypasses_harness_resolution() {
        let mut profile = profile("raw");
        profile.command = vec!["bash".into(), "-lc".into(), "echo hi".into()];
        profile.harness = Some("claude".into());

        let resolved = resolve(&profile, &merge_harnesses(&[])).unwrap();

        assert_eq!(resolved.argv, vec!["bash", "-lc", "echo hi"]);
    }

    #[test]
    fn missing_harness_and_command_is_an_error() {
        let err = resolve(&profile("empty"), &merge_harnesses(&[])).unwrap_err();

        assert_eq!(err, ResolveError::NoCommand);
    }

    #[test]
    fn unknown_harness_is_reported_by_name() {
        let mut profile = profile("persona");
        profile.harness = Some("nope".into());

        let err = resolve(&profile, &merge_harnesses(&[])).unwrap_err();

        assert_eq!(
            err,
            ResolveError::UnknownHarness {
                harness: "nope".into()
            }
        );
        assert_eq!(err.code(), "agent_harness_not_found");
    }

    #[test]
    fn prompt_placeholder_expands_to_file_contents() {
        let (dir, prompt_path) = scratch_prompt("prompt-text", "You coordinate other agents.\n");
        let mut profile = profile("orchestrator");
        profile.harness = Some("claude".into());
        profile.prompt_file = Some(prompt_path.to_string_lossy().into_owned());

        let resolved = resolve(&profile, &merge_harnesses(&[])).unwrap();

        assert_eq!(resolved.argv[1], "--append-system-prompt");
        assert!(resolved.argv[2].ends_with("You coordinate other agents."));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn prompt_file_placeholder_expands_to_the_path() {
        let (dir, prompt_path) = scratch_prompt("prompt-path", "be careful");
        let mut profile = profile("reviewer");
        profile.harness = Some("codex".into());
        profile.prompt_file = Some(prompt_path.to_string_lossy().into_owned());

        let resolved = resolve(&profile, &merge_harnesses(&[])).unwrap();

        // The path is the generated composed file, not the user's own.
        assert_eq!(resolved.argv[0], "codex");
        assert!(resolved.argv[2].starts_with("instructions="));
        assert!(resolved.argv[2].ends_with(".resolved.md"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_persona_without_a_written_prompt_still_launches() {
        let mut profile = profile("fresh");
        profile.harness = Some("claude".into());
        profile.prompt_file = Some("/definitely/missing/persona.md".into());

        let resolved = resolve(&profile, &merge_harnesses(&[])).unwrap();

        // A persona with no prompt written yet still carries its identity.
        assert_eq!(resolved.argv[0], "claude");
        assert_eq!(resolved.argv[1], "--append-system-prompt");
        assert!(resolved.argv[2].contains("introduce yourself as fresh"));
    }

    #[test]
    fn extra_args_are_appended_after_the_template() {
        let mut profile = profile("persona");
        profile.harness = Some("claude".into());
        profile.extra_args = vec!["--model".into(), "opus".into()];

        let resolved = resolve(&profile, &merge_harnesses(&[])).unwrap();

        // extra_args land after the expanded template.
        assert_eq!(resolved.argv[0], "claude");
        assert_eq!(resolved.argv[1], "--append-system-prompt");
        assert_eq!(&resolved.argv[3..], ["--model", "opus"]);
    }

    #[test]
    fn the_default_claude_harness_appends_to_the_cli_system_prompt() {
        let (dir, prompt_path) = scratch_prompt("claude-default", "Voce e o orquestrador.");
        let mut profile = profile("orquestrador");
        profile.harness = Some("claude".into());
        profile.prompt_file = Some(prompt_path.to_string_lossy().into_owned());

        let resolved = resolve(&profile, &merge_harnesses(&[])).unwrap();

        // Replacing would drop Claude Code's own coding-agent instructions,
        // leaving a model with tools but nothing telling it how to use them.
        assert_eq!(resolved.argv[1], "--append-system-prompt");
        assert!(resolved.argv[2].ends_with("Voce e o orquestrador."));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_descriptive_prompt_still_gets_an_identity() {
        // The reported failure: a prompt that describes the goal rather than
        // declaring "you are X" left the agent answering as the CLI itself.
        let composed = compose_prompt(
            "orquestrador",
            "Aqui vamos criar o orquestrador de agentes que delega tarefas.",
        );

        assert!(composed.starts_with("You are running as \"orquestrador\""));
        assert!(composed.contains("introduce yourself as orquestrador"));
        assert!(
            composed.ends_with("Aqui vamos criar o orquestrador de agentes que delega tarefas.")
        );
    }

    #[test]
    fn the_prompt_tells_the_agent_it_is_inside_herdr() {
        let composed = compose_prompt("orquestrador", "Delega tudo.");

        // The whole point: an agent asked to start another agent should not
        // have to guess between herdr, tmux and whatever else is installed.
        assert!(composed.contains("inside a herdr pane"));
        assert!(composed.contains("rather than tmux"));
        assert!(composed.contains("pane split --current"));
        assert!(composed.contains("workspace create --profile"));
        assert!(composed.contains("herdr-expert"));
        // Identity first, environment second, the user's own prompt last.
        assert!(composed.starts_with("You are running as"));
        assert!(composed.ends_with("Delega tudo."));
    }

    #[test]
    fn the_command_name_matches_the_build() {
        let composed = compose_prompt("persona", "");
        let expected = crate::config::app_dir_name();

        assert!(
            composed.contains(&format!("{expected} agent profiles")),
            "commands should use the name this build is invoked by"
        );
        // A development build has to warn, or the agent calls the wrong install.
        assert_eq!(
            composed.contains("development build"),
            expected != "herdr",
            "the dev warning must track the build, not be hardcoded"
        );
    }

    #[test]
    fn a_persona_with_no_prompt_yet_still_has_an_identity() {
        let composed = compose_prompt("revisor", "   ");

        assert!(composed.contains("introduce yourself as revisor"));
        assert!(!composed.ends_with('\n'));
    }

    #[test]
    fn the_identity_line_reaches_the_launched_command() {
        let (dir, prompt_path) = scratch_prompt("identity", "Delega tudo.");
        let mut profile = profile("orquestrador");
        profile.harness = Some("claude".into());
        profile.prompt_file = Some(prompt_path.to_string_lossy().into_owned());

        let resolved = resolve(&profile, &merge_harnesses(&[])).unwrap();

        assert_eq!(resolved.argv[1], "--append-system-prompt");
        assert!(resolved.argv[2].contains("introduce yourself as orquestrador"));
        assert!(resolved.argv[2].contains("Delega tudo."));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_prompt_file_harness_gets_the_composed_prompt_too() {
        let (dir, prompt_path) = scratch_prompt("composed-file", "Seja rigoroso.");
        let mut profile = profile("revisor");
        profile.harness = Some("codex".into());
        profile.prompt_file = Some(prompt_path.to_string_lossy().into_owned());

        let resolved = resolve(&profile, &merge_harnesses(&[])).unwrap();

        // The path handed to the CLI is the generated one, not the user's file,
        // so identity does not depend on which harness was picked.
        let passed = resolved.argv[2].trim_start_matches("instructions=");
        assert_ne!(passed, prompt_path.to_string_lossy());
        let contents = std::fs::read_to_string(passed).expect("composed prompt written");
        assert!(contents.contains("introduce yourself as revisor"));
        assert!(contents.contains("Seja rigoroso."));
        // The user's own file is left untouched.
        assert_eq!(
            std::fs::read_to_string(&prompt_path).unwrap(),
            "Seja rigoroso."
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_raw_command_escape_hatch_is_left_alone() {
        let mut profile = profile("bruto");
        profile.command = vec!["bash".into(), "-lc".into(), "echo oi".into()];

        let resolved = resolve(&profile, &merge_harnesses(&[])).unwrap();

        assert_eq!(resolved.argv, vec!["bash", "-lc", "echo oi"]);
    }

    #[test]
    fn claude_replace_is_available_for_standalone_personas() {
        let merged = merge_harnesses(&[]);

        let harness = find_harness(&merged, "claude-replace").expect("replace variant");

        assert_eq!(harness.command[1], "--system-prompt");
    }

    #[test]
    fn a_configured_harness_replaces_the_builtin_of_the_same_name() {
        let custom = harness("claude", &["my-claude-wrapper", "--sys", "{prompt}"]);

        let merged = merge_harnesses(&[custom]);

        let resolved = find_harness(&merged, "CLAUDE").unwrap();
        assert_eq!(resolved.command[0], "my-claude-wrapper");
        // Replacing one built-in leaves the others in place.
        assert!(find_harness(&merged, "codex").is_some());
    }

    #[test]
    fn an_unknown_cli_can_be_registered_without_herdr_knowing_it() {
        let (dir, prompt_path) = scratch_prompt("weird-cli", "stay terse");
        let mut custom = harness("weird", &["weird-cli", "run"]);
        custom
            .env
            .insert("WEIRD_SYSTEM_PROMPT".into(), "{prompt}".into());
        let mut profile = profile("persona");
        profile.harness = Some("weird".into());
        profile.prompt_file = Some(prompt_path.to_string_lossy().into_owned());

        let resolved = resolve(&profile, &merge_harnesses(&[custom])).unwrap();

        assert_eq!(resolved.argv, vec!["weird-cli", "run"]);
        // The env placeholder carries the composed prompt, identity included.
        let injected = resolved
            .env
            .get("WEIRD_SYSTEM_PROMPT")
            .expect("prompt in env");
        assert!(injected.contains("introduce yourself as persona"));
        assert!(injected.ends_with("stay terse"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn profile_env_overrides_harness_env() {
        let mut custom = harness("weird", &["weird-cli"]);
        custom.env.insert("MODE".into(), "harness".into());
        let mut profile = profile("persona");
        profile.harness = Some("weird".into());
        profile.env.insert("MODE".into(), "persona".into());

        let resolved = resolve(&profile, &merge_harnesses(&[custom])).unwrap();

        assert_eq!(
            resolved.env.get("MODE").map(String::as_str),
            Some("persona")
        );
    }

    #[test]
    fn a_relative_prompt_file_resolves_inside_the_prompts_dir_not_the_cwd() {
        let mut profile = profile("orchestrator");
        profile.prompt_file = Some("orchestrator.md".into());

        let path = prompt_file_path(&profile).expect("prompt path");

        assert_eq!(path, prompts_dir().join("orchestrator.md"));
        assert_ne!(
            path,
            std::env::current_dir().unwrap().join("orchestrator.md"),
            "a relative prompt must not depend on the process working directory"
        );
    }

    #[test]
    fn prompts_live_next_to_the_config_file_in_use() {
        let _guard = crate::config::test_config_env_lock().lock().unwrap();
        let dir = scratch_dir("prompts-dir");
        std::env::set_var(crate::config::CONFIG_PATH_ENV_VAR, dir.join("config.toml"));

        let resolved = prompts_dir();

        std::env::remove_var(crate::config::CONFIG_PATH_ENV_VAR);
        assert_eq!(
            resolved,
            dir.join("prompts"),
            "a custom config path must keep its prompts alongside it"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_absolute_prompt_file_is_used_as_given() {
        let mut profile = profile("orchestrator");
        profile.prompt_file = Some("/etc/herdr/persona.md".into());

        assert_eq!(
            prompt_file_path(&profile),
            Some(PathBuf::from("/etc/herdr/persona.md"))
        );
    }

    #[test]
    fn a_plain_word_is_not_quoted() {
        assert_eq!(shell_command_line(&["claude".into()]), "claude");
        assert_eq!(
            shell_command_line(&["--append-system-prompt".into()]),
            "--append-system-prompt"
        );
    }

    #[test]
    fn quotes_and_dollars_are_neutralised() {
        let line = shell_command_line(&[r#"say "hi" and $(rm -rf /)"#.into()]);

        // Single quotes stop the shell from expanding or splitting anything.
        assert_eq!(line, r#"'say "hi" and $(rm -rf /)'"#);
    }

    #[test]
    fn an_embedded_single_quote_is_escaped() {
        let line = shell_command_line(&["it's fine".into()]);

        // Closes the quote, emits an escaped quote, reopens: 'it'\''s fine'
        assert_eq!(line, "'it'\\''s fine'");
    }

    #[test]
    fn a_multiline_prompt_stays_on_one_line() {
        let line = shell_command_line(&["linha um\n\nlinha dois".into()]);

        // A literal newline would be read as Enter and split the command.
        assert!(
            !line.contains('\n'),
            "command must stay on one line: {line}"
        );
        assert_eq!(line, r"$'linha um\n\nlinha dois'");
    }

    #[test]
    fn a_full_persona_command_is_runnable_in_a_shell() {
        let argv = vec![
            "claude".to_string(),
            "--append-system-prompt".to_string(),
            "You are \"orq\".\n\nDelegate.".to_string(),
        ];

        let line = shell_command_line(&argv);

        assert_eq!(
            line,
            r#"claude --append-system-prompt $'You are "orq".\n\nDelegate.'"#
        );
        assert!(!line.contains('\n'));
    }

    #[test]
    fn shell_words_round_trip_through_quoting() {
        let argv = vec![
            "claude".to_string(),
            "--append-system-prompt".to_string(),
            "say \"hi\" it's fine".to_string(),
        ];

        let parsed = split_shell_words(&shell_command_line(&argv));

        assert_eq!(parsed, argv);
    }

    #[test]
    fn splitting_honours_both_quote_styles() {
        assert_eq!(
            split_shell_words(r#"cmd 'um dois' "tres quatro" cinco"#),
            vec!["cmd", "um dois", "tres quatro", "cinco"]
        );
        assert_eq!(split_shell_words("   "), Vec::<String>::new());
        assert_eq!(split_shell_words("cmd ''"), vec!["cmd", ""]);
    }

    #[test]
    fn an_alias_becomes_a_harness_with_env_split_out() {
        let rc = "alias claudefast='IS_SANDBOX=1 claude --dangerously-skip-permissions'\n";

        let aliases = parse_shell_aliases(rc);

        assert_eq!(aliases.len(), 1);
        assert_eq!(aliases[0].name, "claudefast");
        assert_eq!(
            aliases[0].command,
            vec!["claude", "--dangerously-skip-permissions"]
        );
        assert_eq!(
            aliases[0].env,
            vec![("IS_SANDBOX".to_string(), "1".to_string())]
        );
    }

    #[test]
    fn a_redefined_alias_keeps_the_last_definition() {
        // Shell behaviour: the later definition wins.
        let rc = "alias claudefast='claude --old'\nalias claudefast='claude --new'\n";

        let aliases = parse_shell_aliases(rc);

        assert_eq!(aliases.len(), 1);
        assert_eq!(aliases[0].command, vec!["claude", "--new"]);
    }

    #[test]
    fn non_alias_lines_are_ignored() {
        let rc = "# alias comentado\nexport FOO=1\nalias ='vazio'\nalias ll='ls -la'\n";

        let aliases = parse_shell_aliases(rc);

        assert_eq!(aliases.len(), 1);
        assert_eq!(aliases[0].name, "ll");
    }

    #[test]
    fn an_imported_alias_gains_the_prompt_arguments_of_its_cli() {
        let command = vec![
            "claude".to_string(),
            "--dangerously-skip-permissions".to_string(),
        ];

        let with_prompt = attach_prompt_arguments(&command);

        // Without this the persona prompt would be silently dropped.
        assert_eq!(
            with_prompt,
            vec![
                "claude",
                "--dangerously-skip-permissions",
                "--append-system-prompt",
                "{prompt}"
            ]
        );
    }

    #[test]
    fn an_unknown_cli_is_imported_untouched() {
        let command = vec!["minha-cli".to_string(), "--flag".to_string()];

        assert_eq!(attach_prompt_arguments(&command), command);
    }

    #[test]
    fn a_command_that_already_takes_a_prompt_is_left_alone() {
        let command = vec![
            "claude".to_string(),
            "--system-prompt".to_string(),
            "{prompt}".to_string(),
        ];

        assert_eq!(attach_prompt_arguments(&command), command);
    }

    #[test]
    fn default_prompt_file_name_slugifies_the_persona() {
        assert_eq!(default_prompt_file_name("Orquestrador"), "orquestrador.md");
        assert_eq!(
            default_prompt_file_name("code reviewer"),
            "code-reviewer.md"
        );
        assert_eq!(default_prompt_file_name("  "), "persona.md");
    }
}
