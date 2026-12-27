use crate::protection::normalize_clsid;

/// Parsed Windows 11 modern context menu declaration from `AppxManifest.xml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestContextVerb {
    pub item_type: String,
    pub verb_id: String,
    pub clsid: String,
}

/// Extracts `<FileExplorerContextMenus>` `<ItemType Type="...">` `<Verb Id="..." Clsid="..." />`
/// declarations from an `AppxManifest.xml` document without requiring a heavy XML dependency.
pub fn parse_appx_context_menus(xml: &str) -> Vec<ManifestContextVerb> {
    let mut results = Vec::new();
    let lower = xml.to_ascii_lowercase();

    let mut search_from = 0usize;
    while let Some(block_start_rel) = lower[search_from..].find("fileexplorercontextmenus") {
        // Ensure this is an opening tag, not closing or attribute name
        let abs_pos = search_from + block_start_rel;
        let tag_open = match xml[..abs_pos].rfind('<') {
            Some(pos) => pos,
            None => {
                search_from = abs_pos + 24;
                continue;
            }
        };
        let tag_prefix = &xml[tag_open + 1..abs_pos];
        if tag_prefix.starts_with('/') || (!tag_prefix.is_empty() && !tag_prefix.ends_with(':')) {
            search_from = abs_pos + 24;
            continue;
        }
        let open_end = match xml[abs_pos..].find('>') {
            Some(rel) => abs_pos + rel + 1,
            None => break,
        };
        if xml[tag_open..open_end].ends_with("/>") {
            search_from = open_end;
            continue;
        }
        // Find matching closing tag </...FileExplorerContextMenus>
        let close_start = match find_closing_tag(&lower, open_end, "fileexplorercontextmenus") {
            Some(pos) => pos,
            None => break,
        };
        let inner = &xml[open_end..close_start];
        parse_inner_menu_block(inner, &mut results);
        search_from = close_start + 24;
    }

    results
}

/// Extracts the application logo relative path (e.g. `Assets\Square44x44Logo.png`)
/// from an `AppxManifest.xml` document so Win11 modern menu items can display authentic app icons.
pub fn parse_appx_logo_path(xml: &str) -> Option<String> {
    let mut pos = 0usize;
    let bytes = xml.as_bytes();
    let mut fallback_logo: Option<String> = None;

    while pos < bytes.len() {
        let Some(rel_lt) = xml[pos..].find('<') else {
            break;
        };
        let lt = pos + rel_lt;
        let Some(rel_gt) = xml[lt..].find('>') else {
            break;
        };
        let gt = lt + rel_gt;
        let tag = xml[lt + 1..gt].trim();
        pos = gt + 1;

        if tag.is_empty() || tag.starts_with('!') || tag.starts_with('?') || tag.starts_with('/') {
            continue;
        }
        let tag_no_slash = tag.trim_end_matches('/').trim();
        let (full_name, attr_str) = match tag_no_slash.find(char::is_whitespace) {
            Some(idx) => (&tag_no_slash[..idx], &tag_no_slash[idx..]),
            None => (tag_no_slash, ""),
        };
        let local_name = full_name.rsplit(':').next().unwrap_or(full_name);

        if local_name.eq_ignore_ascii_case("visualelements") {
            for attr in ["square44x44logo", "square150x150logo", "logo"] {
                if let Some(val) = extract_attr(attr_str, attr) {
                    let trimmed = val.trim();
                    if !trimmed.is_empty() {
                        return Some(trimmed.to_string());
                    }
                }
            }
        } else if local_name.eq_ignore_ascii_case("logo") && fallback_logo.is_none() {
            if let Some(close_rel) = xml[pos..].find('<') {
                let text = xml[pos..pos + close_rel].trim();
                if !text.is_empty() {
                    fallback_logo = Some(text.to_string());
                }
            }
        }
    }

    fallback_logo
}

fn find_closing_tag(lower_xml: &str, start: usize, local_name: &str) -> Option<usize> {
    let mut pos = start;
    while let Some(rel) = lower_xml[pos..].find("</") {
        let abs = pos + rel;
        let after = &lower_xml[abs + 2..];
        let end = after.find('>')?;
        let tag_name = after[..end].trim();
        let stripped = tag_name.rsplit(':').next().unwrap_or(tag_name);
        if stripped == local_name {
            return Some(abs);
        }
        pos = abs + 2 + end + 1;
    }
    None
}

