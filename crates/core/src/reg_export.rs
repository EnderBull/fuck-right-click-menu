use crate::model::RegistryHive;
use crate::registry::{KeyTreeSnapshot, RegistryValue};
use crate::snapshot::RevertOp;

fn full_hive_name(hive: RegistryHive) -> &'static str {
    match hive {
        RegistryHive::Hkcr => "HKEY_CLASSES_ROOT",
        RegistryHive::Hkcu => "HKEY_CURRENT_USER",
        RegistryHive::Hklm => "HKEY_LOCAL_MACHINE",
    }
}

fn escape_reg_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '"' => out.push_str(r#"\""#),
            other => out.push(other),
        }
    }
    out
}

fn format_hex_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn encode_utf16le_nul(s: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity((s.len() + 1) * 2);
    for unit in s.encode_utf16().chain(std::iter::once(0u16)) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

fn format_reg_value_assignment(name: &str, value: &RegistryValue) -> String {
    let lhs = if name.is_empty() {
        "@".to_string()
    } else {
        format!("\"{}\"", escape_reg_string(name))
    };
    let rhs = match value {
        RegistryValue::Sz(s) => format!("\"{}\"", escape_reg_string(s)),
        RegistryValue::ExpandSz(s) => format!("hex(2):{}", format_hex_bytes(&encode_utf16le_nul(s))),
        RegistryValue::Dword(n) => format!("dword:{n:08x}"),
        RegistryValue::Qword(n) => {
            format!("hex(b):{}", format_hex_bytes(&n.to_le_bytes()))
        }
        RegistryValue::MultiSz(lines) => {
            let mut bytes = Vec::new();
            for line in lines {
                bytes.extend_from_slice(&encode_utf16le_nul(line));
            }
            bytes.extend_from_slice(&0u16.to_le_bytes());
            format!("hex(7):{}", format_hex_bytes(&bytes))
        }
        RegistryValue::Binary { reg_type, bytes } => {
            if *reg_type == 3 {
                format!("hex:{}", format_hex_bytes(bytes))
            } else {
                format!("hex({reg_type:x}):{}", format_hex_bytes(bytes))
            }
        }
    };
    format!("{lhs}={rhs}")
}

fn append_key_tree(out: &mut String, tree: &KeyTreeSnapshot) {
    out.push_str(&format!("[{}\\{}]\r\n", full_hive_name(tree.hive), tree.path));
    for (name, val) in &tree.values {
        out.push_str(&format_reg_value_assignment(name, val));
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    for child in tree.subkeys.values() {
        append_key_tree(out, child);
    }
}

/// Renders a standalone `Windows Registry Editor Version 5.00` `.reg` rollback script
/// corresponding to the given `RevertOp` sequence.
pub fn render_revert_reg_script(action_summary: &str, ops: &[RevertOp]) -> String {
    let mut out = String::new();
    out.push_str("Windows Registry Editor Version 5.00\r\n");
    out.push_str(&format!("; Fuck Right-Click Menu automatic backup: {action_summary}\r\n\r\n"));

    for op in ops.iter().rev() {
        match op {
            RevertOp::RestoreValue {
                hive,
                path,
                name,
                previous,
                key_existed_before,
            } => {
                if !key_existed_before && previous.is_none() {
                    out.push_str(&format!("[-{}\\{}]\r\n\r\n", full_hive_name(*hive), path));
                } else {
                    out.push_str(&format!("[{}\\{}]\r\n", full_hive_name(*hive), path));
                    match previous {
                        Some(val) => {
                            out.push_str(&format_reg_value_assignment(name, val));
                            out.push_str("\r\n\r\n");
                        }
                        None => {
                            let lhs = if name.is_empty() {
                                "@".to_string()
                            } else {
                                format!("\"{}\"", escape_reg_string(name))
                            };
                            out.push_str(&format!("{lhs}=-\r\n\r\n"));
                        }
                    }
                }
            }
            RevertOp::RestoreKeyTree {
                hive,
                path,
                previous,
            } => match previous {
                Some(tree) => append_key_tree(&mut out, tree),
                None => {
                    out.push_str(&format!("[-{}\\{}]\r\n\r\n", full_hive_name(*hive), path));
                }
            },
            RevertOp::RestoreFileHiddenAttr { path, was_hidden } => {
                out.push_str(&format!(
                    "; SendTo file attribute rollback (handled by app snapshot): {path} -> hidden={was_hidden}\r\n\r\n"
                ));
            }
            RevertOp::RestoreSendToFile {
                path,
                existed_before,
                ..
            } => {
                out.push_str(&format!(
                    "; SendTo file rollback (handled by app snapshot): {path} -> existed_before={existed_before}\r\n\r\n"
                ));
            }
        }
    }

    out
}
