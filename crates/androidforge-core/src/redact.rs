use std::collections::BTreeMap;
use std::ops::Range;

use regex::{Regex, RegexBuilder};
use serde_json::Value;

/// Maximum number of text bytes examined by one secret scan.
///
/// Scanning is intentionally bounded so untrusted logs cannot make reporting
/// unbounded in time or memory.
pub const SECRET_SCAN_MAX_BYTES: usize = 1024 * 1024;

/// Maximum number of findings returned by one secret scan.
pub const SECRET_SCAN_MAX_FINDINGS: usize = 100;

/// Category of a suspected secret. Never carries the secret value itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretKind {
    KeyValue,
    Bearer,
    Basic,
    PrivateKey,
    AwsAccessKey,
    GitHubToken,
    GoogleApiKey,
    OpenAiKey,
    Custom,
}

impl SecretKind {
    /// Stable machine-readable label for reports and CLI output.
    pub fn label(self) -> &'static str {
        match self {
            Self::KeyValue => "key_value",
            Self::Bearer => "bearer_token",
            Self::Basic => "basic_auth",
            Self::PrivateKey => "private_key",
            Self::AwsAccessKey => "aws_access_key",
            Self::GitHubToken => "github_token",
            Self::GoogleApiKey => "google_api_key",
            Self::OpenAiKey => "openai_key",
            Self::Custom => "custom_pattern",
        }
    }

    /// Builds a preview from the category and length only. No bytes from the
    /// matched text are copied into the preview.
    fn redacted_preview(self, byte_len: usize) -> String {
        match self {
            Self::KeyValue => "key=value [REDACTED]".to_string(),
            Self::Bearer => "Bearer [REDACTED]".to_string(),
            Self::Basic => "Basic [REDACTED]".to_string(),
            Self::PrivateKey => "-----BEGIN PRIVATE KEY----- [REDACTED]".to_string(),
            Self::AwsAccessKey => format!("AKIA[REDACTED] ({byte_len} bytes)"),
            Self::GitHubToken => format!("github token [REDACTED] ({byte_len} bytes)"),
            Self::GoogleApiKey => format!("AIza[REDACTED] ({byte_len} bytes)"),
            Self::OpenAiKey => format!("sk-[REDACTED] ({byte_len} bytes)"),
            Self::Custom => format!("[REDACTED] ({byte_len} bytes)"),
        }
    }
}

/// A safe description of a suspected secret found in text.
///
/// Findings expose location metadata and a synthesized preview. The matched
/// value is never stored in the finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretFinding {
    pub kind: SecretKind,
    /// Byte offset of the first matched byte in the scanned text.
    pub start: usize,
    /// Byte offset one past the last matched byte.
    pub end: usize,
    /// 1-based line number of the match.
    pub line: usize,
    /// Redacted, category-derived preview. Never contains the secret value.
    pub preview: String,
}

impl SecretFinding {
    pub fn byte_range(&self) -> Range<usize> {
        self.start..self.end
    }

    pub fn label(&self) -> &'static str {
        self.kind.label()
    }
}

const DEFAULT_PATTERNS: &[(&str, bool, SecretKind)] = &[
    // Quoted values may contain spaces. Keep the quotes and delimiters while
    // replacing only the value.
    (
        r#"(?i)((?:password|passwd|pwd)"?\s*[:=]\s*["'])([^"'\n]*)(["'])"#,
        true,
        SecretKind::KeyValue,
    ),
    (
        r#"(?i)((?:secret|token|api[_-]?key|authorization)"?\s*[:=]\s*["'])([^"'\n]*)(["'])"#,
        false,
        SecretKind::KeyValue,
    ),
    // Boolean XML/JSON attributes named "password" are structural, not secrets.
    (
        r#"(?i)((?:password|passwd|pwd)"?\s*[:=]\s*["']?)([^"'\s,;&}]+)"#,
        true,
        SecretKind::KeyValue,
    ),
    (
        r#"(?i)((?:secret|token|api[_-]?key|authorization)"?\s*[:=]\s*(?:bearer\s+)?["']?)([^"'\s,;&}]+)"#,
        false,
        SecretKind::KeyValue,
    ),
    (
        r"(?i)((?:bearer\s+))([A-Za-z0-9._~+/=-]{8,})",
        false,
        SecretKind::Bearer,
    ),
    (
        r"(?i)((?:basic\s+))([A-Za-z0-9+/=]{8,})",
        false,
        SecretKind::Basic,
    ),
    // URL userinfo credentials: scheme://user[:password]@host
    (
        r#"(?i)((?:[a-z][a-z0-9+.-]*://))([^\s/@:'"]+(?::[^\s/@'"]*)?)(@)"#,
        false,
        SecretKind::KeyValue,
    ),
    // Pairing codes in log/text form (argv form is handled by not echoing it).
    (
        r"(?i)((?:pairing[_ -]?code|pair[_ -]?code)\s*[:=]?\s*)(\d{6})",
        false,
        SecretKind::KeyValue,
    ),
    (
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----",
        false,
        SecretKind::PrivateKey,
    ),
    (r"\bAKIA[0-9A-Z]{16}\b", false, SecretKind::AwsAccessKey),
    (
        r"\bgh[pousr]_[A-Za-z0-9]{20,}\b",
        false,
        SecretKind::GitHubToken,
    ),
    (
        r"\bgithub_pat_[A-Za-z0-9_]{20,}\b",
        false,
        SecretKind::GitHubToken,
    ),
    // Bare provider keys. Simple character classes keep matching linear.
    // A leading word boundary avoids matches inside names like "task-sk-...".
    // No trailing boundary: the character class includes '-' and '_'.
    (r"\bAIza[0-9A-Za-z_-]{30,}", false, SecretKind::GoogleApiKey),
    (r"\bsk-[A-Za-z0-9_-]{20,}", false, SecretKind::OpenAiKey),
];

