use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

const MIN_TOOL_RESULT_BYTES_FOR_COMPACTION: usize = 1024;
const READ_TOOL_NAMES: &[&str] = &[
    "read",
    "read_file",
    "readfile",
    "read_file_v2",
    "view",
    "view_file",
];
const MAX_GREP_MATCHES_PER_FILE: usize = 10;
const MAX_FIND_FILES_PER_DIRECTORY: usize = 10;
const MAX_FIND_DIRECTORIES: usize = 20;
const MAX_LS_ENTRIES: usize = 20_000;
const MAX_GO_TEST_JSON_BYTES: usize = 10 * 1024 * 1024;
const MAX_DEDUP_LOG_BYTES: usize = 10 * 1024 * 1024;
const AUTO_DETECT_PREFIX_BYTES: usize = 1024;
const MAX_AUTO_DETECT_OUTPUT_BYTES: usize = 10 * 1024 * 1024;
const MAX_NUMBERED_READ_BYTES: usize = 10 * 1024 * 1024;
const NUMBERED_READ_HEAD_LINES: usize = 120;
const NUMBERED_READ_TAIL_LINES: usize = 60;
const NUMBERED_READ_MIN_LINES: usize = 250;
const MAX_SEARCH_LIST_OUTPUT_BYTES: usize = 10 * 1024 * 1024;
const SEARCH_LIST_FILES_PER_DIRECTORY: usize = 10;
const SEARCH_LIST_MAX_DIRECTORIES: usize = 20;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ToolCompactionStats {
    pub compacted_results: usize,
    pub input_bytes: usize,
    pub output_bytes: usize,
}

fn is_error_tool_result(message: &Value) -> bool {
    for field in ["is_error", "__d_router_internal_tool_error"] {
        match message.get(field) {
            Some(Value::Bool(false)) | None => {}
            Some(_) => return true,
        }
    }
    match message.get("status") {
        Some(Value::String(status)) if status == "error" => true,
        Some(Value::String(status)) if status == "success" || status == "ok" => false,
        Some(_) => true,
        None => false,
    }
}

#[derive(Clone, Copy)]
enum CommandAwareFilter {
    CargoTest,
    CargoBuild,
    DedupLog,
    Pytest,
    GoTestJson,
    GitStatus,
    GitLog,
    GitDiff,
    Grep,
    Find,
    Tree,
    Ls,
    NumberedRead,
    SearchList,
}

fn is_lossy_autodetect_filter(filter: CommandAwareFilter) -> bool {
    matches!(
        filter,
        CommandAwareFilter::GitLog
            | CommandAwareFilter::GitDiff
            | CommandAwareFilter::Grep
            | CommandAwareFilter::NumberedRead
    )
}

pub fn compact_tool_results(body: &mut Value, command_aware: bool) -> ToolCompactionStats {
    let mut stats = ToolCompactionStats::default();
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return stats;
    };
    let (command_filters, tool_call_ids, read_tool_call_ids) =
        tool_call_metadata(messages, command_aware);

    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("tool") {
            continue;
        }
        if is_error_tool_result(message) {
            continue;
        }
        let call_id = message.get("tool_call_id").and_then(Value::as_str);
        if call_id.is_some_and(|id| read_tool_call_ids.contains(id)) {
            continue;
        }
        let Some(content) = message.get("content").and_then(Value::as_str) else {
            continue;
        };
        let input_bytes = content.len();
        if input_bytes < MIN_TOOL_RESULT_BYTES_FOR_COMPACTION {
            continue;
        }

        let explicit_filter = call_id.and_then(|id| command_filters.get(id)).copied();
        let mut compacted = if explicit_filter.is_some() {
            normalize_terminal_output(content).unwrap_or_else(|| content.to_owned())
        } else {
            content.to_owned()
        };
        let has_call_metadata = call_id.is_some_and(|id| tool_call_ids.contains(id));
        let detected_filter = command_aware
            .then(|| auto_detect_output_filter(content))
            .flatten();
        let auto_detect_candidate = explicit_filter.is_none()
            && detected_filter.is_some()
            && (!has_call_metadata
                || matches!(detected_filter, Some(CommandAwareFilter::SearchList)));
        let blocked_lossy_autodetect =
            auto_detect_candidate && detected_filter.is_some_and(is_lossy_autodetect_filter);
        let auto_detected_filter = auto_detect_candidate && !blocked_lossy_autodetect;
        let filter =
            explicit_filter.or_else(|| auto_detected_filter.then_some(detected_filter).flatten());
        let mut preserve_raw = blocked_lossy_autodetect;
        if let Some(filter) = filter {
            let filtered = match filter {
                CommandAwareFilter::CargoTest => compact_successful_cargo_test_output(&compacted),
                CommandAwareFilter::CargoBuild => compact_build_output(&compacted),
                CommandAwareFilter::DedupLog => compact_duplicate_log_lines(&compacted),
                CommandAwareFilter::Pytest => compact_pytest_output(&compacted),
                CommandAwareFilter::GoTestJson => compact_go_test_json_output(&compacted),
                CommandAwareFilter::GitStatus => compact_git_status_hints(&compacted),
                CommandAwareFilter::GitLog => compact_git_log_message_indentation(&compacted),
                CommandAwareFilter::GitDiff => compact_git_diff_context(&compacted),
                CommandAwareFilter::Grep => compact_grep_output(&compacted),
                CommandAwareFilter::Find => compact_find_output(&compacted),
                CommandAwareFilter::Tree => compact_tree_output(&compacted),
                CommandAwareFilter::Ls => compact_ls_long_output(&compacted),
                CommandAwareFilter::NumberedRead => compact_numbered_read_output(&compacted),
                CommandAwareFilter::SearchList => compact_search_list_output(&compacted),
            };
            if let Some(filtered) = filtered {
                if auto_detected_filter && filtered.len() >= input_bytes {
                    preserve_raw = true;
                } else {
                    compacted = filtered;
                }
            } else if auto_detected_filter
                || matches!(
                    filter,
                    CommandAwareFilter::GitDiff
                        | CommandAwareFilter::CargoBuild
                        | CommandAwareFilter::DedupLog
                        | CommandAwareFilter::Pytest
                        | CommandAwareFilter::GoTestJson
                        | CommandAwareFilter::Grep
                        | CommandAwareFilter::Find
                        | CommandAwareFilter::Tree
                        | CommandAwareFilter::Ls
                        | CommandAwareFilter::NumberedRead
                )
            {
                preserve_raw = true;
            }
        }
        if !preserve_raw {
            compacted = collapse_repeated_blank_lines(&compacted);
        }
        if compacted.len() < input_bytes {
            stats.compacted_results += 1;
            stats.input_bytes += input_bytes;
            stats.output_bytes += compacted.len();
            message["content"] = Value::String(compacted);
        }
    }
    stats
}

fn is_read_tool_name(name: &str) -> bool {
    READ_TOOL_NAMES
        .iter()
        .any(|candidate| name.eq_ignore_ascii_case(candidate))
}

fn tool_call_metadata(
    messages: &[Value],
    command_aware: bool,
) -> (
    HashMap<String, CommandAwareFilter>,
    HashSet<String>,
    HashSet<String>,
) {
    let mut ids = HashMap::new();
    let mut tool_call_ids = HashSet::new();
    let mut read_tool_call_ids = HashSet::new();
    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(calls) = message.get("tool_calls").and_then(Value::as_array) else {
            continue;
        };
        for call in calls {
            let Some(id) = call.get("id").and_then(Value::as_str) else {
                continue;
            };
            tool_call_ids.insert(id.to_owned());
            let name = call
                .get("function")
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if is_read_tool_name(name) {
                read_tool_call_ids.insert(id.to_owned());
            }
            if command_aware && let Some(filter) = command_aware_filter_for_call(call) {
                ids.insert(id.to_owned(), filter);
            }
        }
    }
    (ids, tool_call_ids, read_tool_call_ids)
}

fn command_aware_filter_for_call(call: &Value) -> Option<CommandAwareFilter> {
    let function = call.get("function").unwrap_or(&Value::Null);
    let name = function.get("name").and_then(Value::as_str).unwrap_or("");
    if !matches!(
        name,
        "exec"
            | "execute_command"
            | "run_command"
            | "exec_command"
            | "bash"
            | "shell"
            | "shell_command"
            | "terminal"
    ) {
        return None;
    }
    let arguments = function.get("arguments").unwrap_or(&Value::Null);
    let parsed;
    let arguments = if let Some(text) = arguments.as_str() {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return None;
        };
        parsed = value;
        &parsed
    } else {
        arguments
    };
    let command = arguments
        .get("command")
        .or_else(|| arguments.get("cmd"))
        .and_then(Value::as_str)
        .unwrap_or("");
    classify_command(command)
}

fn auto_detect_output_filter(text: &str) -> Option<CommandAwareFilter> {
    if text.len() > MAX_AUTO_DETECT_OUTPUT_BYTES {
        return None;
    }
    let mut prefix_end = 0;
    for (index, character) in text.char_indices() {
        let end = index + character.len_utf8();
        if end > AUTO_DETECT_PREFIX_BYTES {
            break;
        }
        prefix_end = end;
    }
    let prefix = text.get(..prefix_end)?;
    let lines: Vec<_> = prefix.lines().collect();
    let first = lines
        .iter()
        .map(|line| line.trim_start_matches('\u{feff}'))
        .find(|line| !line.trim().is_empty())?;

    if parse_search_list_header(first).is_some() {
        return Some(CommandAwareFilter::SearchList);
    }
    if first.starts_with("diff --git ") {
        return Some(CommandAwareFilter::GitDiff);
    }
    if first.starts_with("On branch ") || first.starts_with("HEAD detached at ") {
        return Some(CommandAwareFilter::GitStatus);
    }
    if let Some(hash) = first
        .strip_prefix("commit ")
        .and_then(|line| line.split_whitespace().next())
        && (7..=64).contains(&hash.len())
        && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Some(CommandAwareFilter::GitLog);
    }
    if lines.iter().any(|line| {
        let visible = line.trim();
        visible.starts_with("================")
            && (visible.contains(" test session starts ") || is_pytest_failure_header(visible))
    }) {
        return Some(CommandAwareFilter::Pytest);
    }
    if lines.iter().any(|line| {
        let Some(count) = line.trim().strip_prefix("running ") else {
            return false;
        };
        count
            .strip_suffix(" tests")
            .or_else(|| count.strip_suffix(" test"))
            .is_some_and(|count| count.trim().parse::<usize>().is_ok())
    }) && lines
        .iter()
        .any(|line| line.trim_start().starts_with("test ") && line.contains(" ... ok"))
    {
        return Some(CommandAwareFilter::CargoTest);
    }
    if lines.iter().any(|line| {
        let visible = line.trim_start();
        [
            "Compiling ",
            "Checking ",
            "Downloading ",
            "Downloaded ",
            "Fetching ",
        ]
        .iter()
        .any(|marker| visible.starts_with(marker))
    }) {
        return Some(CommandAwareFilter::CargoBuild);
    }
    if lines.iter().any(|line| {
        let event_line = line.trim().trim_start_matches('\u{feff}');
        serde_json::from_str::<Value>(event_line).is_ok_and(|event| {
            event.get("Action").and_then(Value::as_str).is_some()
                && ["Package", "Test", "Output", "Elapsed", "FailedBuild"]
                    .iter()
                    .any(|field| event.get(field).is_some())
        })
    }) {
        return Some(CommandAwareFilter::GoTestJson);
    }
    if lines
        .iter()
        .any(|line| line.contains("├──") || line.contains("└──"))
    {
        return Some(CommandAwareFilter::Tree);
    }
    if lines.len() >= 2
        && lines[0].trim().starts_with("total ")
        && lines[1]
            .split_whitespace()
            .next()
            .and_then(valid_ls_permission_mode)
            .is_some()
    {
        return Some(CommandAwareFilter::Ls);
    }

    let grep_like_lines = lines
        .iter()
        .filter(|line| {
            let Some((path, remainder)) = line.split_once(':') else {
                return false;
            };
            let Some((line_number, _)) = remainder.split_once(':') else {
                return false;
            };
            !path.is_empty() && line_number.parse::<usize>().is_ok_and(|number| number > 0)
        })
        .count();
    (grep_like_lines >= 2).then_some(CommandAwareFilter::Grep)
}

fn parse_search_list_header(header: &str) -> Option<usize> {
    let header = header.strip_prefix('\u{feff}').unwrap_or(header);
    let rest = header.strip_prefix("Result of search in '")?;
    let (_, suffix) = rest.split_once("' (total ")?;
    let count_and_unit = suffix.strip_suffix("):")?;
    let (count, unit) = count_and_unit.split_once(' ')?;
    if !matches!(unit, "file" | "files") || count.is_empty() {
        return None;
    }
    count.parse::<usize>().ok()
}

fn compact_search_list_output(text: &str) -> Option<String> {
    if text.len() > MAX_SEARCH_LIST_OUTPUT_BYTES || text.contains('\r') {
        return None;
    }

    let body = text.strip_suffix('\n').unwrap_or(text);
    let mut lines = body.split('\n');
    let header = lines.next()?;
    let declared_count = parse_search_list_header(header)?;
    let mut paths = Vec::new();
    for line in lines {
        let path = line.strip_prefix("- ")?;
        if path.is_empty()
            || path.trim() != path
            || path.contains(['\\', '\t'])
            || path.chars().any(char::is_control)
            || path.contains("//")
            || path.ends_with('/')
        {
            return None;
        }
        paths.push(path);
    }
    if paths.is_empty() || paths.len() != declared_count {
        return None;
    }

    let mut directories = BTreeMap::<String, Vec<&str>>::new();
    for path in &paths {
        let (directory, name) = match path.rsplit_once('/') {
            Some(("", name)) => ("/", name),
            Some((directory, name)) => (directory, name),
            None => (".", *path),
        };
        if name.is_empty() {
            return None;
        }
        directories
            .entry(directory.to_owned())
            .or_default()
            .push(name);
    }

    let mut output = format!(
        "{header}\n{} files in {} dirs:\n\n",
        paths.len(),
        directories.len()
    );
    for (directory, names) in directories.iter().take(SEARCH_LIST_MAX_DIRECTORIES) {
        if directory == "/" {
            output.push_str(&format!("/ ({}):\n", names.len()));
        } else {
            output.push_str(&format!("{directory}/ ({}):\n", names.len()));
        }
        for name in names.iter().take(SEARCH_LIST_FILES_PER_DIRECTORY) {
            output.push_str(&format!("  {name}\n"));
        }
        if names.len() > SEARCH_LIST_FILES_PER_DIRECTORY {
            output.push_str(&format!(
                "  +{}\n",
                names.len() - SEARCH_LIST_FILES_PER_DIRECTORY
            ));
        }
        output.push('\n');
    }
    if directories.len() > SEARCH_LIST_MAX_DIRECTORIES {
        output.push_str(&format!(
            "+{} more dirs\n",
            directories.len() - SEARCH_LIST_MAX_DIRECTORIES
        ));
    }
    while output.ends_with('\n') {
        output.pop();
    }

    (output.len() < text.len()).then_some(output)
}

