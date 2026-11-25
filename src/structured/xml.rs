use std::collections::{HashMap, HashSet, VecDeque};

use roxmltree::{Document, Node, ParsingOptions};

use crate::model::{FileType, StructuredViewMode};
use crate::structured::model::{
    DiagramBadgeKind, DiagramEdge, DiagramGraph, DiagramNode, DiagramProp, ParseDiagnostic,
    StructuredDocument, StructuredParseOutcome, TableColumn, TableDataset, TreeNode, ValueKind,
};

const MAX_DIAGRAM_NODES: usize = 50_000;
const MAX_PREVIEW_CHARS: usize = 80;

pub fn parse_xml(text: &str) -> StructuredParseOutcome {
    parse_xml_with_mode(text, None)
}

pub fn parse_xml_for_mode(text: &str, mode: StructuredViewMode) -> StructuredParseOutcome {
    parse_xml_with_mode(text, Some(mode))
}

fn parse_xml_with_mode(text: &str, only_mode: Option<StructuredViewMode>) -> StructuredParseOutcome {
    match parse_roxml(text) {
        Ok(doc) => {
            let structured = build_document(text, &doc, only_mode);
            StructuredParseOutcome {
                document: Some(structured),
                diagnostics: Vec::new(),
            }
        }
        Err(diag) => StructuredParseOutcome {
            document: None,
            diagnostics: vec![diag],
        },
    }
}

pub fn format_xml(text: &str, pretty: bool) -> Result<String, ParseDiagnostic> {
    let doc = parse_roxml(text)?;
    let mut out = String::with_capacity(text.len());

    if let Some(decl) = extract_xml_declaration(text) {
        out.push_str(decl);
        if pretty {
            out.push('\n');
        }
    }

    let empty_ns: HashMap<Option<&str>, &str> = HashMap::new();
    let top_children: Vec<Node<'_, '_>> = doc.root().children().collect();
    for (idx, child) in top_children.iter().enumerate() {
        if pretty && idx > 0 {
            out.push('\n');
        }
        format_node(text, *child, pretty, 0, &empty_ns, &mut out);
    }

    Ok(out)
}

pub fn validate_xml(text: &str) -> Result<String, ParseDiagnostic> {
    let doc = parse_roxml(text)?;
    let root = doc.root_element();
    let root_qname = element_qname(text, root);
    let count = count_elements(&doc);
    Ok(format!(
        "Valid XML · <{root_qname}> ({count} {})",
        if count == 1 { "element" } else { "elements" }
    ))
}

fn parse_roxml(text: &str) -> Result<Document<'_>, ParseDiagnostic> {
    if text.trim().is_empty() {
        return Err(ParseDiagnostic {
            line: 1,
            col: 1,
            byte_offset: 0,
            message: "Empty XML input".to_owned(),
        });
    }
    Document::parse_with_options(
        text,
        ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .map_err(|err| {
        let pos = err.pos();
        let line = pos.row.max(1) as usize;
        let col = pos.col.max(1) as usize;
        let byte_offset = byte_offset_from_line_col(text, line, col);
        ParseDiagnostic {
            line,
            col,
            byte_offset,
            message: err.to_string(),
        }
    })
}

fn byte_offset_from_line_col(text: &str, target_line: usize, target_col: usize) -> usize {
    let mut line = 1usize;
    let mut col = 1usize;
    for (byte_idx, ch) in text.char_indices() {
        if line > target_line || (line == target_line && col >= target_col) {
            return byte_idx;
        }
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    text.len()
}

fn extract_xml_declaration(text: &str) -> Option<&str> {
    let trimmed = text.trim_start_matches('\u{FEFF}').trim_start();
    if !trimmed.starts_with("<?xml") {
        return None;
    }
    let after = trimmed.as_bytes().get(5)?;
    if !matches!(after, b' ' | b'\t' | b'\r' | b'\n' | b'?') {
        return None;
    }
    let end = trimmed.find("?>")?;
    Some(&trimmed[..end + 2])
}

fn element_qname<'a>(text: &'a str, node: Node<'_, 'a>) -> &'a str {
    let range = node.range();
    let slice = text.get(range).unwrap_or("");
    if let Some(after_lt) = slice.strip_prefix('<') {
        let end = after_lt
            .find(|c: char| matches!(c, ' ' | '\t' | '\r' | '\n' | '/' | '>'))
            .unwrap_or(after_lt.len());
        if end > 0 {
            return &after_lt[..end];
        }
    }
    node.tag_name().name()
}