#[derive(Debug, Clone)]
struct RedactionRule {
    regex: Regex,
    preserve_boolean_values: bool,
    kind: SecretKind,
}

#[derive(Debug, Clone)]
pub struct Redactor {
    enabled: bool,
    rules: Vec<RedactionRule>,
}

impl Default for Redactor {
    fn default() -> Self {
        Self::new(true, &[], &[])
    }
}

impl Redactor {
    pub fn new(enabled: bool, extra_patterns: &[String], configured_patterns: &[String]) -> Self {
        let mut rules = Vec::new();
        if enabled {
            for (pattern, preserve_boolean_values, kind) in DEFAULT_PATTERNS {
                if let Ok(regex) = RegexBuilder::new(pattern).build() {
                    rules.push(RedactionRule {
                        regex,
                        preserve_boolean_values: *preserve_boolean_values,
                        kind: *kind,
                    });
                }
            }
            for pattern in configured_patterns.iter().chain(extra_patterns.iter()) {
                if let Ok(regex) = RegexBuilder::new(pattern).build() {
                    rules.push(RedactionRule {
                        regex,
                        preserve_boolean_values: false,
                        kind: SecretKind::Custom,
                    });
                }
            }
        }
        Self { enabled, rules }
    }

    /// Build a redactor whose extra inputs are *literal token prefixes* rather
    /// than regular expressions. Each prefix matches itself followed by the
    /// rest of the non-whitespace token, so `sk-` redacts `sk-abc123` without
    /// ever treating user input as regex syntax.
    pub fn with_literal_prefixes(
        enabled: bool,
        prefixes: &[String],
        configured_patterns: &[String],
    ) -> Self {
        if !enabled {
            return Self::disabled();
        }
        let extras = prefixes
            .iter()
            .filter(|prefix| !prefix.trim().is_empty())
            .map(|prefix| format!(r"{}\S+", regex::escape(prefix.trim())))
            .collect::<Vec<_>>();
        Self::new(true, &extras, configured_patterns)
    }

    pub fn disabled() -> Self {
        Self {
            enabled: false,
            rules: Vec::new(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn redact(&self, text: &str) -> String {
        if !self.enabled || self.rules.is_empty() {
            return text.to_string();
        }
        let mut output = text.to_string();
        for rule in &self.rules {
            output = rule
                .regex
                .replace_all(&output, |caps: &regex::Captures<'_>| {
                    if rule.preserve_boolean_values && caps.len() >= 3 {
                        let value = caps[2].trim_matches(|ch| ch == '"' || ch == '\'');
                        if matches!(
                            value.to_ascii_lowercase().as_str(),
                            "true" | "false" | "null" | "none"
                        ) {
                            return caps[0].to_string();
                        }
                    }
                    if caps.len() >= 2 {
                        let suffix = caps.get(3).map(|value| value.as_str()).unwrap_or("");
                        format!("{}[REDACTED]{}", &caps[1], suffix)
                    } else {
                        "[REDACTED]".to_string()
                    }
                })
                .into_owned();
        }
        output
    }

    pub fn redact_bytes(&self, bytes: &[u8]) -> Vec<u8> {
        if !self.enabled {
            return bytes.to_vec();
        }
        match std::str::from_utf8(bytes) {
            Ok(text) => self.redact(text).into_bytes(),
            Err(_) => bytes.to_vec(),
        }
    }

    pub fn redact_value(&self, value: &mut Value) {
        if !self.enabled {
            return;
        }
        match value {
            Value::String(text) => {
                *text = self.redact(text);
            }
            Value::Array(items) => {
                for item in items {
                    self.redact_value(item);
                }
            }
            Value::Object(map) => {
                for (key, item) in map.iter_mut() {
                    if is_sensitive_key(key) {
                        if !matches!(item, Value::Bool(_) | Value::Null) {
                            *item = Value::String("[REDACTED]".to_string());
                        }
                    } else {
                        self.redact_value(item);
                    }
                }
            }
            _ => {}
        }
    }

    /// Finds suspected secrets without ever retaining the matched value.
    ///
    /// Input is truncated at [`SECRET_SCAN_MAX_BYTES`] and output is capped at
    /// [`SECRET_SCAN_MAX_FINDINGS`] matches. Overlapping matches are collapsed
    /// in favour of the earlier (more specific) built-in rule.
    pub fn scan_secrets(&self, text: &str) -> Vec<SecretFinding> {
        if self.rules.is_empty() {
            return Vec::new();
        }

        let mut limit = text.len().min(SECRET_SCAN_MAX_BYTES);
        while limit > 0 && !text.is_char_boundary(limit) {
            limit -= 1;
        }
        let scanned = &text[..limit];
        let bytes = scanned.as_bytes();

        let mut candidates: Vec<(usize, usize, usize, SecretKind)> = Vec::new();
        for (rule_index, rule) in self.rules.iter().enumerate() {
            for found in rule.regex.find_iter(scanned) {
                if found.start() < found.end() {
                    candidates.push((found.start(), found.end(), rule_index, rule.kind));
                }
            }
        }
        // Sort by position, then by rule order so named key/value rules win
        // over the bare provider-token rules that match the same bytes.
        candidates.sort_unstable_by_key(|candidate| (candidate.0, candidate.2));

        let mut findings = Vec::new();
        let mut last_end = 0usize;
        let mut cursor = 0usize;
        let mut line = 1usize;
        for (start, end, _, kind) in candidates {
            if findings.len() >= SECRET_SCAN_MAX_FINDINGS {
                break;
            }
            if start < last_end {
                continue;
            }
            for byte in &bytes[cursor..start] {
                if *byte == b'\n' {
                    line += 1;
                }
            }
            let finding_line = line;
            for byte in &bytes[start..end] {
                if *byte == b'\n' {
                    line += 1;
                }
            }
            cursor = end;
            last_end = end;
            findings.push(SecretFinding {
                kind,
                start,
                end,
                line: finding_line,
                preview: kind.redacted_preview(end - start),
            });
        }
        findings
    }
}

/// Reusable, always-enabled secret scanner.
///
/// Uses the same patterns as redaction so a finding can always be redacted.
#[derive(Debug, Clone, Default)]
pub struct SecretScanner {
    redactor: Redactor,
}

impl SecretScanner {
    /// Builds a scanner with additional caller-supplied patterns.
    pub fn new(extra_patterns: &[String]) -> Self {
        Self {
            redactor: Redactor::new(true, extra_patterns, &[]),
        }
    }

    pub fn scan(&self, text: &str) -> Vec<SecretFinding> {
        self.redactor.scan_secrets(text)
    }
}

/// A host filesystem root that privacy-safe exports rewrite to a stable
/// placeholder (for example a project path to `<PROJECT>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPathRoot {
    /// Stable count category, for example `project`, `home` or `temp`.
    pub category: &'static str,
    /// Placeholder written in place of the root, for example `<PROJECT>`.
    pub placeholder: &'static str,
    /// Root path as it may appear in evidence text.
    pub path: String,
}

impl HostPathRoot {
    pub fn new(category: &'static str, placeholder: &'static str, path: impl Into<String>) -> Self {
        Self {
            category,
            placeholder,
            path: path.into(),
        }
    }
}

/// Redaction counts produced by export sanitisation. Keys are categories
/// only (`secret:<kind>`, `device_serial`, `host_path:<category>`); they
/// never contain matched secret, serial or path values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportSanitizeStats {
    pub counts: BTreeMap<String, usize>,
}

