use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use androidforge_adb::AdbClient;
use androidforge_core::error::{ErrorCode, ForgeError, Result};
use androidforge_core::util::{ensure_dir, is_valid_package_name, sha256_hex, write_atomic};
use androidforge_process::shell_quote;
use serde::{Deserialize, Serialize};

const MAX_STREAM_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppFileTransfer {
    pub package: String,
    pub direction: String,
    pub path: String,
    pub local_path: String,
    pub external: bool,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(default)]
    pub remote_size_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_sha256: Option<String>,
    #[serde(default)]
    pub remote_hash_verified: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrefsDump {
    pub name: String,
    pub xml: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppStateDump {
    pub package: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prefs: Vec<PrefsDump>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub databases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub datastore_files: Vec<String>,
    /// Parsed DataStore contents: preferences files decoded by key, other
    /// files as a generic protobuf wire dump. Bounded (5 files, 512 KiB each).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub datastore_parsed: Vec<serde_json::Value>,
}

#[cfg(test)]
mod pb_tests {
    use super::*;
    fn varint(mut v: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                break;
            }
            out.push(b | 0x80);
        }
        out
    }
    fn len_field(field: u64, bytes: &[u8]) -> Vec<u8> {
        let mut out = varint((field << 3) | 2);
        out.extend(varint(bytes.len() as u64));
        out.extend(bytes);
        out
    }
    #[test]
    fn parses_preferences_map_entries() {
        let pref_string = len_field(2, b"dark");
        let entry1 = [len_field(1, b"theme"), len_field(2, &pref_string)].concat();
        let mut pref_int = varint(3 << 3);
        pref_int.extend(varint(42));
        let entry2 = [len_field(1, b"count"), len_field(2, &pref_int)].concat();
        let top = [len_field(1, &entry1), len_field(1, &entry2)].concat();
        let parsed = parse_preferences_pb(&top).expect("preferences map");
        assert_eq!(
            parsed,
            vec![
                ("theme".to_string(), serde_json::json!("dark")),
                ("count".to_string(), serde_json::json!(42))
            ]
        );
    }
    #[test]
    fn generic_wire_dump_handles_garbage() {
        assert_eq!(generic_wire_dump(&[0xff, 0xff], 0).len(), 1);
    }
}

fn pb_varint(bytes: &[u8], pos: &mut usize) -> Option<u64> {
    let mut value: u64 = 0;
    let mut shift = 0u32;
    loop {
        let byte = *bytes.get(*pos)?;
        *pos += 1;
        value |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
}

enum PbVal {
    Varint(u64),
    Len(Vec<u8>),
    Fixed32(u32),
    Fixed64(u64),
}

fn pb_fields(bytes: &[u8]) -> Option<Vec<(u32, PbVal)>> {
    let mut fields = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let key = pb_varint(bytes, &mut pos)?;
        let field = (key >> 3) as u32;
        let wire = (key & 7) as u32;
        if field == 0 {
            return None;
        }
        let value = match wire {
            0 => PbVal::Varint(pb_varint(bytes, &mut pos)?),
            2 => {
                let len = pb_varint(bytes, &mut pos)? as usize;
                let end = pos.checked_add(len)?;
                if end > bytes.len() {
                    return None;
                }
                let slice = bytes[pos..end].to_vec();
                pos = end;
                PbVal::Len(slice)
            }
            5 => {
                if pos + 4 > bytes.len() {
                    return None;
                }
                let v = u32::from_le_bytes(bytes[pos..pos + 4].try_into().ok()?);
                pos += 4;
                PbVal::Fixed32(v)
            }
            1 => {
                if pos + 8 > bytes.len() {
                    return None;
                }
                let v = u64::from_le_bytes(bytes[pos..pos + 8].try_into().ok()?);
                pos += 8;
                PbVal::Fixed64(v)
            }
            _ => return None,
        };
        fields.push((field, value));
    }
    Some(fields)
}