fn attr_qname<'a>(text: &'a str, attr: &roxmltree::Attribute<'_, 'a>) -> &'a str {
    text.get(attr.range_qname()).unwrap_or(attr.name())
}

fn push_escaped_xml(s: &str, escape_quotes: bool, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if escape_quotes => out.push_str("&quot;"),
            '\'' if escape_quotes => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
}

fn push_indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn format_node<'a, 'input: 'a>(
    text: &'input str,
    node: Node<'a, 'input>,
    pretty: bool,
    depth: usize,
    parent_ns: &HashMap<Option<&'input str>, &'a str>,
    out: &mut String,
) {
    if node.is_comment() {
        if pretty {
            push_indent(out, depth);
        }
        out.push_str("<!--");
        out.push_str(node.text().unwrap_or(""));
        out.push_str("-->");
        return;
    }

    if let Some(pi) = node.pi() {
        if pretty {
            push_indent(out, depth);
        }
        out.push_str("<?");
        out.push_str(pi.target);
        if let Some(val) = pi.value
            && !val.is_empty()
        {
            out.push(' ');
            out.push_str(val);
        }
        out.push_str("?>");
        return;
    }

    if node.is_text() {
        push_escaped_xml(node.text().unwrap_or(""), false, out);
        return;
    }

    if !node.is_element() {
        return;
    }

    if pretty {
        push_indent(out, depth);
    }

    let qname = element_qname(text, node);
    out.push('<');
    out.push_str(qname);

    // Emit newly declared or overridden namespace bindings.
    let mut current_ns: HashMap<Option<&'input str>, &'a str> = HashMap::new();
    for ns in node.namespaces() {
        let prefix = ns.name();
        let uri = ns.uri();
        current_ns.insert(prefix, uri);
        let differs = parent_ns.get(&prefix).copied() != Some(uri);
        let skip_default_empty = parent_ns.get(&prefix).is_none() && prefix.is_none() && uri.is_empty();
        if differs && !skip_default_empty {
            match prefix {
                Some(p) => {
                    out.push_str(" xmlns:");
                    out.push_str(p);
                }
                None => out.push_str(" xmlns"),
            }
            out.push_str("=\"");
            push_escaped_xml(uri, true, out);
            out.push('"');
        }
    }

    for attr in node.attributes() {
        out.push(' ');
        out.push_str(attr_qname(text, &attr));
        out.push_str("=\"");
        push_escaped_xml(attr.value(), true, out);
        out.push('"');
    }

    let children: Vec<Node<'_, 'a>> = node.children().collect();
    if children.is_empty() {
        out.push_str("/>");
        return;
    }

    out.push('>');

    let has_non_text_child = children.iter().any(|c| !c.is_text());
    let has_non_ws_text = children
        .iter()
        .any(|c| c.is_text() && !c.text().unwrap_or("").trim().is_empty());
    let is_mixed = has_non_text_child && has_non_ws_text;

    if is_mixed {
        // Mixed content: preserve exact text and inline children without injecting whitespace.
        for child in children {
            format_node(text, child, false, 0, &current_ns, out);
        }
        out.push_str("</");
        out.push_str(qname);
        out.push('>');
        return;
    }

    if !has_non_text_child {
        // Text-only element: keep inline.
        for child in children {
            format_node(text, child, false, 0, &current_ns, out);
        }
        out.push_str("</");
        out.push_str(qname);
        out.push('>');
        return;
    }

    // Element / Comment / PI children with only whitespace text separators.
    let structural_children: Vec<Node<'_, 'a>> = children
        .into_iter()
        .filter(|c| !c.is_text())
        .collect();

    for child in &structural_children {
        if pretty {
            out.push('\n');
        }
        format_node(text, *child, pretty, depth + 1, &current_ns, out);
    }

    if pretty {
        out.push('\n');
        push_indent(out, depth);
    }
    out.push_str("</");
    out.push_str(qname);
    out.push('>');
}