impl ExportSanitizeStats {
    pub fn add(&mut self, key: impl Into<String>, count: usize) {
        if count == 0 {
            return;
        }
        *self.counts.entry(key.into()).or_insert(0) += count;
    }

    pub fn merge(&mut self, other: ExportSanitizeStats) {
        for (key, count) in other.counts {
            self.add(key, count);
        }
    }

    pub fn total(&self) -> usize {
        self.counts.values().sum()
    }
}

/// Text after export sanitisation plus the counts describing what changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedText {
    pub text: String,
    pub stats: ExportSanitizeStats,
}

fn device_serial_regexes() -> &'static [Regex] {
    static REGEXES: std::sync::OnceLock<Vec<Regex>> = std::sync::OnceLock::new();
    REGEXES.get_or_init(|| {
        [
            r"\bemulator-\d+\b",
            r"\badb-[A-Za-z0-9]+(?:-[A-Za-z0-9]+)?\._adb-tls-connect\._tcp\.?",
            r"\b(?:\d{1,3}\.){3}\d{1,3}:\d{2,5}\b",
        ]
        .iter()
        .map(|pattern| Regex::new(pattern).expect("valid device serial regex"))
        .collect()
    })
}

fn bearer_token_regex() -> &'static Regex {
    static REGEX: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"(?i)\b(bearer\s+)[A-Za-z0-9._~+/=-]{8,}").expect("valid bearer token regex")
    })
}

fn pairing_code_regex() -> &'static Regex {
    static REGEX: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"(?i)((?:pairing[_ -]?code|pair[_ -]?code)\s*[:=]?\s*)\d{6}")
            .expect("valid pairing code regex")
    })
}

fn serial_key_regexes() -> &'static [Regex] {
    static REGEXES: std::sync::OnceLock<Vec<Regex>> = std::sync::OnceLock::new();
    REGEXES.get_or_init(|| {
        [
            r##"(?i)("?(?:device[_-]?serial|serial)"?\s*[:=]\s*")([^"\s]+)"##,
            r##"(?i)((?:device[_-]?serial|serial)\s*[:=]\s*)([^\s",}\]]+)"##,
        ]
        .iter()
        .map(|pattern| Regex::new(pattern).expect("valid serial key regex"))
        .collect()
    })
}

fn adb_s_flag_regex() -> &'static Regex {
    static REGEX: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r#"(\s-s\s+)([^\s"']+)"#).expect("valid -s flag regex"))
}