/// Parse an androidx DataStore PreferencesMap (.preferences_pb) by wire format.
pub fn parse_preferences_pb(bytes: &[u8]) -> Option<Vec<(String, serde_json::Value)>> {
    let top = pb_fields(bytes)?;
    let mut entries = Vec::new();
    for (field, value) in &top {
        if *field != 1 {
            continue;
        }
        let PbVal::Len(entry_bytes) = value else {
            return None;
        };
        let entry_fields = pb_fields(entry_bytes)?;
        let mut key: Option<String> = None;
        let mut preference: Option<serde_json::Value> = None;
        for (efield, evalue) in &entry_fields {
            match (*efield, evalue) {
                (1, PbVal::Len(raw)) => key = String::from_utf8(raw.clone()).ok(),
                (2, PbVal::Len(raw)) => preference = parse_preference(raw),
                _ => {}
            }
        }
        entries.push((key?, preference?));
    }
    Some(entries)
}

fn parse_preference(bytes: &[u8]) -> Option<serde_json::Value> {
    let fields = pb_fields(bytes)?;
    for (field, value) in &fields {
        match (field, value) {
            (2, PbVal::Len(raw)) => {
                return Some(serde_json::Value::String(
                    String::from_utf8_lossy(raw).into_owned(),
                ));
            }
            (3, PbVal::Varint(v)) => return Some(serde_json::json!(*v as i32 as i64)),
            (4, PbVal::Varint(v)) => return Some(serde_json::json!(*v as i64)),
            (5, PbVal::Fixed32(bits)) => {
                return Some(serde_json::json!(f32::from_bits(*bits) as f64));
            }
            (6, PbVal::Fixed64(bits)) => return Some(serde_json::json!(f64::from_bits(*bits))),
            (7, PbVal::Varint(v)) => return Some(serde_json::json!(*v != 0)),
            (8, PbVal::Len(raw)) => {
                return Some(
                    serde_json::json!({"bytes_hex": raw.iter().map(|b| format!("{b:02x}")).collect::<String>()}),
                );
            }
            (9, PbVal::Len(raw)) => {
                let set_fields = pb_fields(raw)?;
                let strings: Vec<String> = set_fields
                    .iter()
                    .filter_map(|(f, v)| {
                        if *f == 1 {
                            let PbVal::Len(raw) = v else { return None };
                            String::from_utf8(raw.clone()).ok()
                        } else {
                            None
                        }
                    })
                    .collect();
                return Some(serde_json::Value::Array(
                    strings.into_iter().map(serde_json::Value::String).collect(),
                ));
            }
            _ => {}
        }
    }
    None
}

/// Generic protobuf wire dump (bounded recursion) for non-preferences files.
pub fn generic_wire_dump(bytes: &[u8], depth: usize) -> Vec<serde_json::Value> {
    let Some(fields) = pb_fields(bytes) else {
        return vec![serde_json::json!({"unparsed_bytes": bytes.len()})];
    };
    fields
        .iter()
        .take(50)
        .map(|(field, value)| match value {
            PbVal::Varint(v) => serde_json::json!({"field": field, "varint": v}),
            PbVal::Fixed32(v) => serde_json::json!({"field": field, "fixed32": v}),
            PbVal::Fixed64(v) => serde_json::json!({"field": field, "fixed64": v}),
            PbVal::Len(raw) => {
                if depth < 2 {
                    if raw.len() > 1
                        && let Ok(text) = std::str::from_utf8(raw)
                        && !text.is_empty()
                        && text.chars().all(|c| !c.is_control())
                    {
                        return serde_json::json!({"field": field, "string": text});
                    }
                    let nested = generic_wire_dump(raw, depth + 1);
                    if nested.len() == 1 && nested[0].get("unparsed_bytes").is_some() {
                        serde_json::json!({"field": field, "bytes": raw.len()})
                    } else {
                        serde_json::json!({"field": field, "message": nested})
                    }
                } else {
                    serde_json::json!({"field": field, "bytes": raw.len()})
                }
            }
        })
        .collect()
}

pub struct AppFiles {
    pub adb: AdbClient,
}

impl AppFiles {
    pub fn new(adb: AdbClient) -> Self {
        Self { adb }
    }

    pub async fn is_debuggable(&self, serial: &str, package: &str) -> Result<bool> {
        let output = self
            .adb
            .shell_args(
                serial,
                &["run-as".to_string(), package.to_string(), "id".to_string()],
                Some(Duration::from_secs(15)),
                Some(256 * 1024),
            )
            .await;
        match output {
            Ok(output) => {
                let text = format!("{}\n{}", output.stdout_text(), output.stderr_text());
                if text.to_ascii_lowercase().contains("not debuggable") {
                    return Ok(false);
                }
                Ok(output.success)
            }
            Err(error) => {
                let message = error.message().to_ascii_lowercase();
                if message.contains("not debuggable") {
                    Ok(false)
                } else if message.contains("unknown package") {
                    Err(ForgeError::new(
                        ErrorCode::PackageNotFound,
                        format!("package {package} is not installed"),
                    )
                    .device(serial.to_string()))
                } else {
                    Err(error)
                }
            }
        }
    }