fn count_elements(doc: &Document<'_>) -> usize {
    doc.descendants().filter(Node::is_element).count()
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

fn format_attr_summary(text: &str, node: Node<'_, '_>) -> Option<String> {
    let attrs: Vec<String> = node
        .attributes()
        .map(|a| format!("{}=\"{}\"", attr_qname(text, &a), a.value()))
        .collect();
    if attrs.is_empty() {
        None
    } else {
        Some(truncate_str(&attrs.join(" "), MAX_PREVIEW_CHARS))
    }
}

fn direct_text_content(node: Node<'_, '_>) -> String {
    let mut combined = String::new();
    for child in node.children() {
        if child.is_text() {
            let t = child.text().unwrap_or("");
            if !t.trim().is_empty() {
                if !combined.is_empty() {
                    combined.push(' ');
                }
                combined.push_str(t.trim());
            }
        }
    }
    combined
}

fn child_element_xpath(text: &str, parent_xpath: &str, child: Node<'_, '_>) -> String {
    let qname = element_qname(text, child);
    let mut total_same = 0usize;
    let mut my_index = 1usize;
    if let Some(parent) = child.parent() {
        for sib in parent.children().filter(Node::is_element) {
            if element_qname(text, sib) == qname {
                total_same += 1;
                if sib == child {
                    my_index = total_same;
                }
            }
        }
    }
    if total_same > 1 {
        format!("{parent_xpath}/{qname}[{my_index}]")
    } else {
        format!("{parent_xpath}/{qname}")
    }
}

fn build_document(
    text: &str,
    doc: &Document<'_>,
    only_mode: Option<StructuredViewMode>,
) -> StructuredDocument {
    let root_el = doc.root_element();
    let root_qname = element_qname(text, root_el);
    let elem_count = count_elements(doc);
    let summary = format!(
        "XML · <{root_qname}> ({elem_count} {})",
        if elem_count == 1 { "element" } else { "elements" }
    );

    let tree = if only_mode.is_none_or(|m| m == StructuredViewMode::Tree) {
        let mut next_tree_id = 0usize;
        let root_xpath = format!("/{root_qname}");
        Some(build_tree_node(text, root_el, &root_xpath, &mut next_tree_id))
    } else {
        None
    };
    let diagram = if only_mode.is_none_or(|m| m == StructuredViewMode::Diagram) {
        build_diagram(text, doc)
    } else {
        DiagramGraph::default()
    };
    let tables = if only_mode.is_none_or(|m| m == StructuredViewMode::Table) {
        build_tables(text, doc)
    } else {
        Vec::new()
    };

    StructuredDocument {
        file_type: FileType::Xml,
        summary,
        detected_csv_delimiter: None,
        tree,
        diagram,
        tables,
    }
}

fn build_tree_node(
    text: &str,
    node: Node<'_, '_>,
    xpath: &str,
    next_id: &mut usize,
) -> TreeNode {
    let id = *next_id;
    *next_id += 1;
    let qname = element_qname(text, node);
    let badge = format_attr_summary(text, node);
    let range = node.range();
    let copy_value = text.get(range.clone()).unwrap_or("").to_owned();

    let mut children = Vec::new();
    for child in node.children() {
        if child.is_element() {
            let child_path = child_element_xpath(text, xpath, child);
            children.push(build_tree_node(text, child, &child_path, next_id));
        } else if child.is_text() {
            let raw_t = child.text().unwrap_or("");
            let trimmed = raw_t.trim();
            if !trimmed.is_empty() {
                let cid = *next_id;
                *next_id += 1;
                let crange = child.range();
                children.push(TreeNode {
                    id: cid,
                    key: Some("#text".to_owned()),
                    display_label: "#text".to_owned(),
                    value_preview: Some(truncate_str(trimmed, MAX_PREVIEW_CHARS)),
                    kind: ValueKind::XmlText,
                    path: format!("{xpath}/text()"),
                    copy_value: raw_t.to_owned(),
                    byte_offset: crange.start,
                    byte_end: crange.end,
                    badge: None,
                    children: Vec::new(),
                });
            }
        } else if child.is_comment() {
            let cid = *next_id;
            *next_id += 1;
            let c_text = child.text().unwrap_or("");
            let crange = child.range();
            children.push(TreeNode {
                id: cid,
                key: None,
                display_label: "<!-- comment -->".to_owned(),
                value_preview: Some(truncate_str(c_text.trim(), MAX_PREVIEW_CHARS)),
                kind: ValueKind::XmlComment,
                path: format!("{xpath}/comment()"),
                copy_value: c_text.to_owned(),
                byte_offset: crange.start,
                byte_end: crange.end,
                badge: None,
                children: Vec::new(),
            });
        } else if let Some(pi) = child.pi() {
            let cid = *next_id;
            *next_id += 1;
            let crange = child.range();
            children.push(TreeNode {
                id: cid,
                key: Some(pi.target.to_owned()),
                display_label: format!("<?{}?>", pi.target),
                value_preview: pi.value.map(|v| truncate_str(v.trim(), MAX_PREVIEW_CHARS)),
                kind: ValueKind::XmlProcessingInstruction,
                path: format!("{xpath}/processing-instruction()"),
                copy_value: text.get(crange.clone()).unwrap_or("").to_owned(),
                byte_offset: crange.start,
                byte_end: crange.end,
                badge: None,
                children: Vec::new(),
            });
        }
    }

    let direct_text = direct_text_content(node);
    let value_preview = if direct_text.is_empty() {
        None
    } else {
        Some(truncate_str(&direct_text, MAX_PREVIEW_CHARS))
    };

    TreeNode {
        id,
        key: Some(qname.to_owned()),
        display_label: format!("<{qname}>"),
        value_preview,
        kind: ValueKind::XmlElement,
        path: xpath.to_owned(),
        copy_value,
        byte_offset: range.start,
        byte_end: range.end,
        badge,
        children,
    }
}

fn build_diagram(text: &str, doc: &Document<'_>) -> DiagramGraph {
    let root_el = doc.root_element();
    let total_source_nodes = count_elements(doc);
    let mut nodes: Vec<DiagramNode> = Vec::new();
    let mut edges: Vec<DiagramEdge> = Vec::new();

    struct Pending<'a, 'input> {
        el: Node<'a, 'input>,
        xpath: String,
        parent: Option<(usize, usize)>,
    }

    let mut queue = VecDeque::new();
    let root_qname = element_qname(text, root_el);
    queue.push_back(Pending {
        el: root_el,
        xpath: format!("/{root_qname}"),
        parent: None,
    });

    while let Some(item) = queue.pop_front() {
        if nodes.len() >= MAX_DIAGRAM_NODES {
            break;
        }
        let node_id = nodes.len();
        if let Some((parent_id, prop_idx)) = item.parent {
            if let Some(prop) = nodes[parent_id].props.get_mut(prop_idx) {
                prop.child_node_id = Some(node_id);
            }
            nodes[parent_id].children.push(node_id);
            edges.push(DiagramEdge {
                from_node: parent_id,
                from_prop_idx: Some(prop_idx),
                to_node: node_id,
                label: None,
            });
        }

        let qname = element_qname(text, item.el);
        let mut props = Vec::new();

        for attr in item.el.attributes() {
            let ar = attr.range();
            props.push(DiagramProp {
                key: format!("@{}", attr_qname(text, &attr)),
                value: format!("\"{}\"", truncate_str(attr.value(), 60)),
                kind: ValueKind::String,
                child_node_id: None,
                byte_offset: ar.start,
                byte_end: ar.end,
            });
        }

        let direct_text = direct_text_content(item.el);
        if !direct_text.is_empty() {
            let text_range = item
                .el
                .children()
                .find(|c| c.is_text() && !c.text().unwrap_or("").trim().is_empty())
                .map(|c| c.range())
                .unwrap_or_else(|| item.el.range());
            props.push(DiagramProp {
                key: "#text".to_owned(),
                value: truncate_str(&direct_text, MAX_PREVIEW_CHARS),
                kind: ValueKind::XmlText,
                child_node_id: None,
                byte_offset: text_range.start,
                byte_end: text_range.end,
            });
        }

        let mut child_elems = Vec::new();
        for child in item.el.children().filter(Node::is_element) {
            let child_qname = element_qname(text, child);
            let child_xpath = child_element_xpath(text, &item.xpath, child);
            let child_preview = {
                let t = direct_text_content(child);
                if !t.is_empty() {
                    truncate_str(&t, 48)
                } else {
                    let sub_count = child.children().filter(Node::is_element).count();
                    if sub_count > 0 {
                        format!("<{child_qname}> ({sub_count})")
                    } else {
                        format!("<{child_qname}/>")
                    }
                }
            };
            let prop_idx = props.len();
            let crange = child.range();
            props.push(DiagramProp {
                key: format!("<{child_qname}>"),
                value: child_preview,
                kind: ValueKind::XmlElement,
                child_node_id: None,
                byte_offset: crange.start,
                byte_end: crange.end,
            });
            child_elems.push(Pending {
                el: child,
                xpath: child_xpath,
                parent: Some((node_id, prop_idx)),
            });
        }

        let attr_count = item.el.attributes().len();
        let child_count = child_elems.len();
        let badge = match (attr_count, child_count) {
            (0, 0) => "element".to_owned(),
            (a, 0) => format!("{a} attr"),
            (0, c) => format!("{c} child"),
            (a, c) => format!("{a} attr · {c} child"),
        };

        let el_range = item.el.range();
        nodes.push(DiagramNode {
            id: node_id,
            title: format!("<{qname}>"),
            badge,
            badge_kind: DiagramBadgeKind::XmlElement,
            path: item.xpath,
            byte_offset: el_range.start,
            byte_end: el_range.end,
            props,
            children: Vec::new(),
        });

        for ce in child_elems {
            queue.push_back(ce);
        }
    }

    DiagramGraph {
        root: Some(0),
        nodes,
        edges,
        truncated: total_source_nodes > MAX_DIAGRAM_NODES,
        total_source_nodes,
    }
}

fn is_numeric_col(rows: &[Vec<String>], col_idx: usize) -> bool {
    let mut saw_non_empty = false;
    for row in rows {
        let cell = row.get(col_idx).map(String::as_str).unwrap_or("").trim();
        if cell.is_empty() {
            continue;
        }
        saw_non_empty = true;
        if !cell.parse::<f64>().is_ok_and(f64::is_finite) {
            return false;
        }
    }
    saw_non_empty
}

fn build_repeating_table<'a, 'input>(
    text: &'a str,
    parent_xpath: &str,
    tag: &str,
    elems: &[Node<'a, 'input>],
) -> TableDataset {
    let mut col_names: Vec<String> = Vec::new();
    let mut col_offsets: Vec<usize> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut any_direct_text = false;
    let mut first_text_offset = 0usize;

    for el in elems {
        for attr in el.attributes() {
            let name = format!("@{}", attr_qname(text, &attr));
            if seen.insert(name.clone()) {
                col_names.push(name);
                col_offsets.push(attr.range().start);
            }
        }
        for child in el.children().filter(Node::is_element) {
            let name = element_qname(text, child).to_owned();
            if seen.insert(name.clone()) {
                col_names.push(name);
                col_offsets.push(child.range().start);
            }
        }
        if !direct_text_content(*el).is_empty() && !any_direct_text {
            any_direct_text = true;
            first_text_offset = el.range().start;
        }
    }

    if any_direct_text && seen.insert("#text".to_owned()) {
        col_names.push("#text".to_owned());
        col_offsets.push(first_text_offset);
    }

    let col_idx_map: HashMap<&str, usize> = col_names
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i))
        .collect();

    let mut rows = Vec::with_capacity(elems.len());
    let mut row_byte_offsets = Vec::with_capacity(elems.len());
    let mut row_byte_ends = Vec::with_capacity(elems.len());
    let mut cell_byte_ranges = Vec::with_capacity(elems.len());

    for el in elems {
        let er = el.range();
        row_byte_offsets.push(er.start);
        row_byte_ends.push(er.end);
        let mut row = vec![String::new(); col_names.len()];
        let mut ranges = vec![(er.start, er.start); col_names.len()];

        for attr in el.attributes() {
            let key = format!("@{}", attr_qname(text, &attr));
            if let Some(&idx) = col_idx_map.get(key.as_str()) {
                row[idx] = attr.value().to_owned();
                let ar = attr.range();
                ranges[idx] = (ar.start, ar.end);
            }
        }
        for child in el.children().filter(Node::is_element) {
            let key = element_qname(text, child);
            if let Some(&idx) = col_idx_map.get(key) {
                let val = direct_text_content(child);
                let cr = child.range();
                if row[idx].is_empty() {
                    row[idx] = val;
                    ranges[idx] = (cr.start, cr.end);
                } else if !val.is_empty() {
                    row[idx].push_str(", ");
                    row[idx].push_str(&val);
                    ranges[idx].1 = ranges[idx].1.max(cr.end);
                }
            }
        }
        if any_direct_text && let Some(&idx) = col_idx_map.get("#text") {
            row[idx] = direct_text_content(*el);
            if let Some(tc) = el
                .children()
                .find(|c| c.is_text() && !c.text().unwrap_or("").trim().is_empty())
            {
                let tr = tc.range();
                ranges[idx] = (tr.start, tr.end);
            }
        }

        rows.push(row);
        cell_byte_ranges.push(ranges);
    }

    let columns = col_names
        .into_iter()
        .zip(col_offsets)
        .enumerate()
        .map(|(i, (name, byte_offset))| TableColumn {
            name,
            numeric: is_numeric_col(&rows, i),
            byte_offset,
        })
        .collect();

    let path = format!("{parent_xpath}/{tag}");
    TableDataset {
        id: format!("xml_{path}"),
        label: format!("{path} ({} rows)", elems.len()),
        columns,
        rows,
        row_byte_offsets,
        row_byte_ends,
        cell_byte_ranges,
    }
}

