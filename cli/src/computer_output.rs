use crate::{table_cell, text, ShowFormat};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::{collections::HashSet, io::IsTerminal};

// Translate known server messages without rewriting identifiers, paths, or user data.
pub(super) fn server_error(message: &str) -> &str {
    match message {
        "sandbox not found" => "computer not found",
        "expected a sandbox UUID or hexadecimal prefix" => "expected a computer ID or unique hexadecimal prefix",
        "sandbox prefix is ambiguous; use the full UUID" => {
            "computer ID prefix is ambiguous. Use the full ID"
        }
        "sandbox is not available for execution" => "computer is not available for execution",
        "sandbox is not available" => "computer is not available",
        "sandbox has expired" => "computer has expired",
        "sandbox lifetime must be between 1 and 86400 seconds" => {
            "computer lifetime must be between 1 and 86400 seconds"
        }
        "sandbox operation failed" => "computer operation failed",
        "Sandbox terminal disconnected; reconnect with /magic" => {
            "Computer terminal disconnected. Reconnect with /magic"
        }
        "Sandbox could not connect its terminal; check MAGICMTN_WORKSPACE_SERVER_URL, outbound HTTPS and sandbox runtime availability" => {
            "Computer could not connect its terminal. Check MAGICMTN_WORKSPACE_SERVER_URL, outbound HTTPS and runtime availability"
        }
        "sandbox creation requires an image reference" => "creating a computer requires an image reference",
        "prepared image does not match sandbox binding" => "prepared image does not match the computer's connection",
        "Sandbox limit reached; end an active sandbox or try again later" => {
            "Computer limit reached. Terminate an active computer or try again later"
        }
        "Execution outcome uncertain; inspect the sandbox before retrying a command that changes state" => {
            "Execution outcome uncertain. Inspect the computer before retrying a command that changes state"
        }
        _ => message,
    }
}

// Server records can include the connection manifest, its pin, and native resource IDs.
// Keep these out of computer output, including JSON.
fn omit_provider_details(record: &mut Value) {
    let metadata = &record["metadata"];
    let name = [
        &metadata["_magicmtn_connection"]["pin"]["name"],
        &metadata["_magicmtn_provider"]["name"],
        &metadata["provider"],
        &metadata["provider_name"],
        &record["provider"],
        &record["provider_name"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find(|name| !name.is_empty())
    .map(str::to_ascii_lowercase);

    remove_provider_fields(record, name.as_deref());
}

fn remove_provider_fields(value: &mut Value, name: Option<&str>) {
    match value {
        Value::Object(fields) => {
            fields.retain(|key, _| {
                !matches!(
                    key.as_str(),
                    "provider"
                        | "_magicmtn_connection"
                        | "_magicmtn_provider"
                        | "_magicmtn_prepared_resource"
                ) && !key.starts_with("provider_")
            });
            for (key, child) in fields {
                if !matches!(key.as_str(), "id" | "status") && !key.ends_with("_id") {
                    remove_provider_fields(child, name);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                remove_provider_fields(item, name);
            }
        }
        Value::String(message) => {
            let Some(name) = name else { return };
            // Match complete names in diagnostics and references, preserving ordinary
            // words. Work backwards so replacements leave earlier byte offsets valid.
            let lower = message.to_ascii_lowercase();
            for (start, _) in lower.rmatch_indices(name) {
                let end = start + name.len();
                if !lower[..start].ends_with(char::is_alphanumeric)
                    && !lower[end..].starts_with(char::is_alphanumeric)
                {
                    message.replace_range(start..end, "[provider]");
                }
            }
        }
        _ => {}
    }
}

pub(super) fn list(records: &mut [Value], all: bool, format: ShowFormat) -> serde_json::Result<()> {
    for record in records.iter_mut() {
        omit_provider_details(record);
    }
    let visible = records
        .iter()
        .filter(|item| all || item["status"] == "running");
    match format {
        ShowFormat::Json => {
            let items: Vec<_> = visible.collect();
            println!("{}", serde_json::to_string_pretty(&items)?);
        }
        ShowFormat::Human if std::io::stdout().is_terminal() => {
            print_terminal_list(visible, unique_id_width(records));
        }
        ShowFormat::Human => print_piped_list(visible),
    }
    Ok(())
}

fn print_piped_list<'a>(visible: impl Iterator<Item = &'a Value>) {
    // Keep the original columns and spacing for scripts.
    println!(
        "{:<36} | {:<12} | {:<20} | {:<16} | created",
        "id", "state", "notes", "image"
    );
    for item in visible {
        println!(
            "{:<36} | {:<12} | {:<20} | {:<16} | {}",
            text(item, "id"),
            text(item, "status"),
            table_cell(text(item, "notes"), 20),
            table_cell(image_reference(item), 16),
            text(item, "created_at")
                .get(..19)
                .unwrap_or_else(|| text(item, "created_at"))
        );
    }
}

// The server matches prefixes against every computer, including hidden ones.
fn unique_id_width(records: &[Value]) -> usize {
    let mut prefixes = HashSet::with_capacity(records.len());
    for width in 8..36 {
        prefixes.clear();
        if records.iter().all(|record| {
            let id = text(record, "id");
            prefixes.insert(id.get(..width).unwrap_or(id))
        }) {
            return width;
        }
    }
    36
}

fn image_reference(record: &Value) -> &str {
    text(record, "template").trim_prefix("image:")
}

fn image_name(record: &Value) -> &str {
    let image = image_reference(record);
    let image = image.split_once('@').map_or(image, |(name, _)| name);
    image.rsplit_once('/').map_or(image, |(_, name)| name)
}

fn age(item: &Value, now_ms: i64) -> Option<String> {
    let created = item["create_time_ms"].as_i64().or_else(|| {
        DateTime::parse_from_rfc3339(text(item, "created_at"))
            .ok()
            .map(|time| time.timestamp_millis())
    })?;
    let seconds = now_ms.saturating_sub(created).max(0) / 1000;
    Some(match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        3600..86400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86400),
    })
}