    pub async fn push(
        &self,
        serial: &str,
        package: &str,
        local: &Path,
        remote: &str,
        external: bool,
    ) -> Result<AppFileTransfer> {
        require_package_name(package, serial)?;
        if !local.is_file() {
            return Err(ForgeError::new(
                ErrorCode::FileNotFound,
                format!("local file {} was not found", local.display()),
            ));
        }
        let relative = validate_relative(remote)?;
        let bytes = std::fs::read(local).map_err(|error| {
            ForgeError::new(
                ErrorCode::FileNotFound,
                format!("could not read {}: {error}", local.display()),
            )
        })?;
        if bytes.len() > MAX_STREAM_BYTES {
            return Err(ForgeError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "file is {} bytes; app-file streaming is capped at {} bytes",
                    bytes.len(),
                    MAX_STREAM_BYTES
                ),
            )
            .with_suggestion(
                "Use raw ADB push for very large files, or a fixture-specific transfer.",
            )
            .device(serial.to_string()));
        }
        let sha256 = sha256_hex(&bytes);
        let mut notes = Vec::new();
        let mut remote_size_verified = false;
        if external {
            let full = external_path(package, &relative);
            let parent = parent_remote(&full);
            self.adb
                .shell_args(
                    serial,
                    &["mkdir".to_string(), "-p".to_string(), parent],
                    Some(Duration::from_secs(15)),
                    None,
                )
                .await?;
            self.adb.push(serial, local, &full).await?;
            if let Some(size) = self.remote_size(serial, package, &relative, true).await {
                remote_size_verified = size == bytes.len() as u64;
                if !remote_size_verified {
                    return Err(ForgeError::new(
                        ErrorCode::CommandFailed,
                        format!("remote size {size} differs from local size {}", bytes.len()),
                    )
                    .with_suggestion("The push was truncated or corrupted; retry the transfer.")
                    .device(serial.to_string()));
                }
            }
            return Ok(AppFileTransfer {
                package: package.to_string(),
                direction: "push".to_string(),
                path: relative,
                local_path: local.to_string_lossy().into_owned(),
                external: true,
                size_bytes: bytes.len() as u64,
                sha256,
                remote_size_verified,
                remote_sha256: None,
                remote_hash_verified: false,
                notes,
            });
        }

        self.require_debuggable(serial, package).await?;
        let parent = parent_relative(&relative);
        if !parent.is_empty() {
            self.adb
                .shell_args(
                    serial,
                    &[
                        "run-as".to_string(),
                        package.to_string(),
                        "mkdir".to_string(),
                        "-p".to_string(),
                        parent,
                    ],
                    Some(Duration::from_secs(15)),
                    None,
                )
                .await?;
        }
        let script = format!("cat > {}", shell_quote(&relative));
        let output = self
            .adb
            .shell_args_with_stdin(
                serial,
                &[
                    "run-as".to_string(),
                    package.to_string(),
                    "sh".to_string(),
                    "-c".to_string(),
                    script,
                ],
                bytes.clone(),
                Some(Duration::from_secs(60)),
                Some(1024 * 1024),
            )
            .await?;
        if output.stdout_truncated || output.stderr_truncated {
            notes.push("transfer command output was truncated".to_string());
        }
        if let Some(size) = self.remote_size(serial, package, &relative, false).await {
            remote_size_verified = size == bytes.len() as u64;
            if !remote_size_verified {
                return Err(ForgeError::new(
                    ErrorCode::CommandFailed,
                    format!("remote size {size} differs from local size {}", bytes.len()),
                )
                .with_suggestion("The transfer was truncated or corrupted; retry the push.")
                .device(serial.to_string()));
            }
        }
        let readback = self
            .adb
            .exec_out_args(
                serial,
                &[
                    "run-as".to_string(),
                    package.to_string(),
                    "cat".to_string(),
                    relative.clone(),
                ],
                Some(Duration::from_secs(120)),
                Some(MAX_STREAM_BYTES),
            )
            .await;
        let mut remote_sha256 = None;
        let mut remote_hash_verified = false;
        match readback {
            Ok(output) if !output.stdout_truncated => {
                let digest = sha256_hex(&output.stdout);
                remote_hash_verified = digest == sha256;
                remote_sha256 = Some(digest.clone());
                if !remote_hash_verified {
                    return Err(ForgeError::new(
                        ErrorCode::CommandFailed,
                        "remote SHA-256 differs from the local file",
                    )
                    .with_context_string("remote_sha256", digest)
                    .device(serial.to_string()));
                }
            }
            Ok(_) => notes
                .push("remote SHA-256 read-back was truncated; checksum not verified".to_string()),
            Err(error) => notes.push(format!(
                "remote SHA-256 read-back failed: {}",
                error.message()
            )),
        }
        Ok(AppFileTransfer {
            package: package.to_string(),
            direction: "push".to_string(),
            path: relative,
            local_path: local.to_string_lossy().into_owned(),
            external: false,
            size_bytes: bytes.len() as u64,
            sha256,
            remote_size_verified,
            remote_sha256,
            remote_hash_verified,
            notes,
        })
    }

    pub async fn pull(
        &self,
        serial: &str,
        package: &str,
        remote: &str,
        local: &Path,
        external: bool,
    ) -> Result<AppFileTransfer> {
        require_package_name(package, serial)?;
        let relative = validate_relative(remote)?;
        if let Some(parent) = local.parent() {
            ensure_dir(parent)?;
        }
        let (bytes, external_used, notes) = if external {
            let full = external_path(package, &relative);
            self.adb.pull(serial, &full, local).await?;
            let bytes = std::fs::read(local).map_err(|error| {
                ForgeError::new(
                    ErrorCode::FileNotFound,
                    format!("could not read pulled file {}: {error}", local.display()),
                )
            })?;
            (bytes, true, Vec::new())
        } else {
            self.require_debuggable(serial, package).await?;
            let output = self
                .adb
                .exec_out_args(
                    serial,
                    &[
                        "run-as".to_string(),
                        package.to_string(),
                        "cat".to_string(),
                        relative.clone(),
                    ],
                    Some(Duration::from_secs(120)),
                    Some(MAX_STREAM_BYTES),
                )
                .await
                .map_err(|error| map_pull_error(error, package, &relative, serial))?;
            if output.stdout_truncated {
                return Err(ForgeError::new(
                    ErrorCode::CommandFailed,
                    format!(
                        "file {relative} exceeded the {} byte capture limit",
                        MAX_STREAM_BYTES
                    ),
                )
                .with_suggestion("Use raw ADB or a fixture-specific transfer for very large files.")
                .device(serial.to_string()));
            }
            (output.stdout, false, Vec::new())
        };
        write_atomic(local, &bytes)?;
        let sha256 = sha256_hex(&bytes);
        Ok(AppFileTransfer {
            package: package.to_string(),
            direction: "pull".to_string(),
            path: relative,
            local_path: local.to_string_lossy().into_owned(),
            external: external_used,
            size_bytes: bytes.len() as u64,
            sha256,
            remote_size_verified: false,
            remote_sha256: None,
            remote_hash_verified: false,
            notes,
        })
    }

    /// Dump debuggable app-private state listings for diagnostics: shared_prefs
    /// XML contents plus database/datastore file names (no parsing of either).
    pub async fn dump_state(&self, serial: &str, package: &str) -> Result<AppStateDump> {
        self.require_debuggable(serial, package).await?;
        let list_dir = |dir: String| {
            let adb = self.adb.clone();
            let serial_owned = serial.to_string();
            let package_owned = package.to_string();
            async move {
                let output = adb
                    .shell_args(
                        &serial_owned,
                        &["run-as".to_string(), package_owned, "ls".to_string(), dir],
                        Some(Duration::from_secs(20)),
                        Some(256 * 1024),
                    )
                    .await;
                match output {
                    Ok(o) => o
                        .stdout_text()
                        .lines()
                        .map(|l| l.trim().to_string())
                        .filter(|l| !l.is_empty())
                        .collect::<Vec<_>>(),
                    Err(_) => Vec::new(),
                }
            }
        };
        let pref_names = list_dir("shared_prefs".to_string()).await;
        let mut prefs = Vec::new();
        for name in pref_names {
            if name.contains('/') || !name.ends_with(".xml") {
                continue;
            }
            let output = self
                .adb
                .shell_args(
                    serial,
                    &[
                        "run-as".to_string(),
                        package.to_string(),
                        "cat".to_string(),
                        format!("shared_prefs/{name}"),
                    ],
                    Some(Duration::from_secs(20)),
                    Some(256 * 1024),
                )
                .await;
            if let Ok(output) = output {
                prefs.push(PrefsDump {
                    name,
                    xml: output.stdout_text(),
                });
            }
            if prefs.len() >= 20 {
                break;
            }
        }
        let databases = list_dir("databases".to_string()).await;
        let datastore_files = list_dir("files/datastore".to_string()).await;
        let mut datastore_parsed = Vec::new();
        for name in datastore_files.iter().take(5) {
            if name.contains('/') || name.contains('\\') {
                continue;
            }
            let output = self
                .adb
                .exec_out_args(
                    serial,
                    &[
                        "run-as".to_string(),
                        package.to_string(),
                        "cat".to_string(),
                        format!("files/datastore/{name}"),
                    ],
                    Some(Duration::from_secs(20)),
                    Some(512 * 1024),
                )
                .await;
            let Ok(output) = output else { continue };
            if output.stdout_truncated {
                datastore_parsed.push(serde_json::json!({"file": name, "truncated": true}));
                continue;
            }
            if name.ends_with(".preferences_pb") {
                match parse_preferences_pb(&output.stdout) {
                    Some(entries) => datastore_parsed.push(serde_json::json!({"file": name, "kind": "preferences", "entries": entries})),
                    None => datastore_parsed.push(serde_json::json!({"file": name, "kind": "generic", "wire": generic_wire_dump(&output.stdout, 0)})),
                }
            } else {
                datastore_parsed.push(serde_json::json!({"file": name, "kind": "generic", "wire": generic_wire_dump(&output.stdout, 0)}));
            }
        }
        Ok(AppStateDump {
            package: package.to_string(),
            prefs,
            databases,
            datastore_files,
            datastore_parsed,
        })
    }

    pub async fn backup_data(
        &self,
        serial: &str,
        package: &str,
        local: &Path,
    ) -> Result<AppFileTransfer> {
        require_package_name(package, serial)?;
        self.require_debuggable(serial, package).await?;
        let data_dir = format!("/data/data/{package}");
        let output = self
            .adb
            .exec_out_args(
                serial,
                &[
                    "run-as".to_string(),
                    package.to_string(),
                    "tar".to_string(),
                    "-C".to_string(),
                    data_dir.clone(),
                    "-cf".to_string(),
                    "-".to_string(),
                    ".".to_string(),
                ],
                Some(Duration::from_secs(300)),
                Some(MAX_STREAM_BYTES),
            )
            .await
            .map_err(|error| map_tar_error(error, package, serial))?;
        if output.stdout_truncated {
            return Err(ForgeError::new(
                ErrorCode::CommandFailed,
                format!("app data backup exceeded the {} byte capture limit", MAX_STREAM_BYTES),
            )
            .with_suggestion("Use a fixture-specific backup method or increase the limit in a future AndroidForge build.")
            .device(serial.to_string()));
        }
        if let Some(parent) = local.parent() {
            ensure_dir(parent)?;
        }
        write_atomic(local, &output.stdout)?;
        let sha256 = sha256_hex(&output.stdout);
        Ok(AppFileTransfer {
            package: package.to_string(),
            direction: "backup".to_string(),
            path: data_dir,
            local_path: local.to_string_lossy().into_owned(),
            external: false,
            size_bytes: output.stdout.len() as u64,
            sha256,
            remote_size_verified: false,
            remote_sha256: None,
            remote_hash_verified: false,
            notes: vec![
                "backup uses `run-as` and `tar` and requires a debuggable application".to_string(),
            ],
        })
    }

    pub async fn restore_data(
        &self,
        serial: &str,
        package: &str,
        local: &Path,
    ) -> Result<AppFileTransfer> {
        require_package_name(package, serial)?;
        self.require_debuggable(serial, package).await?;
        let bytes = std::fs::read(local).map_err(|error| {
            ForgeError::new(
                ErrorCode::FileNotFound,
                format!("could not read backup {}: {error}", local.display()),
            )
        })?;
        if bytes.len() > MAX_STREAM_BYTES {
            return Err(ForgeError::new(
                ErrorCode::InvalidArgument,
                "backup exceeds the stream limit".to_string(),
            ));
        }
        validate_backup_tar(&bytes, package, serial)?;
        let data_dir = format!("/data/data/{package}");
        self.adb
            .shell_args_with_stdin(
                serial,
                &[
                    "run-as".to_string(),
                    package.to_string(),
                    "tar".to_string(),
                    "-xf".to_string(),
                    "-".to_string(),
                    "-C".to_string(),
                    data_dir.clone(),
                ],
                bytes.clone(),
                Some(Duration::from_secs(300)),
                Some(4 * 1024 * 1024),
            )
            .await
            .map_err(|error| map_tar_error(error, package, serial))?;
        let sha256 = sha256_hex(&bytes);
        Ok(AppFileTransfer {
            package: package.to_string(),
            direction: "restore".to_string(),
            path: data_dir,
            local_path: local.to_string_lossy().into_owned(),
            external: false,
            size_bytes: bytes.len() as u64,
            sha256,
            remote_size_verified: false,
            remote_sha256: None,
            remote_hash_verified: false,
            notes: vec![
                "restore overlays files from the backup; it does not clear existing data first"
                    .to_string(),
            ],
        })
    }

    async fn require_debuggable(&self, serial: &str, package: &str) -> Result<()> {
        if self.is_debuggable(serial, package).await? {
            Ok(())
        } else {
            Err(ForgeError::new(
                ErrorCode::AppNotDebuggable,
                format!("package {package} is not debuggable; app-private files are inaccessible"),
            )
            .with_suggestion("Build and install a debuggable APK for app-private file access.")
            .with_suggestion("External app files can be used with --external.")
            .with_suggestion("AndroidForge never roots a device or modifies system partitions.")
            .device(serial.to_string()))
        }
    }

    async fn remote_size(
        &self,
        serial: &str,
        package: &str,
        relative: &str,
        external: bool,
    ) -> Option<u64> {
        let args = if external {
            vec![
                "stat".to_string(),
                "-c".to_string(),
                "%s".to_string(),
                external_path(package, relative),
            ]
        } else {
            vec![
                "run-as".to_string(),
                package.to_string(),
                "stat".to_string(),
                "-c".to_string(),
                "%s".to_string(),
                relative.to_string(),
            ]
        };
        self.adb
            .shell_args(serial, &args, Some(Duration::from_secs(10)), None)
            .await
            .ok()
            .and_then(|output| output.stdout_text().trim().parse::<u64>().ok())
    }
}