fn collect_repeating_tables<'a, 'input>(
    text: &'a str,
    el: Node<'a, 'input>,
    xpath: &str,
    out: &mut Vec<TableDataset>,
) {
    let mut order: Vec<&'a str> = Vec::new();
    let mut groups: HashMap<&'a str, Vec<Node<'a, 'input>>> = HashMap::new();

    for child in el.children().filter(Node::is_element) {
        let qname = element_qname(text, child);
        groups
            .entry(qname)
            .or_insert_with(|| {
                order.push(qname);
                Vec::new()
            })
            .push(child);
    }

    for tag in order {
        if let Some(group) = groups.get(tag)
            && group.len() >= 2
        {
            out.push(build_repeating_table(text, xpath, tag, group));
        }
    }

    for child in el.children().filter(Node::is_element) {
        let child_path = child_element_xpath(text, xpath, child);
        collect_repeating_tables(text, child, &child_path, out);
    }
}

fn collect_all_elements<'a, 'input>(
    text: &'a str,
    el: Node<'a, 'input>,
    xpath: &str,
    rows: &mut Vec<Vec<String>>,
    row_offsets: &mut Vec<usize>,
    row_ends: &mut Vec<usize>,
) {
    let qname = element_qname(text, el);
    let attrs = format_attr_summary(text, el).unwrap_or_default();
    let direct = direct_text_content(el);
    let r = el.range();
    row_offsets.push(r.start);
    row_ends.push(r.end);
    rows.push(vec![
        xpath.to_owned(),
        format!("<{qname}>"),
        attrs,
        direct,
    ]);

    for child in el.children().filter(Node::is_element) {
        let child_path = child_element_xpath(text, xpath, child);
        collect_all_elements(text, child, &child_path, rows, row_offsets, row_ends);
    }
}