fn print_terminal_list<'a>(items: impl Iterator<Item = &'a Value>, id_width: usize) {
    let now_ms = Utc::now().timestamp_millis();
    let mut rows = vec![["ID", "STATE", "NOTES", "IMAGE", "AGE"].map(str::to_owned)];
    for item in items {
        let id = text(item, "id");
        rows.push([
            id.get(..id_width).unwrap_or(id).to_owned(),
            text(item, "status").to_owned(),
            table_cell(text(item, "notes"), 24),
            table_cell(image_name(item), 24),
            age(item, now_ms).unwrap_or_else(|| "-".to_owned()),
        ]);
    }

    let width = |column: usize| {
        rows.iter()
            .map(|row| row[column].chars().count())
            .max()
            .unwrap_or(0)
    };
    let [ids, states, notes, images] = [0, 1, 2, 3].map(width);
    for [id, state, note, image, age] in rows {
        println!("{id:<ids$}  {state:<states$}  {note:<notes$}  {image:<images$}  {age}");
    }
}

pub(super) fn show(mut record: Value, format: ShowFormat) -> serde_json::Result<()> {
    omit_provider_details(&mut record);
    match format {
        ShowFormat::Json => println!("{}", serde_json::to_string_pretty(&record)?),
        ShowFormat::Human if std::io::stdout().is_terminal() => print_terminal_details(&record),
        ShowFormat::Human => print_piped_details(&record),
    }
    Ok(())
}

fn print_terminal_details(record: &Value) {
    let age = age(record, Utc::now().timestamp_millis());
    let error = match text(record, "runtime_error") {
        "" => text(record, "failure_reason"),
        error => error,
    };
    let shutdown_reason = match text(record, "shutdown_reason") {
        "sandbox_ttl_expired" => "computer lifetime expired",
        reason => reason,
    };
    let fields = [
        ("ID", text(record, "id")),
        ("Status", text(record, "status")),
        ("Notes", text(record, "notes")),
        ("Image", image_name(record)),
        ("Age", age.as_deref().unwrap_or_default()),
        ("Error", server_error(error)),
        ("Shut down", shutdown_reason),
    ];
    let visible = fields
        .into_iter()
        .filter(|(_, value)| !value.trim().is_empty());
    let width = visible
        .clone()
        .map(|(label, _)| label.len())
        .max()
        .unwrap_or(0);
    for (label, value) in visible {
        let value = value.replace(char::is_control, " ");
        println!("{label:<width$}  {value}");
    }
}

fn print_piped_details(record: &Value) {
    for key in ["id", "status", "image", "notes", "created_at"] {
        let value = if key == "image" {
            image_reference(record)
        } else {
            text(record, key)
        };
        println!("{key:<12} {value}");
    }
    for key in [
        "runtime_state",
        "runtime_checked_at",
        "runtime_error",
        "shutdown_reason",
    ] {
        if !record[key].is_null() {
            println!("{key:<18} {}", text(record, key));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn computer_errors_preserve_unrecognized_server_details() {
        assert_eq!(server_error("sandbox not found"), "computer not found");
        assert_eq!(
            server_error("sandbox prefix is ambiguous; use the full UUID"),
            "computer ID prefix is ambiguous. Use the full ID"
        );
        let message = "missing sandbox_id in sandbox_create";
        assert_eq!(server_error(message), message);
    }

    #[test]
    fn ages_use_the_largest_whole_unit_and_handle_clock_skew() {
        let item = json!({"create_time_ms": 1000});
        for (seconds, expected) in [
            (-1, "0s"),
            (59, "59s"),
            (60, "1m"),
            (3599, "59m"),
            (3600, "1h"),
            (86400, "1d"),
        ] {
            assert_eq!(age(&item, 1000 + seconds * 1000).as_deref(), Some(expected));
        }
    }

    #[test]
    fn ages_fall_back_to_the_server_timestamp() {
        let item = json!({"create_time_ms": null, "created_at": "1970-01-01T01:00:01+01:00"});
        assert_eq!(age(&item, 121_000).as_deref(), Some("2m"));
        assert_eq!(age(&json!({}), 121_000), None);
    }

    #[test]
    fn provider_names_are_hidden_without_changing_ids_or_parts_of_words() {
        let mut record = json!({
            "id": "1a2b3c4d-abcd-4111-8111-111111111111",
            "runtime_error": "ABCD unavailable. See abcd.example.test or abcdef.",
            "metadata": {"provider": "abcd", "details": [{"provider_name": "abcd"}]}
        });
        omit_provider_details(&mut record);
        assert_eq!(record["id"], "1a2b3c4d-abcd-4111-8111-111111111111");
        assert_eq!(
            record["runtime_error"],
            "[provider] unavailable. See [provider].example.test or abcdef."
        );
        assert_eq!(record["metadata"], json!({"details": [{}]}));
    }
}