fn classify_command(command: &str) -> Option<CommandAwareFilter> {
    if command.is_empty() || command.contains(['\n', '\r', '|', ';', '&', '>', '<', '$', '`']) {
        return None;
    }
    let mut parts = command.split_whitespace();
    let program = parts.next()?;
    let is_log_command = match program {
        "journalctl" => true,
        "docker" | "podman" | "docker-compose" | "kubectl" => parts.next() == Some("logs"),
        _ => false,
    };
    if is_log_command {
        return Some(CommandAwareFilter::DedupLog);
    }
    if program == "go" {
        if parts.next()? != "test" {
            return None;
        }
        for option in parts {
            if matches!(option, "-args" | "--") {
                break;
            }
            if option == "-json" {
                return Some(CommandAwareFilter::GoTestJson);
            }
        }
        return None;
    }
    if program == "cargo" {
        let mut cargo_parts = parts.clone();
        if cargo_parts
            .next()
            .is_some_and(|subcommand| matches!(subcommand, "build" | "check"))
        {
            if cargo_parts.clone().any(|option| {
                option == "--message-format" || option.starts_with("--message-format=")
            }) {
                return None;
            }
            return Some(CommandAwareFilter::CargoBuild);
        }
    }
    if program == "pytest" {
        return Some(CommandAwareFilter::Pytest);
    }
    if program == "grep" {
        let (mut line_numbers, mut filenames) = (false, false);
        for option in parts {
            match option {
                "--" => break,
                "--line-number" => line_numbers = true,
                "--with-filename" => filenames = true,
                "--no-filename" => return None,
                option if option.starts_with("--") => return None,
                option if option.starts_with('-') => {
                    let flags = &option[1..];
                    if flags.is_empty()
                        || !flags.chars().all(|flag| {
                            matches!(
                                flag,
                                'n' | 'H' | 'i' | 'r' | 'R' | 'w' | 'v' | 'E' | 'F' | 'G' | 'P'
                            )
                        })
                    {
                        return None;
                    }
                    line_numbers |= flags.contains('n');
                    filenames |= flags.contains('H');
                }
                _ => break,
            }
        }
        return (line_numbers && filenames).then_some(CommandAwareFilter::Grep);
    }
    if program == "find" {
        return Some(CommandAwareFilter::Find);
    }
    if program == "tree" {
        return Some(CommandAwareFilter::Tree);
    }
    if program == "ls" {
        return classify_ls_options(parts).then_some(CommandAwareFilter::Ls);
    }
    if program == "nl" {
        let mut numbers_blank_lines = false;
        for option in parts {
            if matches!(option, "-ba" | "--body-numbering=a") {
                numbers_blank_lines = true;
                continue;
            }
            if option == "--" {
                break;
            }
            if option.starts_with('-') {
                return None;
            }
            break;
        }
        return numbers_blank_lines.then_some(CommandAwareFilter::NumberedRead);
    }
    match (Some(program), parts.next()) {
        (Some("cargo"), Some("test")) if is_plain_cargo_test_command(command) => {
            Some(CommandAwareFilter::CargoTest)
        }
        (Some("git"), Some("status")) if parts.next().is_none() => {
            Some(CommandAwareFilter::GitStatus)
        }
        (Some("git"), Some("log")) if parts.next().is_none() => Some(CommandAwareFilter::GitLog),
        (Some("git"), Some("diff")) if parts.next().is_none() => Some(CommandAwareFilter::GitDiff),
        _ => None,
    }
}

fn is_plain_cargo_test_command(command: &str) -> bool {
    if command.is_empty() || command.contains(['\n', '\r', '|', ';', '&', '>', '<', '$', '`']) {
        return false;
    }
    let mut parts = command.split_whitespace();
    parts.next() == Some("cargo") && parts.next() == Some("test")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BuildProgressKind {
    Compiling,
    Checking,
    Downloading,
}

fn build_progress_kind(line: &str) -> Option<BuildProgressKind> {
    let line = line.trim();
    let has_word_after = |prefix: &str| {
        line.get(..prefix.len())
            .is_some_and(|found| found.eq_ignore_ascii_case(prefix))
            && line.get(prefix.len()..).is_some_and(|rest| {
                rest.chars().next().is_some_and(char::is_whitespace)
                    && rest.split_whitespace().next().is_some()
            })
    };
    if has_word_after("Compiling") {
        Some(BuildProgressKind::Compiling)
    } else if has_word_after("Checking") {
        Some(BuildProgressKind::Checking)
    } else if ["Downloading", "Downloaded", "Fetching"]
        .iter()
        .any(|prefix| has_word_after(prefix))
    {
        Some(BuildProgressKind::Downloading)
    } else {
        None
    }
}

fn compact_build_output(text: &str) -> Option<String> {
    if text.contains('\r') {
        return None;
    }

    let mut output = String::with_capacity(text.len());
    let mut run_kind = None;
    let mut run_count = 0usize;
    let mut first_run_line = None;
    let mut run_ends_with_newline = false;

    for raw_line in text.split_inclusive('\n') {
        let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
        if let Some(kind) = build_progress_kind(line) {
            if run_kind.is_some_and(|previous| previous != kind) {
                flush_build_progress(
                    &mut output,
                    &mut run_kind,
                    &mut run_count,
                    &mut first_run_line,
                    &mut run_ends_with_newline,
                );
            }
            run_kind = Some(kind);
            run_count += 1;
            first_run_line.get_or_insert(raw_line);
            run_ends_with_newline = raw_line.ends_with('\n');
        } else {
            flush_build_progress(
                &mut output,
                &mut run_kind,
                &mut run_count,
                &mut first_run_line,
                &mut run_ends_with_newline,
            );
            output.push_str(raw_line);
        }
    }
    flush_build_progress(
        &mut output,
        &mut run_kind,
        &mut run_count,
        &mut first_run_line,
        &mut run_ends_with_newline,
    );
    (output.len() < text.len()).then_some(output)
}

fn flush_build_progress(
    output: &mut String,
    run_kind: &mut Option<BuildProgressKind>,
    run_count: &mut usize,
    first_run_line: &mut Option<&str>,
    run_ends_with_newline: &mut bool,
) {
    let (Some(kind), Some(first_line)) = (*run_kind, *first_run_line) else {
        return;
    };
    if *run_count == 1 {
        output.push_str(first_line);
    } else {
        let summary = match kind {
            BuildProgressKind::Compiling => format!("Compiled {run_count} packages"),
            BuildProgressKind::Checking => format!("Checked {run_count} packages"),
            BuildProgressKind::Downloading => format!("Downloaded {run_count} packages"),
        };
        output.push_str(&summary);
        if *run_ends_with_newline {
            output.push('\n');
        }
    }
    *run_kind = None;
    *run_count = 0;
    *first_run_line = None;
    *run_ends_with_newline = false;
}

fn compact_successful_cargo_test_output(text: &str) -> Option<String> {
    if text.lines().any(|line| {
        line.contains("test result: FAILED")
            || line.starts_with("error:")
            || line.starts_with("error[")
            || line.contains("panicked at ")
    }) || !text
        .lines()
        .any(|line| line.starts_with("test result: ok."))
    {
        return None;
    }

    let mut output = String::with_capacity(text.len());
    let mut removed = false;
    for line in text.split_inclusive('\n') {
        let visible = line.trim_end_matches(['\r', '\n']);
        let passed_test = visible.starts_with("test ") && visible.ends_with(" ... ok");
        if passed_test {
            removed = true;
        } else {
            output.push_str(line);
        }
    }
    (removed && output.len() < text.len()).then_some(output)
}

#[derive(Default)]
struct GoTestPackageSummary {
    passed: usize,
    failed: usize,
    skipped: usize,
    failed_tests: Vec<String>,
    package_output: String,
    package_failed: bool,
    build_failed: bool,
    build_import: Option<String>,
}

fn go_test_package_index(
    name: &str,
    packages: &mut Vec<(String, GoTestPackageSummary)>,
    indexes: &mut HashMap<String, usize>,
) -> usize {
    if let Some(index) = indexes.get(name) {
        return *index;
    }
    let index = packages.len();
    packages.push((name.to_owned(), GoTestPackageSummary::default()));
    indexes.insert(name.to_owned(), index);
    index
}

fn is_go_test_action(action: &str) -> bool {
    matches!(
        action,
        "run"
            | "pause"
            | "cont"
            | "pass"
            | "bench"
            | "fail"
            | "output"
            | "skip"
            | "start"
            | "build-output"
            | "build-fail"
    )
}

fn parse_go_test_event(line: &str) -> Option<Value> {
    let trimmed = line.trim();
    let trimmed = trimmed.strip_prefix('\u{feff}').unwrap_or(trimmed);
    let event = serde_json::from_str::<Value>(trimmed).ok()?;
    if !event.is_object() {
        return None;
    }
    let action = event.get("Action")?.as_str()?;
    if !is_go_test_action(action) {
        return None;
    }
    for field in ["Package", "Test", "Output", "FailedBuild", "ImportPath"] {
        if event.get(field).is_some_and(|value| !value.is_string()) {
            return None;
        }
    }
    if event.get("Elapsed").is_some_and(|value| !value.is_number()) {
        return None;
    }
    if matches!(action, "output" | "build-output")
        && event.get("Output").and_then(Value::as_str).is_none()
    {
        return None;
    }
    if action == "build-output" && event.get("ImportPath").and_then(Value::as_str).is_none() {
        return None;
    }
    Some(event)
}

fn compact_go_test_json_output(text: &str) -> Option<String> {
    if text.len() > MAX_GO_TEST_JSON_BYTES {
        return None;
    }

    let mut events = Vec::new();
    let mut preamble = Vec::new();
    let mut saw_test_event = false;
    for line in text.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("go: downloading ") {
            preamble.push(line.to_owned());
            continue;
        }
        let event = parse_go_test_event(line)?;
        saw_test_event |= ["Package", "Test", "Output", "Elapsed", "FailedBuild"]
            .iter()
            .any(|field| event.get(field).is_some());
        events.push(event);
    }
    if events.is_empty() || !saw_test_event {
        return None;
    }

    let mut packages = Vec::<(String, GoTestPackageSummary)>::new();
    let mut package_indexes = HashMap::<String, usize>::new();
    let mut build_output = HashMap::<String, String>::new();
    let mut test_output = HashMap::<(String, String), String>::new();

    for event in events {
        let action = event.get("Action").and_then(Value::as_str)?;
        let package_name = event
            .get("Package")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or("unknown")
            .to_owned();
        let test_name = event
            .get("Test")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty());

        if action == "build-output" {
            let import_path = event.get("ImportPath").and_then(Value::as_str)?;
            let output = event.get("Output").and_then(Value::as_str)?;
            build_output
                .entry(import_path.to_owned())
                .or_default()
                .push_str(output);
            continue;
        }
        if action == "build-fail" {
            continue;
        }
        if action == "output" {
            let output = event.get("Output").and_then(Value::as_str)?;
            if let Some(test_name) = test_name {
                test_output
                    .entry((package_name, test_name.to_owned()))
                    .or_default()
                    .push_str(output);
            } else if !output.is_empty() {
                let index =
                    go_test_package_index(&package_name, &mut packages, &mut package_indexes);
                packages[index].1.package_output.push_str(output);
            }
            continue;
        }

        let index = go_test_package_index(&package_name, &mut packages, &mut package_indexes);
        let package = &mut packages[index].1;
        match action {
            "pass" if test_name.is_some() => package.passed += 1,
            "skip" if test_name.is_some() => package.skipped += 1,
            "fail" => {
                if let Some(test_name) = test_name {
                    package.failed += 1;
                    package.failed_tests.push(test_name.to_owned());
                } else if let Some(import_path) = event
                    .get("FailedBuild")
                    .and_then(Value::as_str)
                    .filter(|path| !path.is_empty())
                {
                    package.build_failed = true;
                    package.build_import = Some(import_path.to_owned());
                } else {
                    package.package_failed = true;
                }
            }
            _ => {}
        }
    }

    let total_passed: usize = packages.iter().map(|(_, package)| package.passed).sum();
    let total_test_failures: usize = packages.iter().map(|(_, package)| package.failed).sum();
    let total_skipped: usize = packages.iter().map(|(_, package)| package.skipped).sum();
    let total_build_failures = packages
        .iter()
        .filter(|(_, package)| package.build_failed)
        .count();
    let total_package_failures = packages
        .iter()
        .filter(|(_, package)| {
            package.package_failed && package.failed == 0 && !package.build_failed
        })
        .count();
    let total_failures = total_test_failures + total_build_failures + total_package_failures;
    if total_passed + total_failures + total_skipped == 0 {
        return None;
    }

    let mut output = String::new();
    for line in preamble {
        output.push_str(&line);
        output.push('\n');
    }
    if !output.is_empty() {
        output.push('\n');
    }
    output.push_str(&format!(
        "Go test: {total_passed} passed, {total_failures} failed"
    ));
    if total_skipped > 0 {
        output.push_str(&format!(", {total_skipped} skipped"));
    }
    output.push_str(&format!(" in {} packages", packages.len()));

    for (name, package) in &packages {
        if package.package_failed && package.failed == 0 && !package.build_failed {
            output.push_str(&format!("\n\n{} [FAIL]\n", compact_go_package(name)));
            append_go_test_output(&mut output, &package.package_output);
        }
    }
    for (name, package) in &packages {
        if !package.build_failed {
            continue;
        }
        output.push_str(&format!(
            "\n\n{} [build failed]\n",
            compact_go_package(name)
        ));
        if let Some(import_path) = package.build_import.as_deref()
            && let Some(errors) = build_output.get(import_path)
        {
            append_go_test_output(&mut output, errors);
        }
    }
    for (name, package) in &packages {
        if package.failed == 0 {
            continue;
        }
        output.push_str(&format!(
            "\n\n{} ({} passed, {} failed)\n",
            compact_go_package(name),
            package.passed,
            package.failed
        ));
        for test_name in &package.failed_tests {
            output.push_str(&format!("  [FAIL] {test_name}\n"));
            if let Some(details) = test_output.get(&(name.clone(), test_name.clone())) {
                append_go_test_output(&mut output, details);
            }
        }
    }
    Some(output)
}