fn build_tables(text: &str, doc: &Document<'_>) -> Vec<TableDataset> {
    let mut tables = Vec::new();
    let root_el = doc.root_element();
    let root_xpath = format!("/{}", element_qname(text, root_el));

    collect_repeating_tables(text, root_el, &root_xpath, &mut tables);

    let mut all_rows = Vec::new();
    let mut all_offsets = Vec::new();
    let mut all_ends = Vec::new();
    collect_all_elements(
        text,
        root_el,
        &root_xpath,
        &mut all_rows,
        &mut all_offsets,
        &mut all_ends,
    );
    let first_offset = root_el.range().start;
    tables.push(TableDataset {
        id: "all_elements".to_owned(),
        label: format!("All Elements ({} rows)", all_rows.len()),
        columns: vec![
            TableColumn {
                name: "Path".to_owned(),
                numeric: false,
                byte_offset: first_offset,
            },
            TableColumn {
                name: "Tag".to_owned(),
                numeric: false,
                byte_offset: first_offset,
            },
            TableColumn {
                name: "Attributes".to_owned(),
                numeric: false,
                byte_offset: first_offset,
            },
            TableColumn {
                name: "Text".to_owned(),
                numeric: false,
                byte_offset: first_offset,
            },
        ],
        rows: all_rows,
        row_byte_offsets: all_offsets,
        row_byte_ends: all_ends,
        cell_byte_ranges: Vec::new(),
    });

    tables
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_namespaces_comments_cdata_and_pis() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- Top comment -->
<?app-pi mode="fast"?>
<ns:catalog xmlns:ns="http://example.com/ns" version="2">
  <!-- Book list -->
  <ns:book id="1" lang="en">
    <ns:title>Rust &amp; XML</ns:title>
    <ns:note><![CDATA[Raw <tag> & text]]></ns:note>
  </ns:book>
  <ns:book id="2" lang="ja">
    <ns:title>日本語</ns:title>
    <ns:price>42.5</ns:price>
  </ns:book>
</ns:catalog>"#;

        let outcome = parse_xml(xml);
        assert!(outcome.diagnostics.is_empty());
        let doc = outcome.document.unwrap();
        assert_eq!(doc.file_type, FileType::Xml);
        assert!(doc.summary.contains("<ns:catalog>"));

        let tree = doc.tree.unwrap();
        assert_eq!(tree.display_label, "<ns:catalog>");
        assert_eq!(tree.path, "/ns:catalog");
        assert_eq!(tree.badge.as_deref(), Some("version=\"2\""));

        // Children: comment, book[1], book[2]
        assert_eq!(tree.children.len(), 3);
        assert_eq!(tree.children[0].kind, ValueKind::XmlComment);
        assert_eq!(tree.children[1].path, "/ns:catalog/ns:book[1]");
        assert_eq!(tree.children[2].path, "/ns:catalog/ns:book[2]");

        // Repeating elements table + All Elements table
        assert_eq!(doc.tables.len(), 2);
        let books = &doc.tables[0];
        assert_eq!(books.label, "/ns:catalog/ns:book (2 rows)");
        assert_eq!(books.rows.len(), 2);
        assert_eq!(
            books.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            vec!["@id", "@lang", "ns:title", "ns:note", "ns:price"]
        );
        assert!(books.columns[0].numeric); // @id: 1, 2
        assert!(books.columns[4].numeric); // ns:price: 42.5
        assert_eq!(books.rows[0][3], "Raw <tag> & text");
        assert_eq!(doc.tables[1].label, "All Elements (7 rows)");
    }

    #[test]
    fn reports_exact_line_col_and_byte_offset_on_malformed_xml() {
        let bad = "<root>\n  <item>中文</bad>\n</root>";
        let outcome = parse_xml(bad);
        assert!(outcome.document.is_none());
        assert_eq!(outcome.diagnostics.len(), 1);
        let diag = &outcome.diagnostics[0];
        assert_eq!(diag.line, 2);
        assert!(diag.col >= 1);
        assert!(diag.byte_offset < bad.len());

        let empty = parse_xml("   \n ");
        assert!(empty.document.is_none());
        assert_eq!(empty.diagnostics[0].line, 1);
        assert_eq!(empty.diagnostics[0].col, 1);
        assert_eq!(empty.diagnostics[0].byte_offset, 0);
    }

    #[test]
    fn format_xml_pretty_and_minify_roundtrip_and_preserve_mixed_content() {
        let src = r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- header -->
<?target arg="1"?>
<root xmlns="urn:main" xmlns:x="urn:x" attr="a &amp; b &quot;q&quot; 's' &lt;1&gt;">
  <p>Hello <b>world</b>!</p>
  <x:item k="v">text</x:item>
  <empty/>
</root>"#;

        let pretty = format_xml(src, true).unwrap();
        assert!(pretty.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
        assert!(pretty.contains("<!-- header -->"));
        assert!(pretty.contains("<?target arg=\"1\"?>"));
        assert!(pretty.contains("<p>Hello <b>world</b>!</p>"));
        assert!(pretty.contains("&quot;q&quot;"));
        assert!(pretty.contains("&apos;s&apos;"));
        assert!(roxmltree::Document::parse(&pretty).is_ok());

        let compact = format_xml(&pretty, false).unwrap();
        assert!(!compact.contains('\n'));
        assert!(compact.contains("<p>Hello <b>world</b>!</p>"));
        assert!(roxmltree::Document::parse(&compact).is_ok());
    }

    #[test]
    fn validate_xml_summarizes_root_and_element_count() {
        let v = validate_xml("<catalog><book/><book/></catalog>").unwrap();
        assert_eq!(v, "Valid XML · <catalog> (3 elements)");
    }
}
