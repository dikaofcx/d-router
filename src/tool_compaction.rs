use serde_json::Value;
use std::collections::HashMap;

const MIN_TOOL_RESULT_BYTES_FOR_COMPACTION: usize = 1024;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ToolCompactionStats {
    pub compacted_results: usize,
    pub input_bytes: usize,
    pub output_bytes: usize,
}

#[derive(Clone, Copy)]
enum CommandAwareFilter {
    CargoTest,
    CargoBuild,
    GitStatus,
    GitLog,
    GitDiff,
    Pytest,
    GoTest,
    DuplicateLines,
}

pub fn compact_tool_results(body: &mut Value, command_aware: bool) -> ToolCompactionStats {
    let mut stats = ToolCompactionStats::default();
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return stats;
    };
    let command_filters = if command_aware {
        command_aware_filter_ids(messages)
    } else {
        HashMap::new()
    };

    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("tool") {
            continue;
        }
        let call_id = message.get("tool_call_id").and_then(Value::as_str);
        let Some(content) = message.get("content").and_then(Value::as_str) else {
            continue;
        };
        let input_bytes = content.len();
        if input_bytes < MIN_TOOL_RESULT_BYTES_FOR_COMPACTION {
            continue;
        }

        let mut compacted = content.to_owned();
        let mut preserve_raw = false;
        if let Some(filter) = call_id.and_then(|id| command_filters.get(id)).copied() {
            let filtered = match filter {
                CommandAwareFilter::CargoTest => compact_successful_cargo_test_output(&compacted),
                CommandAwareFilter::CargoBuild => compact_cargo_build_output(&compacted),
                CommandAwareFilter::GitStatus => compact_git_status_hints(&compacted),
                CommandAwareFilter::GitLog => compact_git_log_message_indentation(&compacted),
                CommandAwareFilter::GitDiff => compact_git_diff_context(&compacted),
                CommandAwareFilter::Pytest => compact_pytest_output(&compacted),
                CommandAwareFilter::GoTest => compact_go_test_output(&compacted),
                CommandAwareFilter::DuplicateLines => compact_repeated_lines(&compacted),
            };
            if let Some(filtered) = filtered {
                compacted = filtered;
            } else if matches!(filter, CommandAwareFilter::GitDiff) {
                preserve_raw = true;
            }
        } else if command_aware {
            // No exact command matched, so sniff the payload instead.
            if let Some(filtered) = auto_compact_tool_output(&compacted) {
                compacted = filtered;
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

fn command_aware_filter_ids(messages: &[Value]) -> HashMap<String, CommandAwareFilter> {
    let mut ids = HashMap::new();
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
            if let Some(filter) = command_aware_filter_for_call(call) {
                ids.insert(id.to_owned(), filter);
            }
        }
    }
    ids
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

fn classify_command(command: &str) -> Option<CommandAwareFilter> {
    if command.is_empty() || command.contains(['\n', '\r', '|', ';', '&', '>', '<', '$', '`']) {
        return None;
    }
    let mut parts = command.split_whitespace();
    match (parts.next(), parts.next()) {
        (Some("cargo"), Some("test")) if is_plain_cargo_test_command(command) => {
            Some(CommandAwareFilter::CargoTest)
        }
        (Some("cargo"), Some("build" | "check" | "clippy")) => {
            let remaining = parts.collect::<Vec<_>>();
            is_plain_cargo_build_command(&remaining).then_some(CommandAwareFilter::CargoBuild)
        }
        (Some("pytest"), _) => Some(CommandAwareFilter::Pytest),
        (Some("go"), Some("test")) => Some(CommandAwareFilter::GoTest),
        (Some("git"), Some("status")) if parts.next().is_none() => {
            Some(CommandAwareFilter::GitStatus)
        }
        (Some("git"), Some("log")) if parts.next().is_none() => Some(CommandAwareFilter::GitLog),
        (Some("git"), Some("diff")) if parts.next().is_none() => Some(CommandAwareFilter::GitDiff),
        (Some("find"), _) | (Some("ls"), _) => Some(CommandAwareFilter::DuplicateLines),
        _ => None,
    }
}

fn is_plain_cargo_build_command(arguments: &[&str]) -> bool {
    // Anything that can emit machine-specific noise (--message-format, @response
    // files) is left alone so the compactor never rewrites a machine-readable format.
    arguments
        .iter()
        .all(|argument| !argument.starts_with('@') && !argument.starts_with("--message-format"))
}

fn is_plain_cargo_test_command(command: &str) -> bool {
    if command.is_empty() || command.contains(['\n', '\r', '|', ';', '&', '>', '<', '$', '`']) {
        return false;
    }
    let mut parts = command.split_whitespace();
    parts.next() == Some("cargo") && parts.next() == Some("test")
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

fn compact_cargo_build_output(text: &str) -> Option<String> {
    const PROGRESS_PREFIXES: [&str; 9] = [
        "   Compiling ",
        "    Checking ",
        "   Downloading ",
        "    Downloaded ",
        "    Blocking ",
        "    Updating ",
        "       Fresh ",
        "     Locking ",
        "    Finished ",
    ];

    let mut output = String::with_capacity(text.len());
    let mut removed = 0;
    let mut finished = false;
    for line in text.split_inclusive('\n') {
        let visible = line.trim_end_matches(['\r', '\n']);
        if visible.starts_with("warning:")
            || visible.starts_with("error:")
            || visible.starts_with("error[")
        {
            return None;
        }
        if !PROGRESS_PREFIXES
            .iter()
            .any(|prefix| visible.starts_with(prefix))
        {
            output.push_str(line);
            continue;
        }
        if visible.starts_with("    Finished ") {
            finished = true;
            output.push_str(line);
        } else {
            removed += 1;
        }
    }
    (removed > 0 && finished && output.len() < text.len()).then_some(output)
}

fn compact_pytest_output(text: &str) -> Option<String> {
    if text.lines().any(|line| {
        let visible = line.trim_end();
        visible.contains("FAILED")
            || visible.contains("ERROR")
            || visible.contains(" failed")
            || visible.starts_with("E   ")
    }) {
        return None;
    }
    if !text.lines().any(|line| line.contains(" passed")) {
        return None;
    }

    let mut output = String::with_capacity(text.len());
    let mut removed = 0;
    for line in text.split_inclusive('\n') {
        let visible = line.trim_end_matches(['\r', '\n']);
        let passed_report =
            visible.contains(" PASSED") && (visible.ends_with("PASSED") || visible.ends_with(']'));
        if passed_report {
            removed += 1;
        } else {
            output.push_str(line);
        }
    }
    (removed > 0 && output.len() < text.len()).then_some(output)
}

fn compact_go_test_output(text: &str) -> Option<String> {
    if text.lines().any(|line| {
        let visible = line.trim_end();
        visible.starts_with("--- FAIL")
            || visible.starts_with("FAIL")
            || visible.starts_with("panic:")
    }) {
        return None;
    }
    if !text.lines().any(|line| line.starts_with("ok  ")) {
        return None;
    }

    let mut output = String::with_capacity(text.len());
    let mut removed = 0;
    for line in text.split_inclusive('\n') {
        let visible = line.trim_end_matches(['\r', '\n']);
        if visible.starts_with("=== RUN")
            || visible.starts_with("=== PAUSE")
            || visible.starts_with("=== CONT")
            || visible.starts_with("=== NAME")
            || visible.starts_with("--- PASS")
        {
            removed += 1;
        } else {
            output.push_str(line);
        }
    }
    (removed > 0 && output.len() < text.len()).then_some(output)
}

const MIN_COLLAPSED_DUPLICATE_LINES: usize = 4;

/// Collapses runs of identical lines into a single line carrying a repeat count.
/// Only applied when at least a few lines are dropped, so ordinary output that
/// happens to repeat a line once or twice is left exactly as it was.
fn compact_repeated_lines(text: &str) -> Option<String> {
    let mut output = String::with_capacity(text.len());
    let mut collapsed = 0;
    let mut previous: Option<&str> = None;
    let mut repeats = 0;
    for line in text.split_inclusive('\n') {
        let visible = line.trim_end_matches(['\r', '\n']);
        if Some(visible) == previous {
            repeats += 1;
            collapsed += 1;
            continue;
        }
        if repeats > 0 {
            write_duplicate_marker(&mut output, previous.unwrap_or_default(), repeats);
        }
        output.push_str(line);
        previous = Some(visible);
        repeats = 0;
    }
    if repeats > 0 {
        write_duplicate_marker(&mut output, previous.unwrap_or_default(), repeats);
    }

    (collapsed >= MIN_COLLAPSED_DUPLICATE_LINES && output.len() < text.len()).then_some(output)
}

fn write_duplicate_marker(output: &mut String, line: &str, repeats: usize) {
    if line.is_empty() {
        output.push_str(&format!(" ... {repeats} more blank lines omitted ...\n"));
    } else {
        output.push_str(&format!(" ... repeated {repeats} more times: {line}\n"));
    }
}

fn auto_compact_tool_output(text: &str) -> Option<String> {
    compact_cargo_build_output(text)
        .or_else(|| compact_pytest_output(text))
        .or_else(|| compact_go_test_output(text))
        .or_else(|| compact_repeated_lines(text))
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

    fn unique_passing_test_lines() -> String {
        let mut output = String::new();
        for index in 0..60 {
            output.push_str(&format!("test module::case_{index:02} ... ok\n"));
        }
        output.push_str("\ntest result: ok. 60 passed; 0 failed\n");
        output
    }

    #[test]
    fn does_not_filter_unmatched_tool_calls_or_unknown_commands() {
        let output = unique_passing_test_lines();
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
        let output = unique_passing_test_lines();
        let mut body = cargo_test_request(output.clone());
        body["messages"][0]["tool_calls"][0]["function"]["arguments"] =
            json!("{\"command\":\"cargo test && echo done\"}");

        let stats = compact_tool_results(&mut body, true);

        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);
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
        }));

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
    fn cargo_build_keeps_only_the_final_summary() {
        let mut output = String::new();
        for index in 0..40 {
            output.push_str(&format!(
                "   Compiling crate_{index} v0.1.0 (/repo/crate_{index})\n"
            ));
        }
        output
            .push_str("    Finished `dev` profile [unoptimized + debuginfo] target(s) in 12.34s\n");
        let original_len = output.len();
        let mut body = git_request("cargo build", output);

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert_eq!(
            compacted,
            "    Finished `dev` profile [unoptimized + debuginfo] target(s) in 12.34s\n"
        );
        assert!(compacted.len() < original_len);
        assert_eq!(stats.compacted_results, 1);
    }

    #[test]
    fn cargo_build_with_warnings_or_errors_stays_raw() {
        let output = format!(
            "   Compiling d-router v0.1.0 (/repo)\nwarning: unused variable `x`\n  --> src/main.rs:3:9\n    Finished `dev` profile in 1.00s\n{}\n",
            "noise ".repeat(300)
        );
        let mut body = git_request("cargo build", output.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], output);
        assert_eq!(stats.compacted_results, 0);

        assert!(matches!(
            classify_command("cargo clippy --all-targets"),
            Some(CommandAwareFilter::CargoBuild)
        ));
        assert!(classify_command("cargo build --message-format=json").is_none());
    }

    #[test]
    fn pytest_drops_only_passing_reports() {
        let mut output = String::from(
            "============================= test session starts ==============================\nplatform linux -- Python 3.11.0\n",
        );
        for index in 0..50 {
            output.push_str(&format!(
                "tests/test_suite.py::test_case_{index:02} PASSED                     [ {index:2}%]\n"
            ));
        }
        output.push_str(
            "=========================== 50 passed in 0.42s ===========================\n",
        );
        let original_len = output.len();
        let mut body = git_request("pytest -v", output);

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(!compacted.contains("test_case_00"));
        assert!(compacted.contains("50 passed in 0.42s"));
        assert!(compacted.contains("test session starts"));
        assert!(compacted.len() < original_len);
        assert_eq!(stats.compacted_results, 1);

        let failing = format!(
            "tests/test_suite.py::test_case_00 PASSED [  1%]\ntests/test_suite.py::test_broken FAILED [  2%]\n1 failed, 1 passed\n{}",
            "trace ".repeat(300)
        );
        let mut body = git_request("pytest -v", failing.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], failing);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn go_test_drops_run_and_pass_noise_but_keeps_package_results() {
        let mut output = String::new();
        for index in 0..40 {
            output.push_str(&format!(
                "=== RUN   TestCase{index:02}\n--- PASS: TestCase{index:02} (0.00s)\n"
            ));
        }
        output.push_str("PASS\nok  \texample.com/d-router/pkg\t0.031s\n");
        let original_len = output.len();
        let mut body = git_request("go test ./...", output);

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(!compacted.contains("=== RUN"));
        assert!(!compacted.contains("--- PASS"));
        assert!(compacted.contains("ok  \texample.com/d-router/pkg"));
        assert!(compacted.len() < original_len);
        assert_eq!(stats.compacted_results, 1);

        let failing = format!(
            "=== RUN   TestBroken\n--- FAIL: TestBroken (0.00s)\nFAIL\nexit status 1\n{}",
            "trace ".repeat(300)
        );
        let mut body = git_request("go test ./...", failing.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], failing);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn repeated_lines_collapse_only_after_a_meaningful_saving() {
        let mut output = String::new();
        for _ in 0..12 {
            output.push_str("./src/target/generated/duplicate_module.rs\n");
        }
        for index in 0..30 {
            output.push_str(&format!("./src/unique/module_{index:02}.rs\n"));
        }
        let original_len = output.len();
        let mut body = git_request("find . -name '*.rs'", output);

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][1]["content"].as_str().unwrap();

        assert!(compacted.contains("repeated 11 more times"));
        assert!(compacted.contains("./src/unique/module_29.rs"));
        assert!(compacted.len() < original_len);
        assert_eq!(stats.compacted_results, 1);

        let short = format!("src/a.rs\nsrc/a.rs\nsrc/b.rs\n{}", "x".repeat(1024));
        let mut body = git_request("ls -R", short.clone());
        let stats = compact_tool_results(&mut body, true);
        assert_eq!(body["messages"][1]["content"], short);
        assert_eq!(stats.compacted_results, 0);
    }

    #[test]
    fn unmatched_tool_output_is_sniffed_when_command_awareness_is_on() {
        let mut output = String::new();
        for index in 0..40 {
            output.push_str(&format!("    Checking crate_{index} v0.1.0\n"));
        }
        output.push_str("    Finished `dev` profile in 3.00s\n");
        let mut body = json!({"messages":[{"role":"tool","content":output}]});

        let stats = compact_tool_results(&mut body, true);
        let compacted = body["messages"][0]["content"].as_str().unwrap();

        assert_eq!(compacted, "    Finished `dev` profile in 3.00s\n");
        assert_eq!(stats.compacted_results, 1);

        let mut raw = String::new();
        for index in 0..40 {
            raw.push_str(&format!("    Checking crate_{index} v0.1.0\n"));
        }
        raw.push_str("    Finished `dev` profile in 3.00s\n");
        let mut body = json!({"messages":[{"role":"tool","content":raw}]});
        let stats = compact_tool_results(&mut body, false);
        assert_eq!(stats.compacted_results, 0);
    }
}