fn append_go_test_output(output: &mut String, details: &str) {
    output.push_str(details);
    if !details.is_empty() && !details.ends_with('\n') {
        output.push('\n');
    }
}

fn compact_go_package(name: &str) -> &str {
    name.rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(name)
}

fn compact_numbered_read_output(text: &str) -> Option<String> {
    if text.len() > MAX_NUMBERED_READ_BYTES || text.contains('\r') {
        return None;
    }

    let has_final_newline = text.ends_with('\n');
    let body = text.strip_suffix('\n').unwrap_or(text);
    let mut head = Vec::with_capacity(NUMBERED_READ_HEAD_LINES);
    let mut tail = VecDeque::with_capacity(NUMBERED_READ_TAIL_LINES);
    let mut previous_number = None;
    let mut line_count = 0usize;

    for line in body.split('\n') {
        let number = numbered_read_line_number(line)?;
        if previous_number.is_some_and(|previous: usize| previous.checked_add(1) != Some(number)) {
            return None;
        }
        previous_number = Some(number);
        line_count += 1;

        if head.len() < NUMBERED_READ_HEAD_LINES {
            head.push(line);
        } else {
            if tail.len() == NUMBERED_READ_TAIL_LINES {
                tail.pop_front();
            }
            tail.push_back(line);
        }
    }

    if line_count < NUMBERED_READ_MIN_LINES {
        return None;
    }
    let omitted = line_count - head.len() - tail.len();
    let marker = format!("... +{omitted} lines truncated (file continues)");
    let mut output = String::new();
    for line in head
        .iter()
        .copied()
        .chain(std::iter::once(marker.as_str()))
        .chain(tail.iter().copied())
    {
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(line);
    }
    if has_final_newline {
        output.push('\n');
    }

    (output.len() < text.len()).then_some(output)
}

fn numbered_read_line_number(line: &str) -> Option<usize> {
    let line = line.trim_start_matches([' ', '\t']);
    let number_end = line.bytes().take_while(u8::is_ascii_digit).count();
    if number_end == 0 || !matches!(line.as_bytes().get(number_end), Some(b'\t' | b'|')) {
        return None;
    }
    let number = line.get(..number_end)?.parse::<usize>().ok()?;
    (number > 0).then_some(number)
}

fn compact_pytest_output(text: &str) -> Option<String> {
    let cleaned = strip_ansi_csi_sequences(text);
    let lines: Vec<_> = cleaned.split('\n').collect();
    let start = lines
        .iter()
        .position(|line| is_pytest_failure_header(line))?;
    Some(lines[start..].join("\n").trim_end_matches('\n').to_owned())
}

fn is_pytest_failure_header(line: &str) -> bool {
    let line = line.trim();
    let equals = line.bytes().take_while(|byte| *byte == b'=').count();
    if equals == 0 {
        return false;
    }
    let Some(rest) = line.get(equals..).and_then(|rest| rest.strip_prefix(' ')) else {
        return false;
    };
    let Some((section, trailing)) = rest.split_once(' ') else {
        return false;
    };
    matches!(section, "FAILURES" | "ERRORS")
        && !trailing.is_empty()
        && trailing.bytes().all(|byte| byte == b'=')
}

fn strip_ansi_csi_sequences(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut output = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == 0x1b && bytes.get(index + 1) == Some(&b'[') {
            let mut end = index + 2;
            while bytes
                .get(end)
                .is_some_and(|byte| (b'0'..=b'?').contains(byte))
            {
                end += 1;
            }
            while bytes
                .get(end)
                .is_some_and(|byte| (b' '..=b'/').contains(byte))
            {
                end += 1;
            }
            if bytes
                .get(end)
                .is_some_and(|byte| (b'@'..=b'~').contains(byte))
            {
                index = end + 1;
                continue;
            }
        }
        let character = text[index..]
            .chars()
            .next()
            .expect("index is always a UTF-8 boundary");
        output.push(character);
        index += character.len_utf8();
    }
    output
}

fn strip_ansi_osc_sequences(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut output = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == 0x1b && bytes.get(index + 1) == Some(&b']') {
            let mut end = index + 2;
            let next_index = loop {
                if end >= bytes.len() {
                    break None;
                }
                if bytes[end] == 0x07 {
                    break Some(end + 1);
                }
                if bytes[end] == 0x1b && bytes.get(end + 1) == Some(&b'\\') {
                    break Some(end + 2);
                }
                end += 1;
            };
            if let Some(next_index) = next_index {
                index = next_index;
                continue;
            }
        }
        let character = text[index..]
            .chars()
            .next()
            .expect("index is always a UTF-8 boundary");
        output.push(character);
        index += character.len_utf8();
    }
    output
}

fn terminal_line_parts(line: &str) -> (&str, &str) {
    if let Some(content) = line.strip_suffix("\r\n") {
        (content, "\r\n")
    } else if let Some(content) = line.strip_suffix('\n') {
        (content, "\n")
    } else if let Some(content) = line.strip_suffix('\r') {
        (content, "")
    } else {
        (line, "")
    }
}

fn normalize_terminal_output(text: &str) -> Option<String> {
    if text.len() > MAX_AUTO_DETECT_OUTPUT_BYTES {
        return None;
    }
    let without_csi = strip_ansi_csi_sequences(text);
    let without_ansi = strip_ansi_osc_sequences(&without_csi);
    let has_ansi = without_ansi.len() < text.len();
    let has_progress_redraw = without_ansi.split_inclusive('\n').any(|raw_line| {
        let (line, _) = terminal_line_parts(raw_line);
        line.rsplit_once('\r')
            .is_some_and(|(_, latest)| !latest.is_empty())
    });
    if !has_ansi && !has_progress_redraw {
        return None;
    }
    let mut normalized = String::with_capacity(without_ansi.len());
    for raw_line in without_ansi.split_inclusive('\n') {
        let (mut line, ending) = terminal_line_parts(raw_line);
        if let Some((_, latest)) = line.rsplit_once('\r') {
            line = latest;
        }
        normalized.push_str(line.trim_end());
        normalized.push_str(ending);
    }
    (normalized.len() < text.len()).then_some(normalized)
}

fn compact_git_status_hints(text: &str) -> Option<String> {
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    let first = lines.first()?.trim_end_matches(['\r', '\n']);
    if !(first.starts_with("On branch ") || first.starts_with("HEAD detached at "))
        || text
            .lines()
            .any(|line| line.starts_with("fatal:") || line.starts_with("error:"))
    {
        return None;
    }

    let has_status_section = text.lines().any(|line| {
        matches!(
            line,
            "Changes to be committed:" | "Changes not staged for commit:" | "Untracked files:"
        ) || line.starts_with("nothing to commit")
            || line.starts_with("nothing added to commit")
    });
    if !has_status_section {
        return None;
    }

    let mut output = String::with_capacity(text.len());
    let mut removed = false;
    for line in lines {
        let visible = line.trim_end_matches(['\r', '\n']);
        if visible.starts_with("  (use \"git ") && visible.ends_with(')') {
            removed = true;
        } else {
            output.push_str(line);
        }
    }
    (removed && output.len() < text.len()).then_some(output)
}

fn compact_git_log_message_indentation(text: &str) -> Option<String> {
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    let mut output = String::with_capacity(text.len());
    let mut index = 0;
    let mut commits = 0;
    let mut changed = false;

    while index < lines.len() {
        let visible = lines[index].trim_end_matches(['\r', '\n']);
        if visible.is_empty() {
            output.push_str(lines[index]);
            index += 1;
            continue;
        }

        let hash = visible
            .strip_prefix("commit ")
            .and_then(|rest| rest.split_whitespace().next())?;
        if !matches!(hash.len(), 40 | 64) || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let suffix = &visible["commit ".len() + hash.len()..];
        if !(suffix.is_empty() || (suffix.starts_with(" (") && suffix.ends_with(')'))) {
            return None;
        }
        output.push_str(lines[index]);
        index += 1;

        if index < lines.len()
            && lines[index]
                .trim_end_matches(['\r', '\n'])
                .starts_with("Merge: ")
        {
            output.push_str(lines[index]);
            index += 1;
        }
        for prefix in ["Author: ", "Date: "] {
            if index >= lines.len()
                || !lines[index]
                    .trim_end_matches(['\r', '\n'])
                    .starts_with(prefix)
            {
                return None;
            }
            output.push_str(lines[index]);
            index += 1;
        }
        if index >= lines.len() || !lines[index].trim_end_matches(['\r', '\n']).is_empty() {
            return None;
        }
        output.push_str(lines[index]);
        index += 1;

        while index < lines.len() {
            let visible = lines[index].trim_end_matches(['\r', '\n']);
            if visible.starts_with("commit ") {
                break;
            }
            if visible.is_empty() {
                output.push_str(lines[index]);
            } else if lines[index].starts_with("    ") {
                output.push_str(&lines[index][4..]);
                changed = true;
            } else {
                return None;
            }
            index += 1;
        }
        commits += 1;
    }

    (commits > 0 && changed && output.len() < text.len()).then_some(output)
}

fn compact_git_diff_context(text: &str) -> Option<String> {
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    if lines.is_empty()
        || lines
            .iter()
            .any(|line| !line.ends_with('\n') || line.contains('\r'))
    {
        return None;
    }

    let mut output = String::with_capacity(text.len());
    let mut index = 0;
    let mut files = 0;
    let mut hunks = 0;
    let mut omitted_context = 0;

    while index < lines.len() {
        let file_header = diff_line(lines[index])?;
        if !file_header.starts_with("diff --git ")
            || file_header["diff --git ".len()..].trim().is_empty()
        {
            return None;
        }
        output.push_str(lines[index]);
        index += 1;

        let mut saw_old_path = false;
        let mut saw_new_path = false;
        while index < lines.len() {
            let line = diff_line(lines[index])?;
            if line.starts_with("@@ ") || line.starts_with("diff --git ") {
                break;
            }
            if let Some(old_path) = line.strip_prefix("--- ") {
                if saw_old_path || saw_new_path || old_path.is_empty() {
                    return None;
                }
                output.push_str(lines[index]);
                index += 1;
                let new_path = diff_line(lines.get(index)?)?;
                if !new_path
                    .strip_prefix("+++ ")
                    .is_some_and(|path| !path.is_empty())
                {
                    return None;
                }
                output.push_str(lines[index]);
                index += 1;
                saw_old_path = true;
                saw_new_path = true;
                continue;
            }
            if line.starts_with("+++ ") || !is_supported_git_diff_header(line) {
                return None;
            }
            output.push_str(lines[index]);
            index += 1;
        }

        if !saw_old_path || !saw_new_path {
            return None;
        }
        let mut file_hunks = 0;
        while index < lines.len() && diff_line(lines[index])?.starts_with("@@ ") {
            compact_git_diff_hunk(&lines, &mut index, &mut output, &mut omitted_context)?;
            file_hunks += 1;
            hunks += 1;
        }
        if file_hunks == 0 {
            return None;
        }
        files += 1;
    }

    (files > 0 && hunks > 0 && omitted_context > 0 && output.len() < text.len()).then_some(output)
}

fn diff_line(line: &str) -> Option<&str> {
    line.strip_suffix('\n')
}

fn is_supported_git_diff_header(line: &str) -> bool {
    if let Some(value) = line.strip_prefix("index ") {
        let mut parts = value.split_whitespace();
        let Some(hashes) = parts.next() else {
            return false;
        };
        let Some((old, new)) = hashes.split_once("..") else {
            return false;
        };
        let valid_hash = |hash: &str| {
            (4..=64).contains(&hash.len()) && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        };
        return valid_hash(old)
            && valid_hash(new)
            && parts.next().is_none_or(valid_git_mode)
            && parts.next().is_none();
    }

    for prefix in [
        "new file mode ",
        "deleted file mode ",
        "old mode ",
        "new mode ",
    ] {
        if let Some(mode) = line.strip_prefix(prefix) {
            return valid_git_mode(mode);
        }
    }
    for prefix in ["similarity index ", "dissimilarity index "] {
        if let Some(value) = line.strip_prefix(prefix).and_then(|v| v.strip_suffix('%')) {
            return value.parse::<u8>().is_ok_and(|percent| percent <= 100);
        }
    }
    ["rename from ", "rename to ", "copy from ", "copy to "]
        .iter()
        .any(|prefix| {
            line.strip_prefix(prefix)
                .is_some_and(|path| !path.is_empty())
        })
}

fn valid_git_mode(mode: &str) -> bool {
    mode.len() == 6 && mode.bytes().all(|byte| (b'0'..=b'7').contains(&byte))
}

fn compact_git_diff_hunk(
    lines: &[&str],
    index: &mut usize,
    output: &mut String,
    omitted_context: &mut usize,
) -> Option<()> {
    let header = diff_line(lines.get(*index)?)?;
    let (mut old_remaining, mut new_remaining) = parse_git_hunk_counts(header)?;
    if old_remaining == 0 && new_remaining == 0 {
        return None;
    }
    output.push_str(lines[*index]);
    *index += 1;

    let mut pending_context = Vec::new();
    let mut previous_was_content = false;
    while old_remaining > 0 || new_remaining > 0 {
        let line = *lines.get(*index)?;
        let visible = diff_line(line)?;
        if visible == "\\ No newline at end of file" {
            if !previous_was_content {
                return None;
            }
            flush_git_diff_context(output, &mut pending_context, true, omitted_context);
            output.push_str(line);
            previous_was_content = false;
            *index += 1;
            continue;
        }
        match visible.as_bytes().first()? {
            b' ' => {
                if old_remaining == 0 || new_remaining == 0 {
                    return None;
                }
                old_remaining -= 1;
                new_remaining -= 1;
                pending_context.push(line);
                previous_was_content = true;
            }
            b'-' => {
                if old_remaining == 0 {
                    return None;
                }
                old_remaining -= 1;
                flush_git_diff_context(output, &mut pending_context, false, omitted_context);
                output.push_str(line);
                previous_was_content = true;
            }
            b'+' => {
                if new_remaining == 0 {
                    return None;
                }
                new_remaining -= 1;
                flush_git_diff_context(output, &mut pending_context, false, omitted_context);
                output.push_str(line);
                previous_was_content = true;
            }
            _ => return None,
        }
        *index += 1;
    }

    if *index < lines.len() && diff_line(lines[*index])? == "\\ No newline at end of file" {
        if !previous_was_content {
            return None;
        }
        flush_git_diff_context(output, &mut pending_context, true, omitted_context);
        output.push_str(lines[*index]);
        *index += 1;
    }
    flush_git_diff_context(output, &mut pending_context, false, omitted_context);
    Some(())
}