fn require_package_name(package: &str, serial: &str) -> Result<()> {
    if is_valid_package_name(package) {
        return Ok(());
    }
    Err(ForgeError::new(
        ErrorCode::InvalidArgument,
        format!("'{package}' is not a valid Android package name"),
    )
    .with_suggestion("Use a name like com.example.app; separators and '..' are not allowed.")
    .device(serial.to_string()))
}

fn validate_backup_tar(bytes: &[u8], package: &str, serial: &str) -> Result<()> {
    let mut archive = tar::Archive::new(std::io::Cursor::new(bytes));
    let entries = archive.entries().map_err(|error| {
        ForgeError::new(
            ErrorCode::InvalidArgument,
            format!("backup is not a valid tar archive: {error}"),
        )
        .with_suggestion("Create the archive with `androidforge app data export`.")
        .device(serial.to_string())
    })?;
    let mut count = 0u32;
    for entry in entries {
        count += 1;
        if count > 100_000 {
            return Err(ForgeError::new(
                ErrorCode::InvalidArgument,
                "backup tar has an unexpected number of entries",
            )
            .device(serial.to_string()));
        }
        let entry = entry.map_err(|error| {
            ForgeError::new(
                ErrorCode::InvalidArgument,
                format!("could not read backup tar entry: {error}"),
            )
            .device(serial.to_string())
        })?;
        let kind = entry.header().entry_type();
        let link = kind.is_symlink() || kind.is_hard_link();
        if !(kind.is_file() || kind.is_dir() || link) {
            return Err(ForgeError::new(
                ErrorCode::InvalidArgument,
                format!("backup tar for {package} contains a non-regular entry"),
            )
            .with_suggestion(
                "Only files, directories and safe links are allowed; devices are rejected.",
            )
            .device(serial.to_string()));
        }
        if link {
            let target = entry.link_name().ok().flatten();
            let unsafe_target = target
                .as_deref()
                .map(|target| {
                    target.as_os_str().is_empty()
                        || target.components().any(|component| {
                            matches!(
                                component,
                                Component::ParentDir | Component::RootDir | Component::Prefix(_)
                            )
                        })
                })
                .unwrap_or(true);
            if unsafe_target {
                return Err(ForgeError::new(
                    ErrorCode::InvalidArgument,
                    "backup tar contains an unsafe link target",
                )
                .with_suggestion("Use an archive produced by `androidforge app data export`.")
                .device(serial.to_string()));
            }
        }
        let path = entry.path().map_err(|error| {
            ForgeError::new(
                ErrorCode::InvalidArgument,
                format!("could not read backup tar path: {error}"),
            )
            .device(serial.to_string())
        })?;
        if path.as_os_str().is_empty()
            || path.components().any(|component| {
                matches!(
                    component,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err(ForgeError::new(
                ErrorCode::InvalidArgument,
                "backup tar contains an absolute or parent path",
            )
            .with_suggestion("Use an archive produced by `androidforge app data export`.")
            .device(serial.to_string()));
        }
    }
    Ok(())
}

fn validate_relative(remote: &str) -> Result<String> {
    let relative = remote.replace('\\', "/");
    if relative.chars().any(char::is_control) {
        return Err(ForgeError::invalid_argument(
            "app file paths may not contain control characters",
        ));
    }
    let path = Path::new(&relative);
    if path.is_absolute() {
        return Err(ForgeError::invalid_argument(
            "app file paths must be relative to the app's data directory (for example files/state.json)",
        ));
    }
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ForgeError::invalid_argument(
                    "app file paths may not contain '..' or absolute prefixes",
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(ForgeError::invalid_argument(
            "app file path cannot be empty",
        ));
    }
    Ok(clean.to_string_lossy().replace('\\', "/"))
}

fn parent_relative(relative: &str) -> String {
    Path::new(relative)
        .parent()
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default()
}

fn parent_remote(full: &str) -> String {
    Path::new(full)
        .parent()
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|| "/sdcard".to_string())
}

fn external_path(package: &str, relative: &str) -> String {
    format!("/sdcard/Android/data/{package}/files/{relative}")
}

fn map_pull_error(error: ForgeError, package: &str, path: &str, serial: &str) -> ForgeError {
    let text = error
        .body()
        .context
        .values()
        .map(|value| value.to_string())
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_lowercase();
    if text.contains("no such file") || text.contains("not found") {
        ForgeError::new(
            ErrorCode::FileNotFound,
            format!("app-private file {path} was not found in {package}"),
        )
        .with_suggestion("Inspect the app's data directory or run a fixture that creates the file.")
        .device(serial.to_string())
    } else if text.contains("not debuggable") {
        ForgeError::new(
            ErrorCode::AppNotDebuggable,
            format!("package {package} is not debuggable"),
        )
        .with_suggestion("Use a debuggable build or --external for app external files.")
        .device(serial.to_string())
    } else if text.contains("permission denied") {
        ForgeError::new(
            ErrorCode::PermissionDenied,
            format!("permission denied while reading {path} from {package}"),
        )
        .with_suggestion("Verify that the path is inside the app's private data directory.")
        .device(serial.to_string())
    } else {
        error
    }
}

fn map_tar_error(error: ForgeError, package: &str, serial: &str) -> ForgeError {
    let text = error
        .body()
        .context
        .values()
        .map(|value| value.to_string())
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_lowercase();
    if text.contains("tar: not found") || text.contains("inaccessible or not found") {
        ForgeError::new(
            ErrorCode::UnsupportedOperation,
            format!("the device does not provide tar for app data access in {package}"),
        )
        .with_suggestion("Use a project fixture with a supported backup mechanism instead.")
        .device(serial.to_string())
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_relative_app_paths() {
        assert_eq!(
            validate_relative("files/state.json").unwrap(),
            "files/state.json"
        );
        assert_eq!(
            validate_relative("./files/state.json").unwrap(),
            "files/state.json"
        );
        assert!(validate_relative("../secret").is_err());
        assert!(validate_relative("/data/data/com.example").is_err());
        assert!(validate_relative("files/line\nbreak").is_err());
    }
}