fn looks_like_serial(token: &str) -> bool {
    if token.is_empty() || token.starts_with('-') || token.contains('/') {
        return false;
    }
    token.starts_with("emulator-")
        || token.contains("._adb-tls-connect._tcp")
        || (token.matches('.').count() == 3 && token.contains(':'))
        || (token.len() >= 6
            && token
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-' | ':')))
}

/// Replace `needle` only at path/token boundaries so a shorter root cannot
/// rewrite the prefix of a longer, unrelated path. Returns the replacement
/// count. Boundary characters cover quotes and JSON/text punctuation.
fn replace_literal_bounded(text: &str, needle: &str, replacement: &str) -> (String, usize) {
    if needle.is_empty() || !text.contains(needle) {
        return (text.to_string(), 0);
    }
    let before_ok = |ch: char| {
        matches!(
            ch,
            ' ' | '\t'
                | '\r'
                | '\n'
                | '"'
                | '\''
                | '('
                | '/'
                | '\\'
                | ':'
                | '='
                | '<'
                | '>'
                | '['
                | '{'
        )
    };
    let after_ok = |ch: char| {
        matches!(
            ch,
            ' ' | '\t'
                | '\r'
                | '\n'
                | '"'
                | '\''
                | '/'
                | '\\'
                | ','
                | ';'
                | ':'
                | ')'
                | ']'
                | '}'
                | '>'
                | '.'
        )
    };
    let mut out = String::with_capacity(text.len());
    let mut count = 0usize;
    let mut rest = text;
    while let Some(index) = rest.find(needle) {
        let prev_ok = index == 0 || rest[..index].chars().next_back().is_some_and(before_ok);
        let after_index = index + needle.len();
        let next_ok =
            after_index == rest.len() || rest[after_index..].chars().next().is_some_and(after_ok);
        out.push_str(&rest[..index]);
        if prev_ok && next_ok {
            out.push_str(replacement);
            count += 1;
        } else {
            out.push_str(needle);
        }
        rest = &rest[after_index..];
    }
    out.push_str(rest);
    (out, count)
}

fn root_variants(path: &str) -> Vec<String> {
    let trimmed = path.trim_end_matches(['\\', '/']);
    if trimmed.len() < 3 {
        return Vec::new();
    }
    let mut variants = std::collections::BTreeSet::new();
    variants.insert(trimmed.to_string());
    variants.insert(trimmed.replace('\\', "/"));
    variants.insert(trimmed.replace('/', "\\"));
    // JSON text stores backslashes escaped; match that spelling too.
    variants.insert(trimmed.replace('\\', "\\\\"));
    variants.into_iter().collect()
}

fn generic_host_path_regexes() -> &'static [(Regex, &'static str, &'static str)] {
    static REGEXES: std::sync::OnceLock<Vec<(Regex, &'static str, &'static str)>> =
        std::sync::OnceLock::new();
    REGEXES.get_or_init(|| {
        [
            (
                r#"(?i)\b[A-Za-z]:[\\/]Users[\\/][^\\/\s"']+[\\/]AppData[\\/]Local[\\/]Temp\b"#,
                "temp",
                "<TEMP>",
            ),
            (r"(?i)\b[A-Za-z]:[\\/]Windows[\\/]Temp\b", "temp", "<TEMP>"),
            (
                r#"(?i)\b[A-Za-z]:[\\/]Users[\\/][^\\/\s"']+"#,
                "home",
                "<HOME>",
            ),
            (
                r#"((?:^|[\s"'(=]))/(?:tmp|var/tmp|private/tmp)/"#,
                "temp",
                "${1}<TEMP>/",
            ),
            (r#"/var/folders/[^/\s"']+/[^/\s"']+/T/"#, "temp", "<TEMP>/"),
            (r#"/(?:home|Users)/[^/\s"']+/"#, "home", "<HOME>/"),
            (r#"/(?:home|Users)/[^/\s"']+"#, "home", "<HOME>"),
            (r"/root/", "home", "<HOME>/"),
            (r#"\b[A-Za-z]:\\[^\s"'<>\]]*"#, "other", "<PATH>"),
            (r#"\\\\[^\s"']+"#, "other", "<PATH>"),
        ]
        .iter()
        .map(|(pattern, category, replacement)| {
            (
                Regex::new(pattern).expect("valid generic host path regex"),
                *category,
                *replacement,
            )
        })
        .collect()
    })
}

/// Rewrite known host roots and generic absolute home/temp paths to stable
/// placeholders. The returned map is keyed `host_path:<category>`.
pub fn rewrite_host_paths(text: &str, roots: &[HostPathRoot]) -> (String, BTreeMap<String, usize>) {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let add = |counts: &mut BTreeMap<String, usize>, category: &str, count: usize| {
        if count > 0 {
            *counts.entry(format!("host_path:{category}")).or_insert(0) += count;
        }
    };

    // Longest literal variant first so a project root wins over the home
    // directory that contains it (and temp wins over home).
    let mut literals: Vec<(String, &'static str, &'static str)> = Vec::new();
    for root in roots {
        for variant in root_variants(&root.path) {
            literals.push((variant, root.category, root.placeholder));
        }
    }
    literals.sort_by_key(|left| std::cmp::Reverse(left.0.len()));
    let mut output = text.to_string();
    for (variant, category, placeholder) in &literals {
        let (next, count) = replace_literal_bounded(&output, variant, placeholder);
        if count > 0 {
            add(&mut counts, category, count);
            output = next;
        }
    }

    // Generic fallbacks for roots the caller did not know about. Temp rules
    // run before home rules because Windows temp paths live under Users.
    for (regex, category, replacement) in generic_host_path_regexes() {
        let count = regex.find_iter(&output).count();
        if count > 0 {
            add(&mut counts, category, count);
            output = regex.replace_all(&output, *replacement).into_owned();
        }
    }
    (output, counts)
}

/// Redact device serials: caller-known serials, emulator and wireless-adb
/// endpoints, `serial`/`device_serial` key values and adb `-s` arguments.
pub fn redact_device_serials(text: &str, known_serials: &[String]) -> (String, usize) {
    let mut output = text.to_string();
    let mut total = 0usize;
    for serial in known_serials {
        let serial = serial.trim();
        if serial.is_empty() {
            continue;
        }
        let (next, count) = replace_literal_bounded(&output, serial, "<DEVICE>");
        total += count;
        output = next;
    }
    for regex in device_serial_regexes() {
        total += regex.find_iter(&output).count();
        output = regex.replace_all(&output, "<DEVICE>").into_owned();
    }
    for regex in serial_key_regexes() {
        let count = std::cell::Cell::new(0usize);
        output = regex
            .replace_all(&output, |caps: &regex::Captures<'_>| {
                if &caps[2] == "<DEVICE>" {
                    caps[0].to_string()
                } else {
                    count.set(count.get() + 1);
                    format!("{}<DEVICE>", &caps[1])
                }
            })
            .into_owned();
        total += count.get();
    }
    let count = std::cell::Cell::new(0usize);
    output = adb_s_flag_regex()
        .replace_all(&output, |caps: &regex::Captures<'_>| {
            if looks_like_serial(&caps[2]) && &caps[2] != "<DEVICE>" {
                count.set(count.get() + 1);
                format!("{}<DEVICE>", &caps[1])
            } else {
                caps[0].to_string()
            }
        })
        .into_owned();
    total += count.get();
    (output, total)
}

fn is_benign_finding_match(text: &str, finding: &SecretFinding) -> bool {
    let Some(matched) = text.get(finding.byte_range()) else {
        return false;
    };
    if matched.contains("[REDACTED]") {
        return true;
    }
    // Structural booleans such as password="false" are preserved on purpose
    // by the redactor and are not secrets.
    if let Some(tail) = matched.rsplit(['=', ':']).next() {
        let value = tail
            .trim()
            .trim_matches(|ch| matches!(ch, '"' | '\'' | ',' | '}'));
        if matches!(
            value.to_ascii_lowercase().as_str(),
            "true" | "false" | "null" | "none"
        ) {
            return true;
        }
    }
    false
}

/// Findings that remain after sanitisation, excluding already-redacted
/// values and preserved boolean attributes. Values are never retained:
/// findings carry only the safe preview from [`SecretFinding`].
pub fn export_residue_findings(text: &str, redactor: &Redactor) -> Vec<SecretFinding> {
    if text.len() <= SECRET_SCAN_MAX_BYTES {
        return redactor
            .scan_secrets(text)
            .into_iter()
            .filter(|finding| !is_benign_finding_match(text, finding))
            .collect();
    }
    // Scan in windows past the single-scan cap so a secret beyond 1 MiB is
    // not silently passed as clean; offsets are rebased to the full text and
    // window-boundary duplicates are collapsed.
    let window = SECRET_SCAN_MAX_BYTES / 2;
    let mut findings: Vec<SecretFinding> = Vec::new();
    let mut start = 0usize;
    while start < text.len() {
        let mut end = (start + window).min(text.len());
        while end < text.len() && !text.is_char_boundary(end) {
            end += 1;
        }
        for mut finding in redactor.scan_secrets(&text[start..end]) {
            finding.start += start;
            finding.end += start;
            if findings
                .iter()
                .any(|seen| seen.start == finding.start && seen.end == finding.end)
            {
                continue;
            }
            findings.push(finding);
            if findings.len() >= SECRET_SCAN_MAX_FINDINGS {
                break;
            }
        }
        if findings.len() >= SECRET_SCAN_MAX_FINDINGS || end >= text.len() {
            break;
        }
        start = end;
    }
    findings
        .into_iter()
        .filter(|finding| !is_benign_finding_match(text, finding))
        .collect()
}

/// Sanitise one evidence text for a privacy-safe export: secret patterns via
/// `redactor`, device serials (unless `keep_serials`) and host paths.
/// Counts are aggregated by category only.
pub fn sanitize_export_text(
    text: &str,
    redactor: &Redactor,
    roots: &[HostPathRoot],
    known_serials: &[String],
    keep_serials: bool,
) -> SanitizedText {
    let mut stats = ExportSanitizeStats::default();
    for finding in export_residue_findings(text, redactor) {
        stats.add(format!("secret:{}", finding.label()), 1);
    }

    let mut output = redactor.redact(text);

    let pairing_count = pairing_code_regex().find_iter(&output).count();
    if pairing_count > 0 {
        output = pairing_code_regex()
            .replace_all(&output, "${1}[REDACTED]")
            .into_owned();
        stats.add("secret:pairing_code", pairing_count);
    }

    // Bare `Bearer <token>` matches have a single whole-match capture group
    // in the shared rules, so the generic redactor appends rather than
    // replaces. Rewrite the token here (already counted by the scan above
    // when it produced a bearer_token finding).
    output = bearer_token_regex()
        .replace_all(&output, "${1}[REDACTED]")
        .into_owned();

    if !keep_serials {
        let (next, count) = redact_device_serials(&output, known_serials);
        output = next;
        stats.add("device_serial", count);
    }

    let (next, path_counts) = rewrite_host_paths(&output, roots);
    output = next;
    for (key, count) in path_counts {
        stats.add(key, count);
    }

    SanitizedText {
        text: output,
        stats,
    }
}

/// Sanitise a parsed JSON value for export, mirroring
/// [`Redactor::redact_value`] for sensitive keys while also applying serial
/// and host-path rewriting to ordinary string values. Whole `serial` /
/// `device_serial` string values become `<DEVICE>` unless kept.
pub fn sanitize_export_value(
    value: &mut Value,
    redactor: &Redactor,
    roots: &[HostPathRoot],
    known_serials: &[String],
    keep_serials: bool,
) -> ExportSanitizeStats {
    let mut stats = ExportSanitizeStats::default();
    match value {
        Value::String(text) => {
            let sanitized =
                sanitize_export_text(text, redactor, roots, known_serials, keep_serials);
            *text = sanitized.text;
            stats.merge(sanitized.stats);
        }
        Value::Array(items) => {
            for item in items {
                stats.merge(sanitize_export_value(
                    item,
                    redactor,
                    roots,
                    known_serials,
                    keep_serials,
                ));
            }
        }
        Value::Object(map) => {
            // Keys themselves can carry secrets/paths/serials: sanitize them too.
            let original_keys: Vec<String> = map.keys().cloned().collect();
            for original_key in &original_keys {
                if let Some((_, mut item)) = map.remove_entry(original_key) {
                    let sanitized_key = sanitize_export_text(
                        original_key,
                        redactor,
                        roots,
                        known_serials,
                        keep_serials,
                    );
                    stats.merge(sanitized_key.stats.clone());
                    let new_key = if sanitized_key.text.is_empty() {
                        original_key.clone()
                    } else {
                        sanitized_key.text
                    };
                    // Sensitive-key handling below applies to the merge target value.
                    let normalized_new = normalize_sensitive_key(&new_key);
                    if is_sensitive_key(&new_key) {
                        if !matches!(item, Value::Bool(_) | Value::Null) {
                            item = Value::String("[REDACTED]".to_string());
                            stats.add("secret:key_value", 1);
                        }
                    } else if !keep_serials
                        && matches!(normalized_new.as_str(), "device_serial" | "serial")
                        && matches!(item, Value::String(ref text) if !text.is_empty())
                    {
                        item = Value::String("<DEVICE>".to_string());
                        stats.add("device_serial", 1);
                    } else {
                        stats.merge(sanitize_export_value(
                            &mut item,
                            redactor,
                            roots,
                            known_serials,
                            keep_serials,
                        ));
                    }
                    map.insert(new_key, item);
                }
            }
            return stats;
            #[allow(unreachable_code)]
            for (key, item) in map.iter_mut() {
                let normalized = key.to_ascii_lowercase().replace(['-', ' '], "_");
                if is_sensitive_key(key) {
                    if !matches!(item, Value::Bool(_) | Value::Null) {
                        *item = Value::String("[REDACTED]".to_string());
                        stats.add("secret:key_value", 1);
                    }
                } else if !keep_serials
                    && matches!(normalized.as_str(), "device_serial" | "serial")
                    && matches!(item, Value::String(text) if !text.is_empty())
                {
                    *item = Value::String("<DEVICE>".to_string());
                    stats.add("device_serial", 1);
                } else {
                    stats.merge(sanitize_export_value(
                        item,
                        redactor,
                        roots,
                        known_serials,
                        keep_serials,
                    ));
                }
            }
        }
        _ => {}
    }
    stats
}

fn normalize_sensitive_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 4);
    let chars: Vec<char> = key.chars().collect();
    for (index, ch) in chars.iter().enumerate() {
        if matches!(ch, '-' | ' ') {
            if !out.is_empty() && !out.ends_with('_') {
                out.push('_');
            }
            continue;
        }
        if ch.is_ascii_uppercase() {
            let prev = if index == 0 {
                None
            } else {
                Some(chars[index - 1])
            };
            let next_lower = chars
                .get(index + 1)
                .is_some_and(|next| next.is_ascii_lowercase());
            let boundary = prev.is_some_and(|prev| {
                prev.is_ascii_lowercase()
                    || prev.is_ascii_digit()
                    || (prev.is_ascii_uppercase() && next_lower)
            });
            if boundary && !out.ends_with('_') && !out.is_empty() {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch.to_ascii_lowercase());
        }
    }
    out.trim_matches('_').to_string()
}

fn is_sensitive_key(key: &str) -> bool {
    let normalized = normalize_sensitive_key(key);
    matches!(
        normalized.as_str(),
        "password"
            | "passwd"
            | "pwd"
            | "secret"
            | "token"
            | "api_key"
            | "apikey"
            | "authorization"
            | "auth"
            | "credential"
            | "credentials"
            | "private_key"
            | "access_key"
            | "client_secret"
            | "refresh_token"
            | "session_token"
            | "cookie"
            | "set_cookie"
    ) || normalized.contains("password")
        || normalized.contains("secret")
        || normalized.ends_with("_token")
        || normalized.ends_with("_token_value")
        || normalized.contains("api_key")
        || normalized.contains("apikey")
        || normalized.contains("credential")
        || normalized.contains("private_key")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_common_secret_shapes() {
        let redactor = Redactor::default();
        let text = "token=super-secret password: hunter2 Authorization: Bearer abcdefghijklmnop";
        let redacted = redactor.redact(text);
        assert!(!redacted.contains("super-secret"));
        assert!(!redacted.contains("hunter2"));
        assert!(!redacted.contains("abcdefghijklmnop"));
        assert!(redacted.contains("[REDACTED]"));
    }

    #[test]
    fn preserves_ordinary_log_lines() {
        let redactor = Redactor::default();
        let text = "I/ActivityManager: Start proc com.example for activity";
        assert_eq!(redactor.redact(text), text);
    }

    #[test]
    fn preserves_boolean_password_attributes() {
        let redactor = Redactor::default();
        let xml = r#"<node password="false" focused="true" />"#;
        assert_eq!(redactor.redact(xml), xml);
        assert!(redactor.redact("password=hunter2").contains("[REDACTED]"));
    }

    #[test]
    fn redacts_json_style_secrets() {
        let redactor = Redactor::default();
        let redacted = redactor.redact(r#"{"password":"hunter2","token":"abc123"}"#);
        assert!(!redacted.contains("hunter2"), "{redacted}");
        assert!(!redacted.contains("abc123"), "{redacted}");
        assert!(redacted.contains("[REDACTED]"));

        let spaced = redactor.redact(r#"{"token": "abc def ghi"}"#);
        assert!(!spaced.contains("abc def ghi"), "{spaced}");
        assert!(spaced.contains("\"token\": \"[REDACTED]\""), "{spaced}");

        assert_eq!(
            redactor.redact("password=BODYSECRET&note=visible"),
            "password=[REDACTED]&note=visible"
        );

        let mut value = serde_json::json!({
            "password": "hunter2",
            "nested": {"token": "abc123", "safe": "visible"},
            "password_enabled": false
        });
        redactor.redact_value(&mut value);
        assert_eq!(value["password"], "[REDACTED]");
        assert_eq!(value["nested"]["token"], "[REDACTED]");
        assert_eq!(value["nested"]["safe"], "visible");
        assert_eq!(value["password_enabled"], false);
    }

    #[test]
    fn supports_configured_patterns() {
        let redactor = Redactor::new(true, &[], &[r"my-private-[0-9]+".to_string()]);
        assert_eq!(
            redactor.redact("value my-private-123 here"),
            "value [REDACTED] here"
        );
    }

    fn google_key() -> String {
        format!("AIza{}", "x".repeat(35))
    }

    fn openai_key() -> String {
        format!("sk-{}", "A".repeat(32))
    }

    #[test]
    fn redacts_google_and_openai_keys() {
        let redactor = Redactor::default();
        let google = google_key();
        let openai = openai_key();
        let redacted = redactor.redact(&format!("google={google} openai={openai}"));
        assert!(!redacted.contains(&google), "{redacted}");
        assert!(!redacted.contains(&openai), "{redacted}");
        assert!(redacted.contains("google=[REDACTED]"), "{redacted}");
        assert!(redacted.contains("openai=[REDACTED]"), "{redacted}");
    }

    #[test]
    fn key_patterns_ignore_short_and_embedded_tokens() {
        let redactor = Redactor::default();
        let short_google = format!("AIza{}", "x".repeat(29));
        let short_openai = format!("sk-{}", "x".repeat(19));
        let samples = [
            "AIzaShort",
            short_google.as_str(),
            "sk-short",
            short_openai.as_str(),
            // Contains "sk-" but not at a word boundary.
            "task-abcdefghijklmnopqrstuvwxyz",
            "I/ActivityManager: Start proc com.example for activity",
        ];
        for sample in samples {
            assert_eq!(redactor.redact(sample), sample, "sample: {sample}");
        }
    }

    #[test]
    fn scanner_reports_kind_range_line_and_safe_preview() {
        let aws = "AKIAIOSFODNN7EXAMPLE";
        let github = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
        let google = google_key();
        let openai = openai_key();
        let text = format!("header\nsecond line {aws}\n{github} {google} {openai}\n");

        let findings = Redactor::default().scan_secrets(&text);
        assert_eq!(findings.len(), 4, "{findings:?}");
        let expected = [
            (SecretKind::AwsAccessKey, 2usize, aws),
            (SecretKind::GitHubToken, 3, github),
            (SecretKind::GoogleApiKey, 3, google.as_str()),
            (SecretKind::OpenAiKey, 3, openai.as_str()),
        ];
        for (finding, (kind, line, value)) in findings.iter().zip(expected) {
            assert_eq!(finding.kind, kind, "{finding:?}");
            assert_eq!(finding.line, line, "{finding:?}");
            assert_eq!(&text[finding.byte_range()], value, "{finding:?}");
            assert!(!finding.preview.contains(value), "{finding:?}");
            assert!(finding.preview.len() <= 64, "{finding:?}");
        }
    }

    #[test]
    fn scanner_is_bounded() {
        let repeated = format!("{} ", "AKIAIOSFODNN7EXAMPLE").repeat(SECRET_SCAN_MAX_FINDINGS + 50);
        let findings = SecretScanner::default().scan(&repeated);
        assert_eq!(findings.len(), SECRET_SCAN_MAX_FINDINGS);

        let mut oversized = "safe log line\n".repeat(SECRET_SCAN_MAX_BYTES / 14 + 2);
        oversized.push_str(&google_key());
        assert!(SecretScanner::default().scan(&oversized).is_empty());
    }

    #[test]
    fn scanner_ignores_non_secrets() {
        let scanner = SecretScanner::default();
        assert!(
            scanner
                .scan("I/ActivityManager: Start proc com.example for activity")
                .is_empty()
        );
        assert!(scanner.scan("task-abcdefghijklmnopqrstuvwxyz").is_empty());
        assert!(scanner.scan(&format!("AIza{}", "x".repeat(29))).is_empty());
        assert!(scanner.scan(&format!("sk-{}", "x".repeat(19))).is_empty());
    }

    #[test]
    fn redaction_preserves_non_secret_artifact_bytes() {
        let redactor = Redactor::default();
        let text = "line one\nline two\nI/ActivityManager: Start proc com.example\n";
        assert_eq!(redactor.redact_bytes(text.as_bytes()), text.as_bytes());

        let google = google_key();
        let mixed = format!("plain prefix {google} plain suffix");
        let redacted = redactor.redact(&mixed);
        assert!(
            redacted.starts_with("plain prefix [REDACTED] plain suffix"),
            "{redacted}"
        );
        assert!(!redacted.contains(&google));
    }

    #[test]
    fn export_sanitize_rewrites_paths_serials_and_secrets_by_category() {
        let roots = vec![
            HostPathRoot::new("project", "<PROJECT>", r"C:\Users\alice\work\app"),
            HostPathRoot::new("home", "<HOME>", r"C:\Users\alice"),
            HostPathRoot::new("temp", "<TEMP>", r"C:\Users\alice\AppData\Local\Temp"),
        ];
        let text = concat!(
            "built in C:\\Users\\alice\\work\\app\\app.apk on emulator-5554 ",
            "token=hunter2home ",
            r#"{"cwd":"C:/Users/alice/work/app","tmp":"C:\Users\alice\AppData\Local\Temp\x.log"}"#
        );
        let sanitized = sanitize_export_text(
            text,
            &Redactor::default(),
            &roots,
            &["R5CT1234567".to_string()],
            false,
        );
        assert!(
            sanitized.text.contains(r"<PROJECT>\app.apk"),
            "{}",
            sanitized.text
        );
        assert!(
            sanitized.text.contains(r#""cwd":"<PROJECT>""#),
            "{}",
            sanitized.text
        );
        assert!(
            sanitized.text.contains("<TEMP>\\x.log"),
            "{}",
            sanitized.text
        );
        assert!(sanitized.text.contains("<DEVICE>"), "{}", sanitized.text);
        assert!(
            !sanitized.text.contains("emulator-5554"),
            "{}",
            sanitized.text
        );
        assert!(!sanitized.text.contains("alice"), "{}", sanitized.text);
        assert!(
            !sanitized.text.contains("hunter2home"),
            "{}",
            sanitized.text
        );
        assert_eq!(sanitized.stats.counts.get("device_serial"), Some(&1));
        assert_eq!(sanitized.stats.counts.get("host_path:project"), Some(&2));
        assert_eq!(sanitized.stats.counts.get("host_path:temp"), Some(&1));
        assert!(
            sanitized
                .stats
                .counts
                .get("secret:key_value")
                .copied()
                .unwrap_or(0)
                >= 1
        );
        assert!(
            sanitized
                .stats
                .counts
                .keys()
                .all(|key| !key.contains("hunter2home")),
            "{:?}",
            sanitized.stats.counts
        );
    }

    #[test]
    fn export_path_rewriting_respects_boundaries_and_generic_fallbacks() {
        let roots = vec![HostPathRoot::new("home", "<HOME>", "/home/bob")];
        let (out, counts) = rewrite_host_paths("/home/bob2/file /home/bob/file /tmp/a.log", &roots);
        // The literal /home/bob root is boundary-checked; the generic
        // home fallback still rewrites the other user's home.
        assert_eq!(out, "<HOME>/file <HOME>/file <TEMP>/a.log");
        assert_eq!(counts.get("host_path:home"), Some(&2));
        assert_eq!(counts.get("host_path:temp"), Some(&1));

        let (win, win_counts) = rewrite_host_paths(
            r"at D:\Elsewhere\tool.exe and C:\Users\carol\notes.txt",
            &[],
        );
        assert!(win.contains("<PATH>"), "{win}");
        assert!(win.contains(r"<HOME>\notes.txt"), "{win}");
        assert_eq!(win_counts.get("host_path:other"), Some(&1));
        assert_eq!(win_counts.get("host_path:home"), Some(&1));
    }

    #[test]
    fn export_serial_redaction_covers_known_wireless_and_key_values() {
        let text = concat!(
            "serial=R5CT1234567 device_serial: emulator-5554 ",
            "adb -s 192.168.1.20:37123 shell pwd ",
            "adb-ABC123XYZ._adb-tls-connect._tcp online"
        );
        let (out, count) = redact_device_serials(text, &["R5CT1234567".to_string()]);
        assert!(!out.contains("R5CT1234567"), "{out}");
        assert!(!out.contains("emulator-5554"), "{out}");
        assert!(!out.contains("192.168.1.20:37123"), "{out}");
        assert!(!out.contains("adb-ABC123XYZ"), "{out}");
        assert!(out.contains("<DEVICE>"), "{out}");
        assert!(count >= 4, "count={count} out={out}");

        let kept = sanitize_export_text("on emulator-5554", &Redactor::default(), &[], &[], true);
        assert_eq!(kept.text, "on emulator-5554");
        assert_eq!(kept.stats.counts.get("device_serial"), None);
    }

    #[test]
    fn export_sanitize_value_handles_sensitive_and_serial_keys() {
        let mut value = serde_json::json!({
            "password": "hunter2",
            "device_serial": "R5CT1234567",
            "nested": {"serial": "emulator-5555", "path": "C:\\Users\\alice\\work\\app\\a.apk"}
        });
        let roots = vec![
            HostPathRoot::new("project", "<PROJECT>", r"C:\Users\alice\work\app"),
            HostPathRoot::new("home", "<HOME>", r"C:\Users\alice"),
        ];
        let stats = sanitize_export_value(
            &mut value,
            &Redactor::default(),
            &roots,
            &["R5CT1234567".to_string()],
            false,
        );
        assert_eq!(value["password"], "[REDACTED]");
        assert_eq!(value["device_serial"], "<DEVICE>");
        assert_eq!(value["nested"]["serial"], "<DEVICE>");
        assert_eq!(value["nested"]["path"], "<PROJECT>\\a.apk");
        assert_eq!(stats.counts.get("secret:key_value"), Some(&1));
        assert!(stats.counts.get("device_serial").copied().unwrap_or(0) >= 2);
    }

    #[test]
    fn export_residue_ignores_redacted_and_boolean_matches_only() {
        let redactor = Redactor::default();
        assert!(export_residue_findings("password=[REDACTED]", &redactor).is_empty());
        assert!(export_residue_findings("password=\"false\"", &redactor).is_empty());
        let findings = export_residue_findings("token=still-secret-123", &redactor);
        assert_eq!(findings.len(), 1);
        assert!(!findings[0].preview.contains("still-secret-123"));
    }

    #[test]
    fn export_sanitize_rewrites_bare_bearer_tokens() {
        let sanitized = sanitize_export_text(
            "header: Bearer abcdefghijklmnop tail",
            &Redactor::default(),
            &[],
            &[],
            false,
        );
        assert!(
            !sanitized.text.contains("abcdefghijklmnop"),
            "{}",
            sanitized.text
        );
        assert!(
            sanitized.text.contains("Bearer [REDACTED]"),
            "{}",
            sanitized.text
        );
        assert!(export_residue_findings(&sanitized.text, &Redactor::default()).is_empty());
    }
}