fn parse_git_hunk_counts(header: &str) -> Option<(usize, usize)> {
    let (ranges, suffix) = header.strip_prefix("@@ -")?.split_once(" @@")?;
    if !suffix.is_empty() && !suffix.starts_with(' ') {
        return None;
    }
    let (old_range, new_range) = ranges.split_once(" +")?;
    let parse_range = |range: &str| {
        let mut parts = range.split(',');
        parts.next()?.parse::<usize>().ok()?;
        let count = parts
            .next()
            .map(str::parse::<usize>)
            .transpose()
            .ok()?
            .unwrap_or(1);
        parts.next().is_none().then_some(count)
    };
    Some((parse_range(old_range)?, parse_range(new_range)?))
}

fn flush_git_diff_context(
    output: &mut String,
    pending_context: &mut Vec<&str>,
    preserve: bool,
    omitted_context: &mut usize,
) {
    if pending_context.is_empty() {
        return;
    }
    if preserve {
        for line in pending_context.iter() {
            output.push_str(line);
        }
    } else {
        let count = pending_context.len();
        let label = if count == 1 { "line" } else { "lines" };
        output.push_str(&format!(
            " ... {count} unchanged context {label} omitted ...\n"
        ));
        *omitted_context += count;
    }
    pending_context.clear();
}

fn compact_grep_output(text: &str) -> Option<String> {
    struct Group {
        path: String,
        count: usize,
        last_line_number: Option<usize>,
        matches: Vec<(usize, String)>,
    }

    if !text.ends_with('\n') {
        return None;
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut group_indexes = HashMap::new();
    let mut newline = None;

    for raw_line in text.split_inclusive('\n') {
        let (line, line_ending) = if let Some(line) = raw_line.strip_suffix("\r\n") {
            (line, "\r\n")
        } else if let Some(line) = raw_line.strip_suffix('\n') {
            (line, "\n")
        } else {
            (raw_line, "")
        };
        if !line_ending.is_empty() {
            if newline.is_some_and(|observed| observed != line_ending) {
                return None;
            }
            newline = Some(line_ending);
        }

        let (path, remainder) = line.split_once(':')?;
        let (line_number, content) = remainder.split_once(':')?;
        let line_number = line_number.parse::<usize>().ok()?;
        if path.is_empty() || path.chars().any(char::is_control) || line_number == 0 {
            return None;
        }
        if content
            .split_once(':')
            .is_some_and(|(prefix, _)| prefix.parse::<usize>().is_ok())
        {
            return None;
        }

        let group_index = if let Some(index) = group_indexes.get(path) {
            *index
        } else {
            let index = groups.len();
            group_indexes.insert(path.to_owned(), index);
            groups.push(Group {
                path: path.to_owned(),
                count: 0,
                last_line_number: None,
                matches: Vec::new(),
            });
            index
        };
        let group = &mut groups[group_index];
        if group
            .last_line_number
            .is_some_and(|previous| line_number <= previous)
        {
            return None;
        }
        group.last_line_number = Some(line_number);
        group.count += 1;
        if group.matches.len() < MAX_GREP_MATCHES_PER_FILE {
            group.matches.push((line_number, content.to_owned()));
        }
    }

    if groups.is_empty() {
        return None;
    }
    let newline = newline.unwrap_or("\n");
    let mut output = String::with_capacity(text.len());
    for group in groups {
        let omitted = group.count - group.matches.len();
        output.push_str(&format!(
            "{} ({} matches):{newline}",
            group.path, group.count
        ));
        for (line_number, content) in group.matches {
            output.push_str(&format!("  {line_number}:{content}{newline}"));
        }
        if omitted > 0 {
            output.push_str(&format!(
                "  ... {omitted} more matches omitted ...{newline}"
            ));
        }
    }
    (output.len() < text.len()).then_some(output)
}

fn compact_find_output(text: &str) -> Option<String> {
    struct Directory {
        file_count: usize,
        shown_files: Vec<String>,
    }

    if !text.ends_with('\n') {
        return None;
    }

    let mut directories: BTreeMap<String, Directory> = BTreeMap::new();
    let mut file_count = 0usize;
    let mut newline = None;
    for raw_line in text.split_inclusive('\n') {
        let (path, line_ending) = if let Some(path) = raw_line.strip_suffix("\r\n") {
            (path, "\r\n")
        } else if let Some(path) = raw_line.strip_suffix('\n') {
            (path, "\n")
        } else {
            (raw_line, "")
        };
        if !line_ending.is_empty() {
            if newline.is_some_and(|observed| observed != line_ending) {
                return None;
            }
            newline = Some(line_ending);
        }
        if path.is_empty() || path.starts_with("find:") || path.chars().any(char::is_control) {
            return None;
        }

        let (directory, basename) = match path.rfind(['/', '\\']) {
            Some(0) => ("/", &path[1..]),
            Some(separator) => (&path[..separator], &path[separator + 1..]),
            None => (".", path),
        };
        if basename.is_empty() {
            return None;
        }

        let group = directories
            .entry(directory.to_owned())
            .or_insert_with(|| Directory {
                file_count: 0,
                shown_files: Vec::new(),
            });
        group.file_count += 1;
        if group.shown_files.len() < MAX_FIND_FILES_PER_DIRECTORY {
            group.shown_files.push(basename.to_owned());
        }
        file_count += 1;
    }

    if directories.is_empty() {
        return None;
    }

    let newline = newline.unwrap_or("\n");
    let mut output = format!(
        "{file_count} files in {} dirs:{newline}{newline}",
        directories.len()
    );
    for (directory, group) in directories.iter().take(MAX_FIND_DIRECTORIES) {
        let directory = directory.replace('\\', "/");
        output.push_str(&format!("{directory}/  ({}){newline}", group.file_count));
        for basename in &group.shown_files {
            output.push_str(&format!("  {basename}{newline}"));
        }
        let omitted = group.file_count - group.shown_files.len();
        if omitted > 0 {
            output.push_str(&format!("  +{omitted}{newline}"));
        }
    }
    if directories.len() > MAX_FIND_DIRECTORIES {
        output.push_str(&format!(
            "{newline}+{} more dirs{newline}",
            directories.len() - MAX_FIND_DIRECTORIES
        ));
    }

    (output.len() < text.len()).then_some(output)
}

fn classify_ls_options<'a>(options: impl Iterator<Item = &'a str>) -> bool {
    let mut long_format = false;
    for option in options {
        match option {
            "--long" => long_format = true,
            "--all" | "--almost-all" | "--color=never" => {}
            option if option.starts_with("--") => return false,
            option if option.starts_with('-') => {
                let flags = &option[1..];
                if flags.is_empty()
                    || !flags
                        .chars()
                        .all(|flag| matches!(flag, 'l' | 'a' | 'A' | '1'))
                {
                    return false;
                }
                long_format |= flags.contains('l');
            }
            _ => return false,
        }
    }
    long_format
}

fn compact_ls_long_output(text: &str) -> Option<String> {
    let has_crlf = text.contains("\r\n");
    if has_crlf {
        let without_crlf = text.replace("\r\n", "");
        if without_crlf.contains(['\r', '\n']) {
            return None;
        }
    } else if text.contains('\r') {
        return None;
    }
    let newline = if has_crlf { "\r\n" } else { "\n" };
    let mut lines: Vec<_> = text.split(newline).collect();
    let trailing_newline = lines.last() == Some(&"");
    if trailing_newline {
        lines.pop();
    }
    if lines.is_empty() {
        return None;
    }

    let mut entries = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if index == 0
            && let Some(total) = line.strip_prefix("total ")
        {
            if total.is_empty() || !total.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            continue;
        }
        let (kind, name, size) = parse_ls_long_line(line)?;
        if name == "." || name == ".." {
            continue;
        }
        if entries.len() >= MAX_LS_ENTRIES {
            return None;
        }
        entries.push((kind, name, size));
    }
    if entries.is_empty() {
        return None;
    }

    let mut output = String::with_capacity(text.len());
    let mut files = 0;
    let mut directories = 0;
    for (kind, name, size) in entries {
        match kind {
            'd' => {
                directories += 1;
                output.push_str("dir ");
                output.push_str(name);
                output.push('/');
            }
            '-' => {
                files += 1;
                output.push_str("file ");
                output.push_str(name);
                output.push_str("  ");
                output.push_str(&format_ls_size(size));
            }
            'l' => {
                files += 1;
                output.push_str("link ");
                output.push_str(name);
                output.push_str("  ");
                output.push_str(&format_ls_size(size));
            }
            _ => return None,
        }
        output.push_str(newline);
    }
    output.push_str(&format!("Summary: {files} files, {directories} dirs"));
    if trailing_newline {
        output.push_str(newline);
    }
    (output.len() < text.len()).then_some(output)
}

fn parse_ls_long_line(line: &str) -> Option<(char, &str, u64)> {
    let mut fields = line.split_whitespace();
    let kind = valid_ls_permission_mode(fields.next()?)?;
    let _link_count = fields.next()?.parse::<u64>().ok()?;
    let _owner = fields.next()?;
    let _group = fields.next()?;
    let size = fields.next()?.parse::<u64>().ok()?;
    let month = fields.next()?;
    let day = fields.next()?.parse::<u8>().ok()?;
    let date = fields.next()?;
    if !matches!(
        month,
        "Jan"
            | "Feb"
            | "Mar"
            | "Apr"
            | "May"
            | "Jun"
            | "Jul"
            | "Aug"
            | "Sep"
            | "Oct"
            | "Nov"
            | "Dec"
    ) || !(1..=31).contains(&day)
    {
        return None;
    }
    let valid_year = date
        .parse::<u16>()
        .is_ok_and(|year| (1900..=9999).contains(&year));
    let date_bytes = date.as_bytes();
    let valid_time = date_bytes.len() == 5
        && date_bytes[2] == b':'
        && date_bytes[..2].iter().all(u8::is_ascii_digit)
        && date_bytes[3..].iter().all(u8::is_ascii_digit)
        && date
            .get(..2)
            .and_then(|hour| hour.parse::<u8>().ok())
            .is_some_and(|hour| hour < 24)
        && date
            .get(3..)
            .and_then(|minute| minute.parse::<u8>().ok())
            .is_some_and(|minute| minute < 60);
    if !valid_year && !valid_time {
        return None;
    }

    let mut offset = 0;
    for field in line.split_whitespace().take(8) {
        let relative = line.get(offset..)?.find(field)?;
        offset += relative + field.len();
    }
    let name = line.get(offset..)?.strip_prefix(' ')?;
    if name.is_empty()
        || name.chars().next().is_some_and(char::is_whitespace)
        || name.chars().any(char::is_control)
    {
        return None;
    }
    Some((kind, name, size))
}

fn valid_ls_permission_mode(mode: &str) -> Option<char> {
    let bytes = mode.as_bytes();
    if !(bytes.len() == 10 || bytes.len() == 11 && matches!(bytes[10], b'+' | b'@' | b'.')) {
        return None;
    }
    let kind = *bytes.first()? as char;
    if !matches!(kind, 'd' | '-' | 'l')
        || !matches!(bytes[1], b'r' | b'-')
        || !matches!(bytes[2], b'w' | b'-')
        || !matches!(bytes[3], b'x' | b's' | b'S' | b'-')
        || !matches!(bytes[4], b'r' | b'-')
        || !matches!(bytes[5], b'w' | b'-')
        || !matches!(bytes[6], b'x' | b's' | b'S' | b'-')
        || !matches!(bytes[7], b'r' | b'-')
        || !matches!(bytes[8], b'w' | b'-')
        || !matches!(bytes[9], b'x' | b't' | b'T' | b'-')
    {
        return None;
    }
    Some(kind)
}

fn format_ls_size(size: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if size >= 1024 * 1024 {
        format!("{:.1}M", size as f64 / MIB)
    } else if size >= 1024 {
        format!("{:.1}K", size as f64 / KIB)
    } else {
        format!("{size}B")
    }
}

fn compact_tree_output(text: &str) -> Option<String> {
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    if lines.is_empty() {
        return None;
    }

    let mut contents = Vec::with_capacity(lines.len());
    let mut newline = None;
    for line in &lines {
        let (content, ending) = if let Some(content) = line.strip_suffix("\r\n") {
            (content, "\r\n")
        } else if let Some(content) = line.strip_suffix('\n') {
            (content, "\n")
        } else {
            if line.contains('\r') {
                return None;
            }
            (*line, "")
        };
        if !ending.is_empty() {
            if newline.is_some_and(|observed| observed != ending) {
                return None;
            }
            newline = Some(ending);
        }
        if content.trim_start().starts_with("tree:") {
            return None;
        }
        contents.push(content);
    }

    let summary_index = contents.iter().rposition(|line| !line.trim().is_empty())?;
    if !is_tree_summary(contents[summary_index].trim()) {
        return None;
    }
    let start = contents[..summary_index]
        .iter()
        .position(|line| !line.trim().is_empty())?;
    let mut end = summary_index;
    while end > start && contents[end - 1].trim().is_empty() {
        end -= 1;
    }
    if end == start {
        return None;
    }

    let mut output = String::with_capacity(text.len());
    for line in &lines[start..end] {
        output.push_str(line);
    }
    (output.len() < text.len()).then_some(output)
}

fn is_tree_summary(line: &str) -> bool {
    let Some((directories, files)) = line.split_once(", ") else {
        return false;
    };
    if files.contains(',') {
        return false;
    }

    fn matches_counted_noun(value: &str, singular: &str, plural: &str) -> bool {
        let Some((count, noun)) = value.split_once(' ') else {
            return false;
        };
        let Ok(count) = count.parse::<usize>() else {
            return false;
        };
        noun == if count == 1 { singular } else { plural }
    }

    matches_counted_noun(directories, "directory", "directories")
        && matches_counted_noun(files, "file", "files")
}

fn collapse_repeated_blank_lines(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut previous_blank_line = false;
    for line in text.split_inclusive('\n') {
        let blank_line = line == "\n" || line == "\r\n";
        if !blank_line || !previous_blank_line {
            output.push_str(line);
        }
        previous_blank_line = blank_line;
    }
    output
}