fn parse_inner_menu_block(block: &str, out: &mut Vec<ManifestContextVerb>) {
    let mut current_item_type = "*".to_string();
    let mut pos = 0usize;
    let bytes = block.as_bytes();

    while pos < bytes.len() {
        let Some(rel_lt) = block[pos..].find('<') else {
            break;
        };
        let lt = pos + rel_lt;
        let Some(rel_gt) = block[lt..].find('>') else {
            break;
        };
        let gt = lt + rel_gt;
        let tag = block[lt + 1..gt].trim();
        pos = gt + 1;

        if tag.is_empty() || tag.starts_with('!') || tag.starts_with('?') {
            continue;
        }

        if let Some(close_name) = tag.strip_prefix('/') {
            let local = close_name
                .split_whitespace()
                .next()
                .unwrap_or("")
                .rsplit(':')
                .next()
                .unwrap_or("");
            if local.eq_ignore_ascii_case("itemtype") {
                current_item_type = "*".to_string();
            }
            continue;
        }

        let tag_no_slash = tag.trim_end_matches('/').trim();
        let (full_name, attr_str) = match tag_no_slash.find(char::is_whitespace) {
            Some(idx) => (&tag_no_slash[..idx], &tag_no_slash[idx..]),
            None => (tag_no_slash, ""),
        };
        let local_name = full_name.rsplit(':').next().unwrap_or(full_name);

        if local_name.eq_ignore_ascii_case("itemtype") {
            if let Some(t) = extract_attr(attr_str, "type") {
                current_item_type = t;
            }
        } else if local_name.eq_ignore_ascii_case("verb") {
            let clsid_raw = extract_attr(attr_str, "clsid");
            let verb_id = extract_attr(attr_str, "id").unwrap_or_default();
            if let Some(clsid) = clsid_raw.as_deref().and_then(normalize_clsid) {
                out.push(ManifestContextVerb {
                    item_type: current_item_type.clone(),
                    verb_id,
                    clsid,
                });
            }
        }
    }
}

fn extract_attr(attrs: &str, wanted: &str) -> Option<String> {
    let mut rest = attrs;
    while !rest.is_empty() {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let eq_pos = rest.find('=')?;
        let name = rest[..eq_pos].trim();
        let after_eq = rest[eq_pos + 1..].trim_start();
        let quote = after_eq.chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let val_rest = &after_eq[1..];
        let end_quote = val_rest.find(quote)?;
        let value = &val_rest[..end_quote];
        let local_attr = name.rsplit(':').next().unwrap_or(name);
        if local_attr.eq_ignore_ascii_case(wanted) {
            return Some(value.to_string());
        }
        rest = &val_rest[end_quote + 1..];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_namespaced_windows11_context_menu_manifest() {
        let xml = r#"
        <Package xmlns:desktop4="http://schemas.microsoft.com/appx/manifest/desktop/windows10/4"
                 xmlns:desktop5="http://schemas.microsoft.com/appx/manifest/desktop/windows10/5">
          <Applications>
            <Application Id="App">
              <Extensions>
                <desktop4:Extension Category="windows.fileExplorerContextMenus">
                  <desktop4:FileExplorerContextMenus>
                    <desktop5:ItemType Type="*">
                      <desktop5:Verb Id="OpenWithBandi" Clsid="0002dead-9bf7-4cfa-8a5c-de8679340001" />
                    </desktop5:ItemType>
                    <desktop5:ItemType Type="Directory\Background">
                      <desktop5:Verb Id="OpenTerminalHere" Clsid="{9F156763-7844-4DC4-B2B1-901F640F5155}" />
                    </desktop5:ItemType>
                  </desktop4:FileExplorerContextMenus>
                </desktop4:Extension>
              </Extensions>
            </Application>
          </Applications>
        </Package>
        "#;

        let verbs = parse_appx_context_menus(xml);
        assert_eq!(verbs.len(), 2);
        assert_eq!(verbs[0].item_type, "*");
        assert_eq!(verbs[0].verb_id, "OpenWithBandi");
        assert_eq!(verbs[0].clsid, "{0002DEAD-9BF7-4CFA-8A5C-DE8679340001}");
        assert_eq!(verbs[1].item_type, "Directory\\Background");
        assert_eq!(verbs[1].verb_id, "OpenTerminalHere");
        assert_eq!(verbs[1].clsid, "{9F156763-7844-4DC4-B2B1-901F640F5155}");
    }

    #[test]
    fn parses_appx_visual_elements_logo_path() {
        let xml = r#"
        <Package xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10">
          <Properties><Logo>Assets\StoreLogo.png</Logo></Properties>
          <Applications>
            <Application Id="App">
              <uap:VisualElements DisplayName="Demo" Square44x44Logo="Assets\AppList.png" />
            </Application>
          </Applications>
        </Package>
        "#;
        assert_eq!(
            parse_appx_logo_path(xml).as_deref(),
            Some(r"Assets\AppList.png")
        );
    }
}