fn compact_duplicate_log_lines(text: &str) -> Option<String> {
    if text.len() > MAX_DEDUP_LOG_BYTES {
        return None;
    }
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<_> = text.split(newline).collect();
    if lines.iter().any(|line| {
        if newline == "\r\n" {
            line.contains(['\r', '\n'])
        } else {
            line.contains('\r')
        }
    }) {
        return None;
    }

    let mut output = Vec::<String>::with_capacity(lines.len());
    let mut previous = None;
    let mut run_count = 0usize;
    let mut blank_streak = 0usize;

    let flush_run = |output: &mut Vec<String>, previous: Option<&str>, run_count: usize| {
        if previous.is_some() && run_count > 1 {
            output.push(format!("  ... ({} duplicate lines)", run_count - 1));
        }
    };

    for line in lines {
        if line.trim().is_empty() {
            flush_run(&mut output, previous, run_count);
            if blank_streak == 0 {
                output.push(line.to_owned());
            }
            blank_streak += 1;
            previous = None;
            run_count = 0;
            continue;
        }

        blank_streak = 0;
        if previous == Some(line) {
            run_count += 1;
            continue;
        }
        flush_run(&mut output, previous, run_count);
        output.push(line.to_owned());
        previous = Some(line);
        run_count = 1;
    }
    flush_run(&mut output, previous, run_count);

    let compacted = output.join(newline);
    (compacted.len() < text.len()).then_some(compacted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cargo_test_request(output: String) -> Value {
        json!({"messages":[
            {"role":"assistant","tool_calls":[{
                "id":"call-test",
                "type":"function",
                "function":{"name":"run_command","arguments":"{\"command\":\"cargo test\"}"}
            }]},
            {"role":"tool","tool_call_id":"call-test","content":output}
        ]})
    }

    fn cargo_build_request(command: &str, output: String) -> Value {
        json!({"messages":[
            {"role":"assistant","tool_calls":[{
                "id":"call-build",
                "type":"function",
                "function":{"name":"run_command","arguments":{"command":command}}
            }]},
            {"role":"tool","tool_call_id":"call-build","content":output}
        ]})
    }

    fn pytest_request(output: String) -> Value {
        json!({"messages":[
            {"role":"assistant","tool_calls":[{
                "id":"call-pytest",
                "type":"function",
                "function":{"name":"run_command","arguments":{"command":"pytest"}}
            }]},
            {"role":"tool","tool_call_id":"call-pytest","content":output}
        ]})
    }

    fn go_test_request(command: &str, output: String) -> Value {
        json!({"messages":[
            {"role":"assistant","tool_calls":[{
                "id":"call-go-test",
                "type":"function",
                "function":{"name":"run_command","arguments":{"command":command}}
            }]},
            {"role":"tool","tool_call_id":"call-go-test","content":output}
        ]})
    }

    fn log_request(command: &str, output: String) -> Value {
        json!({"messages":[
            {"role":"assistant","tool_calls":[{
                "id":"call-logs",
                "type":"function",
                "function":{"name":"run_command","arguments":{"command":command}}
            }]},
            {"role":"tool","tool_call_id":"call-logs","content":output}
        ]})
    }

    fn append_go_event(output: &mut String, event: Value) {
        output.push_str(&event.to_string());
        output.push('\n');
    }

    fn git_request(command: &str, output: String) -> Value {
        json!({"messages":[
            {"role":"assistant","tool_calls":[{
                "id":"call-git",
                "type":"function",
                "function":{"name":"run_command","arguments":{"command":command}}
            }]},
            {"role":"tool","tool_call_id":"call-git","content":output}
        ]})
    }

    fn tool_result_request(output: String) -> Value {
        json!({"messages":[{"role":"tool","tool_call_id":"orphaned-call","content":output}]})
    }

    fn numbered_read_request(command: &str, output: String) -> Value {
        json!({"messages":[
            {"role":"assistant","tool_calls":[{
                "id":"call-numbered-read",
                "type":"function",
                "function":{"name":"run_command","arguments":{"command":command}}
            }]},
            {"role":"tool","tool_call_id":"call-numbered-read","content":output}
        ]})
    }

    fn numbered_read_output(lines: usize) -> String {
        (1..=lines)
            .map(|number| format!("{number:>6}\tline_{number:03}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn cursor_search_list_request(output: String) -> Value {
        json!({"messages":[
            {"role":"assistant","tool_calls":[{
                "id":"call-search-list",
                "type":"function",
                "function":{"name":"glob_file_search","arguments":{"pattern":"src/**/*.rs"}}
            }]},
            {"role":"tool","tool_call_id":"call-search-list","content":output}
        ]})
    }

    fn cursor_search_list_output(directory_count: usize, files_per_directory: usize) -> String {
        let file_count = directory_count * files_per_directory;
        let mut output = format!("Result of search in 'src/**/*.rs' (total {file_count} files):\n");
        for directory in 0..directory_count {
            for file in 0..files_per_directory {
                output.push_str(&format!(
                    "- src/dir_{directory:02}/module_{file:02}_filename.rs\n"
                ));
            }
        }
        output
    }

    #[test]
    fn error_and_ambiguous_tool_results_are_never_compacted() {
        let line = "2026-12-10T00:00:00Z worker[42]: failed request with useful diagnostics\n";
        let output = line.repeat(80);
        for (field, marker) in [
            ("is_error", json!(true)),
            ("status", json!("error")),
            ("is_error", json!("false")),
            ("status", json!("unknown")),
        ] {
            let mut body = log_request("journalctl -u d-router", output.clone());
            body["messages"][1][field] = marker;

            let stats = compact_tool_results(&mut body, true);

            assert_eq!(body["messages"][1]["content"], output);
            assert_eq!(stats, ToolCompactionStats::default());
        }

        let mut successful = log_request("journalctl -u d-router", output.clone());
        successful["messages"][1]["is_error"] = json!(false);
        successful["messages"][1]["status"] = json!("success");
        let stats = compact_tool_results(&mut successful, true);
        assert_eq!(stats.compacted_results, 1);
        assert!(successful["messages"][1]["content"].as_str().unwrap().len() < output.len());
    }

    #[test]
    fn duplicate_log_filter_is_opt_in_scoped_and_counts_removed_lines() {
        let line = "2026-12-10T00:00:00Z worker[42]: retrying transaction id=abc\n";
        let output = line.repeat(80);
        assert!(output.len() >= MIN_TOOL_RESULT_BYTES_FOR_COMPACTION);

        for command in [
            "journalctl -u d-router",
            "docker logs api",
            "podman logs api",
            "docker-compose logs api",
            "kubectl logs pod/api",
        ] {
            assert!(matches!(
                classify_command(command),
                Some(CommandAwareFilter::DedupLog)
            ));
        }
        for command in [
            "tail -n 100 app.log",
            "docker ps",
            "journalctl -u d-router && echo done",
        ] {
            assert!(classify_command(command).is_none());
        }

        let mut disabled = log_request("journalctl -u d-router", output.clone());
        let stats = compact_tool_results(&mut disabled, false);
        assert_eq!(stats, ToolCompactionStats::default());
        assert_eq!(disabled["messages"][1]["content"], output);

        let mut enabled = log_request("journalctl -u d-router", output.clone());
        let stats = compact_tool_results(&mut enabled, true);
        let compacted = enabled["messages"][1]["content"].as_str().unwrap();
        assert_eq!(compacted, format!("{line}  ... (79 duplicate lines)\n"));
        assert_eq!(stats.compacted_results, 1);
        assert_eq!(stats.input_bytes, output.len());
        assert_eq!(stats.output_bytes, compacted.len());

        let mut unrelated = log_request("cat app.log", output.clone());
        let stats = compact_tool_results(&mut unrelated, true);
        assert_eq!(stats, ToolCompactionStats::default());
        assert_eq!(unrelated["messages"][1]["content"], output);
    }

    #[test]
    fn numbered_read_keeps_head_and_tail_only_for_explicit_all_line_numbered_command() {
        let output = format!("{}\n", numbered_read_output(300));
        assert!(output.len() >= MIN_TOOL_RESULT_BYTES_FOR_COMPACTION);
        let original_len = output.len();
        let mut body = numbered_read_request("nl -ba src/main.rs", output);

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(compacted.starts_with("     1\tline_001\n"));
        assert!(
            compacted.contains("   120\tline_120\n... +120 lines truncated (file continues)\n")
        );
        assert!(!compacted.contains("   121\tline_121"));
        assert!(compacted.contains("   241\tline_241"));
        assert!(compacted.ends_with("   300\tline_300\n"));
        assert!(compacted.len() < original_len);
        assert_eq!(stats.compacted_results, 1);
        assert_eq!(stats.input_bytes, original_len);
        assert_eq!(stats.output_bytes, compacted.len());
    }

    #[test]
    fn numbered_read_rejects_ambiguous_commands_malformed_lines_and_unbounded_input() {
        assert!(matches!(
            classify_command("nl -ba src/main.rs"),
            Some(CommandAwareFilter::NumberedRead)
        ));
        assert!(matches!(
            classify_command("nl --body-numbering=a src/main.rs"),
            Some(CommandAwareFilter::NumberedRead)
        ));
        for command in [
            "nl src/main.rs",
            "nl -b a src/main.rs",
            "nl -ba file | head -n 20",
        ] {
            assert!(classify_command(command).is_none());
        }

        let valid = numbered_read_output(300);
        let gap = valid.replace("   200\tline_200", "   201\tline_200");
        assert!(compact_numbered_read_output(&gap).is_none());

        let mixed = valid.replacen("   200\tline_200", "unrecognized line", 1);
        assert!(compact_numbered_read_output(&mixed).is_none());
        assert!(compact_numbered_read_output(&valid.replace('\n', "\r\n")).is_none());
        assert!(compact_numbered_read_output(&numbered_read_output(249)).is_none());
        assert!(compact_numbered_read_output(&"x".repeat(MAX_NUMBERED_READ_BYTES + 1)).is_none());

        let mut disabled = numbered_read_request("nl -ba src/main.rs", valid.clone());
        let stats = compact_tool_results(&mut disabled, false);
        assert_eq!(disabled["messages"][1]["content"], valid);
        assert_eq!(stats, ToolCompactionStats::default());
    }

    #[test]
    fn numbered_read_is_not_lossily_autodetected_without_explicit_command_metadata() {
        let output = numbered_read_output(300);
        let mut body = tool_result_request(output.clone());

        let stats = compact_tool_results(&mut body, true);

        assert_eq!(body["messages"][0]["content"], output);
        assert_eq!(stats, ToolCompactionStats::default());
    }

    #[test]
    fn duplicate_log_filter_preserves_blank_runs_and_uniform_line_endings() {
        let same = "same".repeat(40);
        let next = "next".repeat(40);
        let text = format!("{same}\n{same}\n  \n\n{next}\n{next}");
        assert_eq!(
            compact_duplicate_log_lines(&text).as_deref(),
            Some(
                format!("{same}\n  ... (1 duplicate lines)\n  \n{next}\n  ... (1 duplicate lines)")
                    .as_str()
            )
        );

        let crlf = format!("{same}\r\n{same}\r\n{same}\r\n");
        assert_eq!(
            compact_duplicate_log_lines(&crlf).as_deref(),
            Some(format!("{same}\r\n  ... (2 duplicate lines)\r\n").as_str())
        );
        assert!(compact_duplicate_log_lines("same\r\nsame\n").is_none());
        assert!(compact_duplicate_log_lines("first\nsecond\n").is_none());
        let too_large = "x".repeat(MAX_DEDUP_LOG_BYTES + 1);
        assert!(compact_duplicate_log_lines(&too_large).is_none());
    }

    #[test]
    fn summarizes_only_passed_cargo_test_lines_and_preserves_summary() {
        let mut output = String::from("running 60 tests\n");
        for index in 0..60 {
            output.push_str(&format!("test module::case_{index:02} ... ok\n"));
        }
        output.push_str("\ntest result: ok. 60 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s\n");
        output.push_str("exit code: 0\n");
        let original_len = output.len();
        let mut body = cargo_test_request(output);

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(!compacted.contains("module::case_00"));
        assert!(compacted.contains("test result: ok. 60 passed"));
        assert!(compacted.contains("exit code: 0"));
        assert!(compacted.len() < original_len);
        assert_eq!(stats.compacted_results, 1);
        assert_eq!(stats.input_bytes, original_len);
        assert_eq!(stats.output_bytes, compacted.len());
    }

    #[test]
    fn cargo_build_groups_only_consecutive_progress_and_preserves_diagnostics() {
        let mut output = String::new();
        for index in 0..60 {
            output.push_str(&format!(
                "   Compiling crate_{index:03} v1.2.3 (/workspace/crates/{index})\n"
            ));
        }
        let diagnostics = "warning: unused variable: `x`\n --> src/lib.rs:1:5\n  |\n 1 | let x = 1;\n  |     ^ help: if this is intentional, prefix it with an underscore: `_x`\nerror: build script failed\nunknown cargo output stays visible\n";
        output.push_str(diagnostics);
        assert!(output.len() >= MIN_TOOL_RESULT_BYTES_FOR_COMPACTION);
        let original_len = output.len();
        let mut body = cargo_build_request("cargo build --release", output);

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(compacted.starts_with("Compiled 60 packages\n"));
        assert_eq!(
            compacted.strip_prefix("Compiled 60 packages\n"),
            Some(diagnostics)
        );
        assert!(compacted.len() < original_len);
        assert_eq!(stats.compacted_results, 1);
        assert_eq!(stats.input_bytes, original_len);
        assert_eq!(stats.output_bytes, compacted.len());
    }

    #[test]
    fn cargo_build_keeps_single_progress_lines_and_summarizes_later_runs_only() {
        let mut output = String::from("Compiling single v0.1.0\nseparator stays\n");
        output.push_str("Downloading first v1.0.0\nDownloaded second v2.0.0\n");
        output.push_str(&"Compiling later v0.2.0\n".repeat(80));
        output.push_str(&"Checking crate v0.3.0\n".repeat(50));
        output.push_str("Finished dev profile [unoptimized + debuginfo] target(s) in 1.0s\n");
        let mut body = cargo_build_request("cargo check --workspace", output);

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(compacted.starts_with("Compiling single v0.1.0\nseparator stays\n"));
        assert!(compacted.contains("Downloaded 2 packages\n"));
        assert!(compacted.contains("Compiled 80 packages\n"));
        assert!(compacted.contains("Checked 50 packages\n"));
        assert!(
            compacted
                .ends_with("Finished dev profile [unoptimized + debuginfo] target(s) in 1.0s\n")
        );
        assert_eq!(stats.compacted_results, 1);
    }

    #[test]
    fn cargo_build_filter_is_opt_in_and_rejects_unsafe_or_structured_commands() {
        assert!(matches!(
            classify_command("cargo build --release"),
            Some(CommandAwareFilter::CargoBuild)
        ));
        assert!(matches!(
            classify_command("cargo check --workspace"),
            Some(CommandAwareFilter::CargoBuild)
        ));
        assert!(classify_command("cargo test").is_some());
        assert!(classify_command("cargo build --message-format=json").is_none());
        assert!(classify_command("cargo build --message-format json").is_none());
        assert!(classify_command("cargo build && echo done").is_none());

        let output = "   Compiling package v1.0.0\n".repeat(80);
        let mut body = cargo_build_request("cargo build", output.clone());
        let stats = compact_tool_results(&mut body, false);
        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);

        let mut body = cargo_build_request("cargo build --message-format=json", output.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn cargo_build_filter_leaves_crlf_and_unrecognized_lines_raw() {
        let output = "   Compiling package v1.0.0\r\n".repeat(80);
        assert!(compact_build_output(&output).is_none());

        let mut malformed = String::from("Compilingx not-a-progress-line\n");
        malformed.push_str(&"unknown diagnostic output remains\n".repeat(60));
        assert!(compact_build_output(&malformed).is_none());

        let single = String::from("Compiling one v1.0.0\n");
        assert!(compact_build_output(&single).is_none());
    }

    #[test]
    fn leaves_failed_test_output_completely_unchanged() {
        let output = format!(
            "running 80 tests\n{}test module::broken ... FAILED\n\nfailures:\nassertion failed\ntest result: FAILED. 79 passed; 1 failed\nexit code: 101\n",
            "test module::passed ... ok\n".repeat(80)
        );
        let mut body = cargo_test_request(output.clone());

        let stats = compact_tool_results(&mut body, true);

        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn does_not_filter_unmatched_tool_calls_or_unknown_commands() {
        let output = format!(
            "{}\ntest result: ok. 60 passed; 0 failed\n",
            "test module::case ... ok\n".repeat(60)
        );
        let mut body = cargo_test_request(output.clone());
        body["messages"][0]["tool_calls"][0]["function"]["name"] = json!("read_file");
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);

        body = cargo_test_request(output.clone());
        body["messages"][0]["tool_calls"][0]["function"]["arguments"] =
            json!("{\"command\":\"git status\"}");
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn rejects_shell_chains_and_falls_back_to_raw_output() {
        assert!(!is_plain_cargo_test_command("cargo test && echo done"));
        assert!(!is_plain_cargo_test_command("cargo test | tee result.txt"));
        let output = format!(
            "{}\ntest result: ok. 60 passed; 0 failed\n",
            "test module::case ... ok\n".repeat(60)
        );
        let mut body = cargo_test_request(output.clone());
        body["messages"][0]["tool_calls"][0]["function"]["arguments"] =
            json!("{\"command\":\"cargo test && echo done\"}");

        let stats = compact_tool_results(&mut body, true);

        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn pytest_keeps_failure_section_and_drops_only_the_preceding_progress() {
        let mut output = String::from("collected 80 items\n");
        for index in 0..80 {
            output.push_str(&format!(
                "tests/test_suite.py::test_successful_case_{index:03} PASSED\n"
            ));
        }
        let failure_start = output.len();
        output.push_str("============================= FAILURES ==============================\n");
        output.push_str("_____________________ test_broken _____________________\n");
        output.push_str("E   AssertionError: complete diagnostic follows\n");
        output.push_str(&"E   detailed response must stay visible\n".repeat(30));
        output.push_str(
            "=========================== short test summary info ============================\n",
        );
        output.push_str("FAILED tests/test_suite.py::test_broken - AssertionError\nexit code: 1\n");
        assert!(output.len() >= MIN_TOOL_RESULT_BYTES_FOR_COMPACTION);
        let expected = output[failure_start..].trim_end_matches('\n').to_owned();
        let mut body = pytest_request(output);

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert_eq!(compacted, expected);
        assert!(compacted.contains("FAILURES"));
        assert!(compacted.contains("complete diagnostic follows"));
        assert!(compacted.contains("exit code: 1"));
        assert_eq!(stats.compacted_results, 1);
        assert_eq!(stats.output_bytes, compacted.len());
    }

    #[test]
    fn pytest_recognizes_error_headers_and_strips_ansi_csi_sequences() {
        for section in ["FAILURES", "ERRORS"] {
            let mut output = "test_passed PASSED\n".repeat(80);
            output.push_str(&format!(
                "\u{1b}[31m============================= {section} ==============================\u{1b}[0m\n"
            ));
            output.push_str("\u{1b}[31mE   full diagnostic remains\u{1b}[0m\n");
            let mut body = pytest_request(output);

            let stats = compact_tool_results(&mut body, true);
            let compacted = body["messages"][1]["content"].as_str().unwrap();

            assert!(!compacted.contains('\u{1b}'));
            assert!(compacted.contains(&format!("{section} ===")));
            assert!(compacted.contains("E   full diagnostic remains"));
            assert!(!compacted.contains("test_passed PASSED"));
            assert_eq!(stats.compacted_results, 1);
        }
    }

    #[test]
    fn pytest_without_a_recognized_failure_header_remains_raw() {
        let output = format!(
            "{}pytest completed successfully\n",
            "tests/test_suite.py::test_passed PASSED\n".repeat(80)
        );
        assert!(output.len() >= MIN_TOOL_RESULT_BYTES_FOR_COMPACTION);
        let mut body = pytest_request(output.clone());

        let stats = compact_tool_results(&mut body, true);

        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
        assert!(matches!(
            classify_command("pytest -q"),
            Some(CommandAwareFilter::Pytest)
        ));
        assert!(classify_command("pytest -q && echo done").is_none());
    }

    #[test]
    fn go_test_json_summarizes_passes_and_keeps_entire_failed_test_output() {
        let mut output = String::from("go: downloading example.com/lib v1.0.0\n\u{feff}");
        append_go_event(
            &mut output,
            json!({"Action":"start","Package":"example.com/project"}),
        );
        for index in 0..80 {
            let test_name = format!("TestPass{index}");
            append_go_event(
                &mut output,
                json!({"Action":"run","Package":"example.com/project","Test":test_name}),
            );
            if index == 0 {
                append_go_event(
                    &mut output,
                    json!({"Action":"output","Package":"example.com/project","Test":"TestPass0","Output":"successful test noise\n"}),
                );
            }
            append_go_event(
                &mut output,
                json!({"Action":"pass","Package":"example.com/project","Test":test_name,"Elapsed":0.001}),
            );
        }
        let failure_details = format!(
            "--- FAIL: TestBroken (0.00s)\n    test.go:12: expected complete output\n{}",
            "    stack frame must remain byte-for-byte  \n".repeat(30)
        );
        append_go_event(
            &mut output,
            json!({"Action":"output","Package":"example.com/project","Test":"TestBroken","Output":failure_details}),
        );
        append_go_event(
            &mut output,
            json!({"Action":"fail","Package":"example.com/project","Test":"TestBroken","Elapsed":0.02}),
        );
        append_go_event(
            &mut output,
            json!({"Action":"skip","Package":"example.com/project","Test":"TestSkipped","Elapsed":0.0}),
        );
        assert!(output.len() >= MIN_TOOL_RESULT_BYTES_FOR_COMPACTION);
        let mut body = go_test_request("go test -json ./...", output.clone());

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(compacted.starts_with("go: downloading example.com/lib v1.0.0"));
        assert!(compacted.contains("Go test: 80 passed, 1 failed, 1 skipped in 1 packages"));
        assert!(compacted.contains("[FAIL] TestBroken"));
        assert!(compacted.contains(&failure_details));
        assert!(!compacted.contains("successful test noise"));
        assert_eq!(stats.compacted_results, 1);
        assert_eq!(stats.input_bytes, output.len());
        assert_eq!(stats.output_bytes, compacted.len());
    }

    #[test]
    fn go_test_json_keeps_build_and_package_failure_diagnostics() {
        let mut output = String::new();
        for index in 0..80 {
            append_go_event(
                &mut output,
                json!({"Action":"pass","Package":"example.com/healthy","Test":format!("Test{index}"),"Elapsed":0.001}),
            );
        }
        let build_details = "# example.com/broken-build\n./broken.go:9: undefined: MissingSymbol\n";
        append_go_event(
            &mut output,
            json!({"Action":"build-output","ImportPath":"example.com/broken-build","Output":build_details}),
        );
        append_go_event(
            &mut output,
            json!({"Action":"fail","Package":"example.com/broken-build","FailedBuild":"example.com/broken-build","Elapsed":0.0}),
        );
        let package_details = "panic: TestMain failed\ncomplete package diagnostic\n";
        append_go_event(
            &mut output,
            json!({"Action":"output","Package":"example.com/broken-package","Output":package_details}),
        );
        append_go_event(
            &mut output,
            json!({"Action":"fail","Package":"example.com/broken-package","Elapsed":0.01}),
        );
        let mut body = go_test_request("go test -json ./...", output);

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(compacted.contains("Go test: 80 passed, 2 failed in 3 packages"));
        assert!(compacted.contains("broken-build [build failed]"));
        assert!(compacted.contains(build_details));
        assert!(compacted.contains("broken-package [FAIL]"));
        assert!(compacted.contains(package_details));
        assert_eq!(stats.compacted_results, 1);
    }

    #[test]
    fn go_test_json_unknown_or_malformed_events_and_unsafe_commands_stay_raw() {
        let raw = format!(
            "{{\"Action\":\"start\",\"Package\":\"example.com/project\"}}\n{{\"Action\":\"future-event\",\"Package\":\"example.com/project\"}}\n{}",
            "unrecognized output must remain\n".repeat(80)
        );
        assert!(raw.len() >= MIN_TOOL_RESULT_BYTES_FOR_COMPACTION);
        let mut body = go_test_request("go test -json", raw.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], raw);
        assert_eq!(stats.compacted_results, 0);

        let mut body = go_test_request("go test -json", raw.clone());
        let stats = compact_tool_results(&mut body, false);
        assert_eq!(body["messages"][1]["content"], raw);
        assert_eq!(stats.compacted_results, 0);

        assert!(matches!(
            classify_command("go test -json ./..."),
            Some(CommandAwareFilter::GoTestJson)
        ));
        assert!(classify_command("go test").is_none());
        assert!(classify_command("go test -args -json").is_none());
        assert!(classify_command("go test -json && echo done").is_none());
    }

    #[test]
    fn git_status_removes_only_recognized_hints_and_preserves_file_state() {
        let mut output = String::from(
            "On branch main\nYour branch is up to date with 'origin/main'.\n\nChanges not staged for commit:\n  (use \"git add <file>...\" to update what will be committed)\n  (use \"git restore <file>...\" to discard changes in working directory)\n",
        );
        for index in 0..80 {
            output.push_str(&format!("\tmodified:   src/file_{index:03}.rs\n"));
        }
        output.push_str("\nUntracked files:\n  (use \"git add <file>...\" to include in what will be committed)\n");
        for index in 0..20 {
            output.push_str(&format!("\tnew file:   notes/file_{index:03}.txt\n"));
        }
        let original_len = output.len();
        let mut body = git_request("git status", output);

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(compacted.contains("On branch main"));
        assert!(compacted.contains("Changes not staged for commit:"));
        assert!(compacted.contains("modified:   src/file_000.rs"));
        assert!(compacted.contains("new file:   notes/file_019.txt"));
        assert!(!compacted.contains("(use \"git "));
        assert!(compacted.len() < original_len);
        assert_eq!(stats.compacted_results, 1);
    }

    #[test]
    fn git_status_failures_and_unrecognized_commands_remain_raw() {
        let output = format!("fatal: not a git repository\n{}", "context ".repeat(200));
        let mut body = git_request("git status", output.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);

        let output = format!("{}\n", "## main...origin/main\t M src/lib.rs".repeat(40));
        let mut body = git_request("git status --short", output.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn git_log_removes_only_default_display_indentation() {
        let mut output = String::new();
        for index in 1..=24 {
            output.push_str(&format!(
                "commit {index:040x}\nAuthor: Developer <dev@example.test>\nDate:   Tue Dec 1 12:00:00 2026 +0000\n\n    Subject {index}\n    Detailed body for commit {index}.\n\n"
            ));
        }
        let original_len = output.len();
        let mut body = git_request("git log", output);

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(compacted.contains(&format!("commit {:040x}", 1)));
        assert!(compacted.contains("Author: Developer <dev@example.test>"));
        assert!(compacted.contains("Date:   Tue Dec 1 12:00:00 2026 +0000"));
        assert!(compacted.contains("Subject 1\nDetailed body for commit 1."));
        assert!(!compacted.contains("    Subject 1"));
        assert!(compacted.len() < original_len);
        assert_eq!(stats.compacted_results, 1);
    }

    #[test]
    fn git_log_unknown_formats_and_commands_remain_raw() {
        let output = format!("fatal: bad revision\n{}", "not a commit ".repeat(100));
        let mut body = git_request("git log", output.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);

        let output = format!(
            "{}\n",
            (0..100)
                .map(|n| format!("{n:07x} message"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let mut body = git_request("git log --oneline", output.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn git_diff_omits_only_validated_context_and_preserves_patch_lines_and_headers() {
        let mut output = String::from(
            "diff --git a/src/lib.rs b/src/lib.rs\nindex 0123456789abcdef..abcdef0123456789 100644\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,61 +1,61 @@ fn example()\n",
        );
        for _ in 0..30 {
            output.push_str(" unchanged context line that should be omitted from the output\n");
        }
        output.push_str("-old_value();\n+new_value();\n");
        for _ in 0..30 {
            output.push_str(" unchanged context line that should be omitted from the output\n");
        }
        let original_len = output.len();
        let mut body = git_request("git diff", output);

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(compacted.contains("diff --git a/src/lib.rs b/src/lib.rs\n"));
        assert!(compacted.contains("index 0123456789abcdef..abcdef0123456789 100644\n"));
        assert!(compacted.contains("--- a/src/lib.rs\n+++ b/src/lib.rs\n"));
        assert!(compacted.contains("@@ -1,61 +1,61 @@ fn example()\n"));
        assert!(compacted.contains("-old_value();\n+new_value();\n"));
        assert_eq!(
            compacted
                .matches(" ... 30 unchanged context lines omitted ...\n")
                .count(),
            2
        );
        assert!(!compacted.contains(" unchanged context line that should be omitted"));
        assert!(compacted.len() < original_len);
        assert_eq!(stats.compacted_results, 1);
    }

    #[test]
    fn git_diff_unknown_or_malformed_output_remains_exactly_raw() {
        let output = format!(
            "diff --git a/src/lib.rs b/src/lib.rs\nindex 0123456789abcdef..abcdef0123456789 100644\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n context\n-old\n+new\n\n\n{}",
            "unrecognized trailing output ".repeat(80)
        );
        let mut body = git_request("git diff", output.clone());

        let stats = compact_tool_results(&mut body, true);

        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn lossy_git_diff_shape_stays_raw_without_command_metadata() {
        let mut output = String::from(
            "diff --git a/src/lib.rs b/src/lib.rs\nindex 0123456789abcdef..abcdef0123456789 100644\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,41 +1,41 @@\n",
        );
        for _ in 0..20 {
            output.push_str(" context line to compact\n");
        }
        output.push_str("-old\n+new\n");
        for _ in 0..20 {
            output.push_str(" context line to compact\n");
        }
        assert!(output.len() >= MIN_TOOL_RESULT_BYTES_FOR_COMPACTION);

        let mut disabled = tool_result_request(output.clone());
        let stats = compact_tool_results(&mut disabled, false);
        assert_eq!(disabled["messages"][0]["content"], output);
        assert_eq!(stats.compacted_results, 0);

        let mut missing_metadata = tool_result_request(output.clone());
        let stats = compact_tool_results(&mut missing_metadata, true);
        assert_eq!(missing_metadata["messages"][0]["content"], output);
        assert_eq!(stats, ToolCompactionStats::default());

        let mut explicit_supported = git_request("git diff", output.clone());
        let stats = compact_tool_results(&mut explicit_supported, true);
        let compacted = explicit_supported["messages"][1]["content"]
            .as_str()
            .unwrap();
        assert!(compacted.contains("unchanged context lines omitted"));
        assert!(compacted.len() < output.len());
        assert_eq!(stats.compacted_results, 1);

        let mut explicit_unsupported = git_request("git diff --stat", output.clone());
        let stats = compact_tool_results(&mut explicit_unsupported, true);
        assert_eq!(explicit_unsupported["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn autodetector_recognizes_only_the_documented_output_signatures() {
        assert!(matches!(
            auto_detect_output_filter("commit abcdef0123456789\n"),
            Some(CommandAwareFilter::GitLog)
        ));
        assert!(matches!(
            auto_detect_output_filter("diff --git a/file b/file\n"),
            Some(CommandAwareFilter::GitDiff)
        ));
        assert!(matches!(
            auto_detect_output_filter("On branch main\nChanges not staged for commit:\n"),
            Some(CommandAwareFilter::GitStatus)
        ));
        assert!(matches!(
            auto_detect_output_filter(
                "============================= test session starts ==============================\n"
            ),
            Some(CommandAwareFilter::Pytest)
        ));
        assert!(matches!(
            auto_detect_output_filter("running 1 test\ntest example ... ok\n"),
            Some(CommandAwareFilter::CargoTest)
        ));
        assert!(matches!(
            auto_detect_output_filter("Compiling package v0.1.0\nChecking package v0.1.0\n"),
            Some(CommandAwareFilter::CargoBuild)
        ));
        assert!(matches!(
            auto_detect_output_filter(
                "{\"Action\":\"run\",\"Package\":\"example\",\"Test\":\"TestOne\"}\n"
            ),
            Some(CommandAwareFilter::GoTestJson)
        ));
        assert!(matches!(
            auto_detect_output_filter("src/a.rs:1:match\nsrc/a.rs:2:match\n"),
            Some(CommandAwareFilter::Grep)
        ));
        assert!(matches!(
            auto_detect_output_filter("root\n├── child\n"),
            Some(CommandAwareFilter::Tree)
        ));
        assert!(matches!(
            auto_detect_output_filter(
                "total 1\n-rw-r--r-- 1 ubuntu ubuntu 20 Dec 10 2026 file.txt\n"
            ),
            Some(CommandAwareFilter::Ls)
        ));
        assert!(matches!(
            auto_detect_output_filter(
                "Result of search in 'src/**/*.rs' (total 3 files):\n- src/a.rs\n"
            ),
            Some(CommandAwareFilter::SearchList)
        ));
        assert!(auto_detect_output_filter("src/a.rs\nsrc/b.rs\nsrc/c.rs\n").is_none());
        assert!(auto_detect_output_filter("repeated log line\n".repeat(20).as_str()).is_none());
    }

    #[test]
    fn lossy_git_log_and_grep_shapes_stay_raw_but_explicit_commands_compact() {
        let git_log = format!(
            "commit abcdef0123456789abcdef0123456789abcdef01\nAuthor: Example <dev@example.com>\nDate: Tue Dec 10 00:00:00 2026 +0000\n\n{}",
            "    a long commit message line retained for explicit filtering\n".repeat(80)
        );
        assert!(matches!(
            auto_detect_output_filter(&git_log),
            Some(CommandAwareFilter::GitLog)
        ));
        assert!(
            compact_git_log_message_indentation(&git_log)
                .is_some_and(|filtered| filtered.len() < git_log.len())
        );

        let mut detected = tool_result_request(git_log.clone());
        let stats = compact_tool_results(&mut detected, true);
        assert_eq!(detected["messages"][0]["content"], git_log);
        assert_eq!(stats, ToolCompactionStats::default());

        let mut explicit = git_request("git log", git_log.clone());
        let stats = compact_tool_results(&mut explicit, true);
        assert!(explicit["messages"][1]["content"].as_str().unwrap().len() < git_log.len());
        assert_eq!(stats.compacted_results, 1);

        let grep = (1..=30)
            .map(|line| format!("src/results.rs:{line}:needle {}\n", "x".repeat(90)))
            .collect::<String>();
        assert!(matches!(
            auto_detect_output_filter(&grep),
            Some(CommandAwareFilter::Grep)
        ));
        assert!(compact_grep_output(&grep).is_some_and(|filtered| filtered.len() < grep.len()));

        let mut detected = tool_result_request(grep.clone());
        let stats = compact_tool_results(&mut detected, true);
        assert_eq!(detected["messages"][0]["content"], grep);
        assert_eq!(stats, ToolCompactionStats::default());

        let mut explicit = git_request("grep -nH needle src", grep.clone());
        let stats = compact_tool_results(&mut explicit, true);
        assert!(explicit["messages"][1]["content"].as_str().unwrap().len() < grep.len());
        assert_eq!(stats.compacted_results, 1);
    }

    #[test]
    fn cursor_search_list_compacts_only_complete_valid_lists_and_respects_bounds() {
        let output = cursor_search_list_output(22, 11);
        assert!(output.len() >= MIN_TOOL_RESULT_BYTES_FOR_COMPACTION);
        let mut disabled = cursor_search_list_request(output.clone());
        let stats = compact_tool_results(&mut disabled, false);
        assert_eq!(disabled["messages"][1]["content"], output);
        assert_eq!(stats, ToolCompactionStats::default());

        let mut enabled = cursor_search_list_request(output.clone());
        let stats = compact_tool_results(&mut enabled, true);
        let compacted = enabled["messages"][1]["content"].as_str().unwrap();
        assert!(compacted.starts_with(
            "Result of search in 'src/**/*.rs' (total 242 files):\n242 files in 22 dirs:\n\n"
        ));
        assert!(compacted.contains("src/dir_00/ (11):\n"));
        assert!(compacted.contains("  +1\n"));
        assert!(compacted.ends_with("+2 more dirs"));
        assert!(!compacted.contains("src/dir_21/"));
        assert!(compacted.len() < output.len());
        assert_eq!(stats.compacted_results, 1);
        assert_eq!(stats.input_bytes, output.len());
        assert_eq!(stats.output_bytes, compacted.len());

        let malformed = output.replacen("- src/dir_00/module_00_filename.rs\n", "noise\n", 1);
        assert!(compact_search_list_output(&malformed).is_none());
        assert!(
            compact_search_list_output(&output.replace("total 242 files", "total 241 files"))
                .is_none()
        );
        assert!(compact_search_list_output(&output.replace('\n', "\r\n")).is_none());
        assert!(
            compact_search_list_output(&"x".repeat(MAX_SEARCH_LIST_OUTPUT_BYTES + 1)).is_none()
        );

        let mut malformed_body = cursor_search_list_request(malformed.clone());
        let stats = compact_tool_results(&mut malformed_body, true);
        assert_eq!(malformed_body["messages"][1]["content"], malformed);
        assert_eq!(stats, ToolCompactionStats::default());
    }

    #[test]
    fn autodetection_is_bounded_and_preserves_unknown_or_malformed_results() {
        let unknown = "ordinary unclassified tool output\n".repeat(80);
        let mut unknown_body = tool_result_request(unknown.clone());
        let stats = compact_tool_results(&mut unknown_body, true);
        assert_eq!(unknown_body["messages"][0]["content"], unknown);
        assert_eq!(stats.compacted_results, 0);

        let malformed = format!(
            "diff --git a/src/lib.rs b/src/lib.rs\n\n\n{}",
            "unrecognized trailing output ".repeat(80)
        );
        let mut malformed_body = tool_result_request(malformed.clone());
        let stats = compact_tool_results(&mut malformed_body, true);
        assert_eq!(malformed_body["messages"][0]["content"], malformed);
        assert_eq!(stats.compacted_results, 0);

        let after_prefix = format!("{}diff --git a/file b/file\n", "x".repeat(1024));
        assert!(auto_detect_output_filter(&after_prefix).is_none());
        assert!(auto_detect_output_filter(&"x".repeat(MAX_AUTO_DETECT_OUTPUT_BYTES + 1)).is_none());
    }

    #[test]
    fn git_diff_requires_exact_command_and_command_aware_opt_in() {
        assert!(matches!(
            classify_command("git diff"),
            Some(CommandAwareFilter::GitDiff)
        ));
        assert!(classify_command("git diff --stat").is_none());

        let mut output = String::from(
            "diff --git a/src/lib.rs b/src/lib.rs\nindex 0123456789abcdef..abcdef0123456789 100644\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,41 +1,41 @@\n",
        );
        for _ in 0..20 {
            output.push_str(" context line to compact\n");
        }
        output.push_str("-old\n+new\n");
        for _ in 0..20 {
            output.push_str(" context line to compact\n");
        }
        let mut body = git_request("git diff", output.clone());

        let stats = compact_tool_results(&mut body, false);

        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn git_filters_require_exact_commands_and_opt_in() {
        assert!(matches!(
            classify_command("git status"),
            Some(CommandAwareFilter::GitStatus)
        ));
        assert!(matches!(
            classify_command("git log"),
            Some(CommandAwareFilter::GitLog)
        ));
        assert!(classify_command("git status && cat .env").is_none());
        assert!(classify_command("git log --format=oneline").is_none());

        let output = format!(
            "On branch main\nChanges not staged for commit:\n  (use \"git restore <file>...\" to discard changes in working directory)\n{}",
            "\tmodified:   src/long_file_name.rs\n".repeat(80)
        );
        let mut body = git_request("git status", output.clone());
        let stats = compact_tool_results(&mut body, false);
        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn grep_groups_numbered_matches_and_limits_each_file_to_ten() {
        assert!(matches!(
            classify_command("grep -rnH needle src"),
            Some(CommandAwareFilter::Grep)
        ));
        assert!(matches!(
            classify_command("grep --line-number --with-filename needle src"),
            Some(CommandAwareFilter::Grep)
        ));
        assert!(classify_command("grep -n needle src").is_none());
        assert!(classify_command("grep -H needle src").is_none());
        assert!(classify_command("grep -nHh needle src").is_none());
        assert!(classify_command("grep needle src").is_none());
        assert!(classify_command("grep -n needle src | head").is_none());

        let mut output = String::new();
        for line in 1..=24 {
            output.push_str(&format!(
                "src/results.rs:{line}:needle {}\n",
                "x".repeat(90)
            ));
        }
        for line in 1..=12 {
            output.push_str(&format!("src/other.rs:{line}:needle {}\n", "x".repeat(90)));
        }
        let mut body = git_request("grep -nH needle src/results.rs", output.clone());

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(compacted.starts_with("src/results.rs (24 matches):\n"));
        assert!(compacted.contains("  1:needle "));
        assert!(compacted.contains("  10:needle "));
        assert!(!compacted.contains("  11:needle "));
        assert!(compacted.contains("  ... 14 more matches omitted ...\n"));
        assert!(compacted.contains("src/other.rs (12 matches):\n"));
        assert!(compacted.contains("  ... 2 more matches omitted ...\n"));
        assert!(compacted.len() < output.len());
        assert_eq!(stats.compacted_results, 1);

        let mut body = git_request("grep -nH needle src/results.rs", output.clone());
        let stats = compact_tool_results(&mut body, false);
        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn grep_malformed_or_mixed_error_output_remains_raw() {
        let output = format!(
            "{}grep: missing.txt: No such file or directory\n\n\n",
            (1..=30)
                .map(|line| format!("src/results.rs:{line}:{}\n", "x".repeat(60)))
                .collect::<String>()
        );
        let mut body = git_request("grep -nH needle src/results.rs", output.clone());

        let stats = compact_tool_results(&mut body, true);

        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);

        let colon_path_output = (1..=30)
            .map(|line| format!("src/file:12:{line}:{}\n", "x".repeat(60)))
            .collect::<String>();
        let mut body = git_request("grep -nH needle src", colon_path_output.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], colon_path_output);
        assert_eq!(stats.compacted_results, 0);

        let mut unterminated_output = (1..=30)
            .map(|line| format!("src/results.rs:{line}:{}\n", "x".repeat(60)))
            .collect::<String>();
        unterminated_output.pop();
        let mut body = git_request("grep -nH needle src", unterminated_output.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], unterminated_output);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn find_groups_paths_and_caps_files_per_directory_and_total_directories() {
        assert!(matches!(
            classify_command("find . -type f"),
            Some(CommandAwareFilter::Find)
        ));
        assert!(classify_command("find . -type f | head").is_none());

        let mut output = String::new();
        for index in 0..12 {
            output.push_str(&format!(
                "src/results/{}-{index:02}.rs\n",
                "long-name".repeat(8)
            ));
        }
        output.push_str(&format!("src/other/{}.rs\n", "helper".repeat(14)));
        for directory in 0..21 {
            output.push_str(&format!(
                "tree/dir_{directory:02}/{}.rs\n",
                "long-name".repeat(8)
            ));
        }
        assert!(output.len() >= MIN_TOOL_RESULT_BYTES_FOR_COMPACTION);
        let mut body = git_request("find . -type f", output.clone());

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(compacted.starts_with("34 files in 23 dirs:\n\n"));
        assert!(compacted.contains("src/results/  (12)\n"));
        assert!(compacted.contains("  +2\n"));
        assert!(compacted.contains(&format!("{}-09.rs", "long-name".repeat(8))));
        assert!(!compacted.contains(&format!("{}-10.rs", "long-name".repeat(8))));
        assert!(compacted.contains("tree/dir_17/  (1)\n"));
        assert!(!compacted.contains("tree/dir_18/  (1)\n"));
        assert!(compacted.ends_with("\n+3 more dirs\n"));
        assert_eq!(compacted.matches("  (").count(), MAX_FIND_DIRECTORIES);
        assert!(compacted.len() < output.len());
        assert_eq!(stats.compacted_results, 1);

        let mut body = git_request("find . -type f", output.clone());
        let stats = compact_tool_results(&mut body, false);
        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn find_supports_windows_paths_and_consistent_crlf() {
        let output = (0..16)
            .map(|index| format!("C:\\work\\src\\{}-{index:02}.rs\r\n", "long-name".repeat(8)))
            .collect::<String>();
        let mut body = git_request("find C:\\work\\src -type f", output.clone());

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(compacted.starts_with("16 files in 1 dirs:\r\n\r\n"));
        assert!(compacted.contains("C:/work/src/  (16)\r\n"));
        assert!(compacted.contains("  +6\r\n"));
        assert!(compacted.len() < output.len());
        assert_eq!(stats.compacted_results, 1);
    }

    #[test]
    fn find_error_malformed_or_incomplete_output_remains_exactly_raw() {
        let output = format!(
            "{}find: 'locked': Permission denied\n\n\n",
            (0..24)
                .map(|index| format!("src/dir/file-{}-{index:02}.rs\n", "long-name".repeat(8)))
                .collect::<String>()
        );
        let mut body = git_request("find . -type f", output.clone());

        let stats = compact_tool_results(&mut body, true);

        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);

        let incomplete = "src/dir/file.rs\n".repeat(100).trim_end().to_owned();
        let mut body = git_request("find . -type f", incomplete.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], incomplete);
        assert_eq!(stats.compacted_results, 0);

        let mixed_endings = format!("{}src/dir/last.rs\r\n", "src/dir/file.rs\n".repeat(80));
        let mut body = git_request("find . -type f", mixed_endings.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], mixed_endings);
        assert_eq!(stats.compacted_results, 0);

        let malformed_outputs = [
            format!("{}src/dir/file\tname.rs\n", "src/dir/file.rs\n".repeat(80)),
            format!("{}\n", "src/dir/file.rs\n".repeat(80)),
        ];
        for malformed in malformed_outputs {
            let mut body = git_request("find . -type f", malformed.clone());
            let stats = compact_tool_results(&mut body, true);
            assert_eq!(body["messages"][1]["content"], malformed);
            assert_eq!(stats.compacted_results, 0);
        }
    }

    #[test]
    fn ls_compacts_validated_long_listings_and_keeps_names_types_and_sizes() {
        assert!(matches!(
            classify_command("ls -la"),
            Some(CommandAwareFilter::Ls)
        ));
        assert!(matches!(
            classify_command("ls --all --long --color=never"),
            Some(CommandAwareFilter::Ls)
        ));
        assert!(classify_command("ls").is_none());
        assert!(classify_command("ls -la src").is_none());
        assert!(classify_command("ls -lR").is_none());
        assert!(classify_command("ls -la | head").is_none());

        let mut output = String::from("total 256\n");
        output.push_str("drwxr-xr-x 2 dika staff 4096 Dec 10 01:00 src\n");
        output.push_str("drwxr-xr-x 2 dika staff 4096 Dec 10 2026 .\n");
        output.push_str("drwxr-xr-x 2 dika staff 4096 Dec 10 2026 ..\n");
        output.push_str("-rw-r--r-- 1 dika staff 935 Dec 10 2026 Cargo.toml\n");
        output.push_str("lrwxrwxrwx 1 dika staff 7 Dec 10 01:00 latest -> release\n");
        for index in 0..32 {
            output.push_str(&format!(
                "-rw-r--r-- 1 dika staff 2048 Dec 10 2026 file_{index:02}_with spaces_{}.rs\n",
                "large".repeat(4)
            ));
        }
        assert!(output.len() >= MIN_TOOL_RESULT_BYTES_FOR_COMPACTION);

        let mut body = git_request("ls -la", output.clone());
        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();
        assert!(
            compacted.starts_with("dir src/\nfile Cargo.toml  935B\nlink latest -> release  7B\n")
        );
        assert!(compacted.contains("file file_00_with spaces_largelargelargelarge.rs  2.0K\n"));
        assert!(compacted.ends_with("Summary: 34 files, 1 dirs\n"));
        assert!(!compacted.contains("dika staff"));
        assert!(!compacted.contains("Dec 10"));
        assert!(compacted.len() < output.len());
        assert_eq!(stats.compacted_results, 1);
        assert_eq!(stats.input_bytes, output.len());

        let mut body = git_request("ls -la", output.clone());
        let stats = compact_tool_results(&mut body, false);
        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn ls_supports_crlf_and_keeps_unknown_or_malformed_output_raw() {
        let mut crlf = String::from("total 32\r\n");
        for index in 0..24 {
            crlf.push_str(&format!(
                "-rw-r--r-- 1 dika staff 1024 Dec 10 2026 long_file_name_{index:02}_{}.rs\r\n",
                "large".repeat(4)
            ));
        }
        let mut body = git_request("ls -l", crlf.clone());
        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();
        assert!(compacted.starts_with("file long_file_name_00_largelargelargelarge.rs  1.0K\r\n"));
        assert!(compacted.ends_with("Summary: 24 files, 0 dirs\r\n"));
        assert_eq!(stats.compacted_results, 1);

        let mixed_endings = format!("{}\n\n", crlf.trim_end_matches("\r\n"));
        let error = format!(
            "ls: cannot open directory: Permission denied\n{}",
            "diagnostic ".repeat(100)
        );
        let unsupported_type = format!(
            "crw-rw---- 1 root tty 5, 1 Dec 10 2026 device\n{}",
            "x".repeat(1100)
        );
        for output in [mixed_endings, error, unsupported_type] {
            let mut body = git_request("ls -la", output.clone());
            let stats = compact_tool_results(&mut body, true);
            assert_eq!(body["messages"][1]["content"], output);
            assert_eq!(stats.compacted_results, 0);
        }
    }

    #[test]
    fn tree_removes_only_recognized_summary_and_edge_blank_lines() {
        assert!(matches!(
            classify_command("tree -a src"),
            Some(CommandAwareFilter::Tree)
        ));
        assert!(classify_command("tree src && cat secret.txt").is_none());

        let mut output = String::from("\nproject\n");
        for index in 0..80 {
            output.push_str(&format!("├── module_{index:03}_{}.rs\n", "large".repeat(2)));
        }
        output.push_str("└── final.rs\n\n3 directories, 81 files\n\n");
        assert!(output.len() >= MIN_TOOL_RESULT_BYTES_FOR_COMPACTION);
        let mut body = git_request("tree -a .", output.clone());

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(compacted.starts_with("project\n"));
        assert!(compacted.contains("├── module_000_largelarge.rs\n"));
        assert!(compacted.ends_with("└── final.rs\n"));
        assert!(!compacted.contains("3 directories, 81 files"));
        assert!(compacted.len() < output.len());
        assert_eq!(stats.compacted_results, 1);

        let mut body = git_request("tree -a .", output.clone());
        let stats = compact_tool_results(&mut body, false);
        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn tree_supports_crlf_and_singular_count_labels() {
        let mut output = String::from("root\r\n");
        for index in 0..80 {
            output.push_str(&format!("└── file_{index:03}_{}.txt\r\n", "long".repeat(2)));
        }
        output.push_str("\r\n1 directory, 1 file\r\n");
        let mut body = git_request("tree .", output.clone());

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(compacted.starts_with("root\r\n"));
        assert!(compacted.ends_with("└── file_079_longlong.txt\r\n"));
        assert!(!compacted.contains("1 directory, 1 file"));
        assert_eq!(stats.compacted_results, 1);
    }

    #[test]
    fn tree_unknown_mixed_or_error_output_remains_exactly_raw() {
        let unknown = format!(
            "\nroot\n{}\n82 dirs, 100 files\n\n",
            "├── child\n".repeat(100)
        );
        let mut body = git_request("tree .", unknown.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], unknown);
        assert_eq!(stats.compacted_results, 0);

        let mixed = format!(
            "root\n{}└── last\r\n2 directories, 2 files\r\n",
            "├── child\n".repeat(80)
        );
        let mut body = git_request("tree .", mixed.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], mixed);
        assert_eq!(stats.compacted_results, 0);

        let error = format!("tree: .: Permission denied\n{}", "diagnostic ".repeat(100));
        let mut body = git_request("tree .", error.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], error);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn preserves_short_and_non_string_tool_results() {
        let mut body = json!({"messages":[
            {"role":"assistant","tool_calls":[{"id":"call-test","function":{"name":"run_command","arguments":{"command":"cargo test"}}}]},
            {"role":"tool","tool_call_id":"call-test","content":"test a ... ok\ntest result: ok. 1 passed"},
            {"role":"tool","tool_call_id":"call-other","content":[{"type":"text","text":"structured"}]}
        ]});
        let before = body.clone();
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body, before);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn generic_blank_line_cleanup_still_works_when_command_filter_is_off() {
        let long = format!("{}\n\n\nend", "x".repeat(1024));
        let mut body = json!({"messages":[{"role":"tool","content":long}]});

        let stats = compact_tool_results(&mut body, false);

        assert_eq!(
            body["messages"][0]["content"],
            format!("{}\n\nend", "x".repeat(1024))
        );
        assert_eq!(stats.compacted_results, 1);
        assert_eq!(stats.input_bytes - stats.output_bytes, 1);
    }

    #[test]
    fn known_read_tool_results_are_byte_identical_in_every_cleanup_mode() {
        let output = "line with preserved whitespace  \n\n\n".repeat(100);
        assert!(output.len() >= MIN_TOOL_RESULT_BYTES_FOR_COMPACTION);

        let mut control = tool_result_request(output.clone());
        assert_eq!(
            compact_tool_results(&mut control, false).compacted_results,
            1
        );
        assert_ne!(control["messages"][0]["content"], output);

        for tool_name in READ_TOOL_NAMES
            .iter()
            .copied()
            .chain(std::iter::once("READ_FILE"))
        {
            for command_aware in [false, true] {
                let mut body = json!({"messages":[
                    {"role":"assistant","tool_calls":[{
                        "id":"read-call",
                        "type":"function",
                        "function":{"name":tool_name,"arguments":{"path":"src/main.rs"}}
                    }]},
                    {"role":"tool","tool_call_id":"read-call","content":output}
                ]});

                let stats = compact_tool_results(&mut body, command_aware);

                assert_eq!(stats, ToolCompactionStats::default());
                assert_eq!(body["messages"][1]["content"], output);
            }
        }
    }

    #[test]
    fn generic_cleanup_preserves_crlf_and_whitespace_only_lines() {
        let original = format!("{}a\r\n\r\n\r\n  \r\nb", "x".repeat(1024));
        let expected = format!("{}a\r\n\r\n  \r\nb", "x".repeat(1024));
        let mut body = json!({"messages":[{"role":"tool","content":original}]});

        let stats = compact_tool_results(&mut body, false);

        assert_eq!(body["messages"][0]["content"], expected);
        assert_eq!(stats.input_bytes - stats.output_bytes, 2);
    }

    #[test]
    fn anthropic_tool_results_are_cleaned_after_request_translation() {
        let tool_text = format!("{}\n\n\nend", "λ".repeat(512));
        let mut body = crate::translate::anthropic_to_openai(&json!({
            "model":"test-model",
            "messages":[{"role":"user","content":[
                {"type":"tool_result","tool_use_id":"call-1","content":tool_text}
            ]}]
        }))
        .unwrap();

        let stats = compact_tool_results(&mut body, false);

        assert_eq!(body["messages"][0]["role"], "tool");
        assert_eq!(
            body["messages"][0]["content"],
            format!("{}\n\nend", "λ".repeat(512))
        );
        assert_eq!(stats.compacted_results, 1);
        assert_eq!(stats.input_bytes - stats.output_bytes, 1);
    }

    #[test]
    fn terminal_normalizer_removes_complete_ansi_and_keeps_last_redraw() {
        let text =
            "\x1b]0;terminal title\x07\x1b[32mold frame\x1b[0m\r\x1b[32mlatest frame\x1b[0m   \n";
        assert_eq!(
            normalize_terminal_output(text).as_deref(),
            Some("latest frame\n")
        );

        let plain_crlf = format!("{}\r\n", "x".repeat(1024));
        assert_eq!(normalize_terminal_output(&plain_crlf), None);
        let plain_trailing_spaces = format!("{}  ", "x".repeat(1024));
        assert_eq!(normalize_terminal_output(&plain_trailing_spaces), None);

        let incomplete_csi = format!("{}\x1b[31", "x".repeat(1024));
        assert_eq!(normalize_terminal_output(&incomplete_csi), None);
        let incomplete_osc = format!("{}\x1b]unterminated", "x".repeat(1024));
        assert_eq!(normalize_terminal_output(&incomplete_osc), None);
        let oversized = "x".repeat(MAX_AUTO_DETECT_OUTPUT_BYTES + 1);
        assert_eq!(normalize_terminal_output(&oversized), None);
    }

    #[test]
    fn terminal_normalization_requires_explicit_command_metadata_and_skips_read_tools() {
        let output = format!(
            "\x1b]0;terminal title\x07{}",
            "\x1b[32mold frame\x1b[0m\r\x1b[32mlatest frame\x1b[0m   \n".repeat(40)
        );
        let expected = "latest frame\n".repeat(40);
        assert!(output.len() >= MIN_TOOL_RESULT_BYTES_FOR_COMPACTION);

        let mut explicit_command = git_request("git status", output.clone());
        let stats = compact_tool_results(&mut explicit_command, true);
        assert_eq!(explicit_command["messages"][1]["content"], expected);
        assert_eq!(stats.input_bytes, output.len());
        assert_eq!(stats.output_bytes, expected.len());

        let mut read_tool = git_request("git status", output.clone());
        read_tool["messages"][0]["tool_calls"][0]["function"]["name"] = json!("read_file");
        let stats = compact_tool_results(&mut read_tool, true);
        assert_eq!(read_tool["messages"][1]["content"], output);
        assert_eq!(stats, ToolCompactionStats::default());
    }
}
