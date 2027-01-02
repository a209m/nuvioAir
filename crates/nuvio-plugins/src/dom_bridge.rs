use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use nuvio_core::RamTier;
use rquickjs::function::Func;
use rquickjs::{Ctx, Result as JsResult};
use scraper::{ElementRef, Html, Selector};

pub const MAX_CACHED_DOCUMENTS: usize = 3;
pub const MAX_HTML_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_HAS_DEPTH: usize = 8;

pub fn max_cached_documents_for_tier(tier: RamTier) -> usize {
    match tier {
        RamTier::Low => 2,
        RamTier::Standard | RamTier::High => MAX_CACHED_DOCUMENTS,
    }
}

/// Type-erased O(1) `ego_tree::NodeId` slab per parsed `scraper::Html` document.
/// Zero extra dependencies (`ego-tree` is inferred inside `new_doc_slab`) and zero `unsafe`.
type DocSlab = Box<dyn FnMut(DocOp<'_>) -> DocOut>;

enum DocOp<'a> {
    Select(&'a str),
    Find { el_idx: usize, selector: &'a str },
    Text { el_indices: &'a [usize] },
    Html { el_idx: Option<usize> },
    InnerHtml { el_idx: usize },
    Attr { el_idx: usize, name: &'a str },
    Next { el_idx: usize, selector: &'a str },
    Prev { el_idx: usize, selector: &'a str },
    Traverse { op: &'a str, el_indices: &'a [usize], selector: &'a str },
}

enum DocOut {
    Ids(Vec<usize>),
    Str(String),
    OptStr(Option<String>),
}

struct DomSlabState {
    docs: HashMap<u64, DocSlab>,
    order: VecDeque<u64>,
    next_doc_id: u64,
    max_docs: usize,
}

impl DomSlabState {
    fn new(max_docs: usize) -> Self {
        Self {
            docs: HashMap::new(),
            order: VecDeque::new(),
            next_doc_id: 0,
            max_docs,
        }
    }

    fn load(&mut self, html: &str) -> String {
        let doc_id = self.next_doc_id;
        self.next_doc_id = self.next_doc_id.wrapping_add(1);
        self.docs.insert(doc_id, new_doc_slab(html));
        self.order.push_back(doc_id);
        while self.order.len() > self.max_docs {
            if let Some(evicted) = self.order.pop_front() {
                self.docs.remove(&evicted);
            }
        }
        format!("doc_{doc_id}")
    }

    fn dispose(&mut self, doc_key: &str) -> bool {
        let Some(id) = doc_key.strip_prefix("doc_").and_then(|s| s.parse::<u64>().ok()) else {
            return false;
        };
        let removed = self.docs.remove(&id).is_some();
        if removed {
            self.order.retain(|&entry| entry != id);
        }
        removed
    }

    fn call(&mut self, doc_key: &str, op: DocOp<'_>) -> Option<DocOut> {
        let id: u64 = doc_key.strip_prefix("doc_")?.parse().ok()?;
        let slab = self.docs.get_mut(&id)?;
        Some(slab(op))
    }

    fn clear(&mut self) {
        self.docs.clear();
        self.order.clear();
    }
}

fn format_element_ids(doc_key: &str, indices: Vec<usize>) -> String {
    let ids: Vec<String> = indices
        .into_iter()
        .map(|i| format!("{doc_key}:{i}"))
        .collect();
    serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_owned())
}

fn parse_element_idx(doc_key: &str, raw_id: &str) -> Option<usize> {
    raw_id
        .strip_prefix(doc_key)?
        .strip_prefix(':')?
        .parse()
        .ok()
}

fn parse_element_idx_list(doc_key: &str, csv: &str) -> Vec<usize> {
    csv.split(',')
        .filter_map(|part| parse_element_idx(doc_key, part.trim()))
        .collect()
}

/// Registers the 11-function `DomBridge` (`__cheerio_*`) with the default document cap.
pub fn register_dom_bridge(ctx: &Ctx<'_>) -> JsResult<DomBridgeGuard> {
    register_dom_bridge_with_limit(ctx, MAX_CACHED_DOCUMENTS)
}

/// Registers the 11-function `DomBridge` (`__cheerio_*`) over `scraper` + O(1) `ego_tree::NodeId` slab.
pub fn register_dom_bridge_with_limit(
    ctx: &Ctx<'_>,
    max_cached_documents: usize,
) -> JsResult<DomBridgeGuard> {
    let state = Rc::new(RefCell::new(DomSlabState::new(max_cached_documents)));
    let globals = ctx.globals();

    // 1. __cheerio_load(html) -> docId
    {
        let st = Rc::clone(&state);
        globals.set(
            "__cheerio_load",
            Func::from(move |ctx: Ctx<'_>, html: String| -> JsResult<String> {
                if html.len() > MAX_HTML_BYTES {
                    return Err(rquickjs::Exception::throw_range(
                        &ctx,
                        &format!("HTML document exceeds maximum size of {MAX_HTML_BYTES} bytes"),
                    ));
                }
                Ok(st.borrow_mut().load(&html))
            }),
        )?;
    }

    // 2. __cheerio_select(docId, selector) -> json array of element IDs
    {
        let st = Rc::clone(&state);
        globals.set(
            "__cheerio_select",
            Func::from(move |doc_id: String, selector: String| -> String {
                match st.borrow_mut().call(&doc_id, DocOp::Select(&selector)) {
                    Some(DocOut::Ids(ids)) => format_element_ids(&doc_id, ids),
                    _ => "[]".to_owned(),
                }
            }),
        )?;
    }

    // 3. __cheerio_find(docId, elementId, selector) -> json array of element IDs
    {
        let st = Rc::clone(&state);
        globals.set(
            "__cheerio_find",
            Func::from(
                move |doc_id: String, element_id: String, selector: String| -> String {
                    let Some(el_idx) = parse_element_idx(&doc_id, &element_id) else {
                        return "[]".to_owned();
                    };
                    match st.borrow_mut().call(
                        &doc_id,
                        DocOp::Find {
                            el_idx,
                            selector: &selector,
                        },
                    ) {
                        Some(DocOut::Ids(ids)) => format_element_ids(&doc_id, ids),
                        _ => "[]".to_owned(),
                    }
                },
            ),
        )?;
    }

    // 4. __cheerio_text(docId, commaElementIds) -> string
    {
        let st = Rc::clone(&state);
        globals.set(
            "__cheerio_text",
            Func::from(move |doc_id: String, comma_ids: String| -> String {
                let indices = parse_element_idx_list(&doc_id, &comma_ids);
                match st.borrow_mut().call(
                    &doc_id,
                    DocOp::Text {
                        el_indices: &indices,
                    },
                ) {
                    Some(DocOut::Str(s)) => s,
                    _ => String::new(),
                }
            }),
        )?;
    }

    // 5. __cheerio_html(docId, elementIdOrEmpty) -> outer html or full document html
    {
        let st = Rc::clone(&state);
        globals.set(
            "__cheerio_html",
            Func::from(move |doc_id: String, element_id: String| -> String {
                let el_idx = if element_id.is_empty() {
                    None
                } else {
                    match parse_element_idx(&doc_id, &element_id) {
                        Some(idx) => Some(idx),
                        None => return String::new(),
                    }
                };
                match st.borrow_mut().call(&doc_id, DocOp::Html { el_idx }) {
                    Some(DocOut::Str(s)) => s,
                    _ => String::new(),
                }
            }),
        )?;
    }

    // 6. __cheerio_inner_html(docId, elementId) -> inner html
    {
        let st = Rc::clone(&state);
        globals.set(
            "__cheerio_inner_html",
            Func::from(move |doc_id: String, element_id: String| -> String {
                let Some(el_idx) = parse_element_idx(&doc_id, &element_id) else {
                    return String::new();
                };
                match st.borrow_mut().call(&doc_id, DocOp::InnerHtml { el_idx }) {
                    Some(DocOut::Str(s)) => s,
                    _ => String::new(),
                }
            }),
        )?;
    }

    // 7. __cheerio_attr(docId, elementId, attrName) -> string or "__UNDEFINED__" sentinel
    {
        let st = Rc::clone(&state);
        globals.set(
            "__cheerio_attr",
            Func::from(move |doc_id: String, element_id: String, attr_name: String| -> String {
                let Some(el_idx) = parse_element_idx(&doc_id, &element_id) else {
                    return "__UNDEFINED__".to_owned();
                };
                match st.borrow_mut().call(
                    &doc_id,
                    DocOp::Attr {
                        el_idx,
                        name: &attr_name,
                    },
                ) {
                    Some(DocOut::OptStr(Some(v))) => v,
                    _ => "__UNDEFINED__".to_owned(),
                }
            }),
        )?;
    }

    // 8. __cheerio_next(docId, elementId, selector) -> elementId or "__NONE__"
    {
        let st = Rc::clone(&state);
        globals.set(
            "__cheerio_next",
            Func::from(
                move |doc_id: String, element_id: String, selector: String| -> String {
                    let Some(el_idx) = parse_element_idx(&doc_id, &element_id) else {
                        return "__NONE__".to_owned();
                    };
                    match st.borrow_mut().call(
                        &doc_id,
                        DocOp::Next {
                            el_idx,
                            selector: &selector,
                        },
                    ) {
                        Some(DocOut::Ids(ids)) if !ids.is_empty() => format!("{doc_id}:{}", ids[0]),
                        _ => "__NONE__".to_owned(),
                    }
                },
            ),
        )?;
    }

    // 9. __cheerio_prev(docId, elementId, selector) -> elementId or "__NONE__"
    {
        let st = Rc::clone(&state);
        globals.set(
            "__cheerio_prev",
            Func::from(
                move |doc_id: String, element_id: String, selector: String| -> String {
                    let Some(el_idx) = parse_element_idx(&doc_id, &element_id) else {
                        return "__NONE__".to_owned();
                    };
                    match st.borrow_mut().call(
                        &doc_id,
                        DocOp::Prev {
                            el_idx,
                            selector: &selector,
                        },
                    ) {
                        Some(DocOut::Ids(ids)) if !ids.is_empty() => format!("{doc_id}:{}", ids[0]),
                        _ => "__NONE__".to_owned(),
                    }
                },
            ),
        )?;
    }

    // 10. __cheerio_traverse(docId, op, commaElementIds, selector) -> json array of element IDs
    // Supports: parent, children, filter, siblings, closest (`P1-18`).
    {
        let st = Rc::clone(&state);
        globals.set(
            "__cheerio_traverse",
            Func::from(
                move |doc_id: String, op: String, comma_ids: String, selector: String| -> String {
                    let indices = parse_element_idx_list(&doc_id, &comma_ids);
                    match st.borrow_mut().call(
                        &doc_id,
                        DocOp::Traverse {
                            op: &op,
                            el_indices: &indices,
                            selector: &selector,
                        },
                    ) {
                        Some(DocOut::Ids(ids)) => format_element_ids(&doc_id, ids),
                        _ => "[]".to_owned(),
                    }
                },
            ),
        )?;
    }

    // 11. __cheerio_dispose(docId) -> bool
    {
        let st = Rc::clone(&state);
        globals.set(
            "__cheerio_dispose",
            Func::from(move |doc_id: String| -> bool { st.borrow_mut().dispose(&doc_id) }),
        )?;
    }

    Ok(DomBridgeGuard { state })
}

pub struct DomBridgeGuard {
    state: Rc<RefCell<DomSlabState>>,
}

impl Drop for DomBridgeGuard {
    fn drop(&mut self) {
        self.state.borrow_mut().clear();
    }
}

fn intern_node<Id: Copy + Eq + std::hash::Hash>(
    nodes: &mut Vec<Id>,
    id_to_idx: &mut HashMap<Id, usize>,
    nid: Id,
) -> usize {
    if let Some(&idx) = id_to_idx.get(&nid) {
        idx
    } else {
        let idx = nodes.len();
        nodes.push(nid);
        id_to_idx.insert(nid, idx);
        idx
    }
}

fn new_doc_slab(html: &str) -> DocSlab {
    let doc = Html::parse_document(html);
    let mut nodes = Vec::new();
    let mut id_to_idx = HashMap::new();

    Box::new(move |op| {
        let get_el = |nodes: &[_], idx: usize| -> Option<ElementRef<'_>> {
            let nid = *nodes.get(idx)?;
            let node_ref = doc.tree.get(nid)?;
            ElementRef::wrap(node_ref)
        };

        match op {
            DocOp::Select(selector) => {
                let raw_ids: Vec<_> = select_in_doc(&doc, selector)
                    .into_iter()
                    .map(|el| el.id())
                    .collect();
                let out = raw_ids
                    .into_iter()
                    .map(|nid| intern_node(&mut nodes, &mut id_to_idx, nid))
                    .collect();
                DocOut::Ids(out)
            }
            DocOp::Find { el_idx, selector } => {
                let Some(el) = get_el(&nodes, el_idx) else {
                    return DocOut::Ids(Vec::new());
                };
                let raw_ids: Vec<_> = select_descendants(el, selector)
                    .into_iter()
                    .map(|el| el.id())
                    .collect();
                let out = raw_ids
                    .into_iter()
                    .map(|nid| intern_node(&mut nodes, &mut id_to_idx, nid))
                    .collect();
                DocOut::Ids(out)
            }
            DocOp::Text { el_indices } => {
                let mut parts = Vec::new();
                for &idx in el_indices {
                    if let Some(el) = get_el(&nodes, idx) {
                        let t: String = el.text().collect();
                        parts.push(t);
                    }
                }
                DocOut::Str(parts.join(""))
            }
            DocOp::Html { el_idx } => match el_idx {
                None => DocOut::Str(doc.html()),
                Some(idx) => {
                    DocOut::Str(get_el(&nodes, idx).map(|el| el.html()).unwrap_or_default())
                }
            },
            DocOp::InnerHtml { el_idx } => DocOut::Str(
                get_el(&nodes, el_idx)
                    .map(|el| el.inner_html())
                    .unwrap_or_default(),
            ),
            DocOp::Attr { el_idx, name } => {
                let val = get_el(&nodes, el_idx).and_then(|el| el.attr(name).map(str::to_owned));
                DocOut::OptStr(val)
            }
            DocOp::Next { el_idx, selector } => {
                let Some(el) = get_el(&nodes, el_idx) else {
                    return DocOut::Ids(Vec::new());
                };
                let next_nid = el
                    .next_siblings()
                    .find_map(ElementRef::wrap)
                    .filter(|cand| {
                        selector.trim().is_empty() || matches_jquery_selector(*cand, selector)
                    })
                    .map(|cand| cand.id());
                let out = next_nid
                    .into_iter()
                    .map(|nid| intern_node(&mut nodes, &mut id_to_idx, nid))
                    .collect();
                DocOut::Ids(out)
            }
            DocOp::Prev { el_idx, selector } => {
                let Some(el) = get_el(&nodes, el_idx) else {
                    return DocOut::Ids(Vec::new());
                };
                let prev_nid = el
                    .prev_siblings()
                    .find_map(ElementRef::wrap)
                    .filter(|cand| {
                        selector.trim().is_empty() || matches_jquery_selector(*cand, selector)
                    })
                    .map(|cand| cand.id());
                let out = prev_nid
                    .into_iter()
                    .map(|nid| intern_node(&mut nodes, &mut id_to_idx, nid))
                    .collect();
                DocOut::Ids(out)
            }
            DocOp::Traverse {
                op,
                el_indices,
                selector,
            } => {
                let sel = selector.trim();
                let mut result_nids = Vec::new();
                let mut seen = HashMap::new();

                match op {
                    "parent" => {
                        for &idx in el_indices {
                            if let Some(el) = get_el(&nodes, idx)
                                && let Some(parent_node) = el.parent()
                                && let Some(parent_el) = ElementRef::wrap(parent_node)
                                && (sel.is_empty() || matches_jquery_selector(parent_el, sel))
                                && seen.insert(parent_el.id(), ()).is_none()
                            {
                                result_nids.push(parent_el.id());
                            }
                        }
                    }
                    "children" => {
                        for &idx in el_indices {
                            if let Some(el) = get_el(&nodes, idx) {
                                for child in el.child_elements() {
                                    if (sel.is_empty() || matches_jquery_selector(child, sel))
                                        && seen.insert(child.id(), ()).is_none()
                                    {
                                        result_nids.push(child.id());
                                    }
                                }
                            }
                        }
                    }
                    "filter" => {
                        let elements: Vec<ElementRef<'_>> = el_indices
                            .iter()
                            .filter_map(|&i| get_el(&nodes, i))
                            .collect();
                        for el in filter_elements(&elements, sel) {
                            if seen.insert(el.id(), ()).is_none() {
                                result_nids.push(el.id());
                            }
                        }
                    }
                    "siblings" => {
                        for &idx in el_indices {
                            if let Some(el) = get_el(&nodes, idx) {
                                let self_id = el.id();
                                if let Some(parent_node) = el.parent() {
                                    for sib in parent_node.children().filter_map(ElementRef::wrap) {
                                        if sib.id() != self_id
                                            && (sel.is_empty() || matches_jquery_selector(sib, sel))
                                            && seen.insert(sib.id(), ()).is_none()
                                        {
                                            result_nids.push(sib.id());
                                        }
                                    }
                                }
                            }
                        }
                    }
                    "closest" => {
                        if !sel.is_empty() {
                            for &idx in el_indices {
                                if let Some(el) = get_el(&nodes, idx) {
                                    for anc in el.ancestors().filter_map(ElementRef::wrap) {
                                        if matches_jquery_selector(anc, sel) {
                                            if seen.insert(anc.id(), ()).is_none() {
                                                result_nids.push(anc.id());
                                            }
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }

                let ids = result_nids
                    .into_iter()
                    .map(|nid| intern_node(&mut nodes, &mut id_to_idx, nid))
                    .collect();
                DocOut::Ids(ids)
            }
        }
    })
}

#[derive(Debug, Clone)]
enum JqFilter {
    Contains(String),
    Has(Vec<ParsedBranch>),
    First,
    Last,
    Eq(isize),
}

#[derive(Debug, Clone)]
struct ParsedBranch {
    css: String,
    filters: Vec<JqFilter>,
}

/// Splits a comma-separated selector list respecting parentheses, brackets, quotes, and escapes.
fn split_selector_branches(selector: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for (i, ch) in selector.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            ',' if paren_depth == 0 && bracket_depth == 0 => {
                let part = selector[start..i].trim();
                if !part.is_empty() {
                    parts.push(part);
                }
                start = i + ch.len_utf8();
            }
            _ => {}
        }
    }
    let tail = selector[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

enum BranchParse {
    Ok(ParsedBranch),
    Invalid,
    DepthExceeded,
}

fn parse_selector_branches_with_depth(selector: &str, depth: usize) -> Option<Vec<ParsedBranch>> {
    if depth > MAX_HAS_DEPTH {
        return None;
    }
    let mut branches = Vec::new();
    for raw_branch in split_selector_branches(selector) {
        match parse_branch_with_depth(raw_branch, depth) {
            BranchParse::Ok(branch) => branches.push(branch),
            BranchParse::Invalid => continue,
            BranchParse::DepthExceeded => return None,
        }
    }
    Some(branches)
}

/// Extracts jQuery-only pseudo selectors (`:contains(...)`, `:has(...)`, `:first`, `:last`, `:eq(n)`)
/// while degrading unsupported pseudo-selectors gracefully instead of panicking.
#[cfg(test)]
fn parse_branch(raw: &str) -> Option<ParsedBranch> {
    match parse_branch_with_depth(raw, 0) {
        BranchParse::Ok(branch) => Some(branch),
        BranchParse::Invalid | BranchParse::DepthExceeded => None,
    }
}

fn parse_branch_with_depth(raw: &str, depth: usize) -> BranchParse {
    let mut css = String::with_capacity(raw.len());
    let mut filters = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;

    while i < bytes.len() {
        let Some(ch) = raw[i..].chars().next() else {
            return BranchParse::Invalid;
        };
        if escaped {
            css.push(ch);
            escaped = false;
            i += ch.len_utf8();
            continue;
        }
        if ch == '\\' {
            css.push(ch);
            escaped = true;
            i += ch.len_utf8();
            continue;
        }
        if let Some(q) = quote {
            css.push(ch);
            if ch == q {
                quote = None;
            }
            i += ch.len_utf8();
            continue;
        }
        if ch == ':' && paren_depth == 0 && bracket_depth == 0 && !css.ends_with(':') {
            let rest = &raw[i..];
            if let Some((arg, consumed)) = parse_pseudo_call(rest, ":contains(") {
                filters.push(JqFilter::Contains(unquote(&arg)));
                i += consumed;
                continue;
            }
            if let Some((arg, consumed)) = parse_pseudo_call(rest, ":has(") {
                if depth >= MAX_HAS_DEPTH {
                    return BranchParse::DepthExceeded;
                }
                let Some(inner) = parse_selector_branches_with_depth(arg.trim(), depth + 1) else {
                    return BranchParse::DepthExceeded;
                };
                filters.push(JqFilter::Has(inner));
                i += consumed;
                continue;
            }
            if let Some((arg, consumed)) = parse_pseudo_call(rest, ":eq(") {
                let Ok(n) = arg.trim().parse::<isize>() else {
                    return BranchParse::Invalid;
                };
                filters.push(JqFilter::Eq(n));
                i += consumed;
                continue;
            }
            if let Some(consumed) = match_word_pseudo(rest, ":first") {
                filters.push(JqFilter::First);
                i += consumed;
                continue;
            }
            if let Some(consumed) = match_word_pseudo(rest, ":last") {
                filters.push(JqFilter::Last);
                i += consumed;
                continue;
            }
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            _ => {}
        }
        css.push(ch);
        i += ch.len_utf8();
    }

    let trimmed = css.trim();
    let base_css = if trimmed.is_empty() { "*" } else { trimmed };
    BranchParse::Ok(ParsedBranch {
        css: base_css.to_owned(),
        filters,
    })
}

fn parse_pseudo_call(input: &str, prefix: &str) -> Option<(String, usize)> {
    if input.len() < prefix.len() {
        return None;
    }
    let head = input.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let after = &input[prefix.len()..];
    let mut depth = 1usize;
    let mut bracket_depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (offset, ch) in after.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            '(' if bracket_depth == 0 => depth += 1,
            ')' if bracket_depth == 0 => {
                depth -= 1;
                if depth == 0 {
                    return Some((after[..offset].to_owned(), prefix.len() + offset + 1));
                }
            }
            _ => {}
        }
    }
    None
}

fn match_word_pseudo(input: &str, pseudo: &str) -> Option<usize> {
    let head = input.get(..pseudo.len())?;
    if !head.eq_ignore_ascii_case(pseudo) {
        return None;
    }
    match input[pseudo.len()..].chars().next() {
        None => Some(pseudo.len()),
        Some(c) if !(c.is_ascii_alphanumeric() || c == '-' || c == '_') => Some(pseudo.len()),
        _ => None,
    }
}

fn unquote(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        t[1..t.len() - 1].to_owned()
    } else {
        t.to_owned()
    }
}

fn apply_filters<'a>(
    mut items: Vec<ElementRef<'a>>,
    filters: &[JqFilter],
    depth: usize,
) -> Vec<ElementRef<'a>> {
    for f in filters {
        match f {
            JqFilter::Contains(needle) => {
                items.retain(|el| {
                    let text: String = el.text().collect();
                    text.contains(needle.as_str())
                });
            }
            JqFilter::Has(inner_branches) => {
                if depth >= MAX_HAS_DEPTH {
                    items.clear();
                    return items;
                }
                items.retain(|el| {
                    !select_descendants_parsed(*el, inner_branches, depth + 1).is_empty()
                });
            }
            JqFilter::First => {
                items.truncate(1);
            }
            JqFilter::Last => {
                items = items.into_iter().last().into_iter().collect();
            }
            JqFilter::Eq(idx) => {
                let resolved = if *idx < 0 {
                    items.len() as isize + *idx
                } else {
                    *idx
                };
                if resolved >= 0 && (resolved as usize) < items.len() {
                    items = vec![items[resolved as usize]];
                } else {
                    items.clear();
                }
            }
        }
    }
    items
}

fn select_in_doc<'a>(doc: &'a Html, selector: &str) -> Vec<ElementRef<'a>> {
    let Some(branches) = parse_selector_branches_with_depth(selector, 0) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashMap::new();
    for branch in &branches {
        let Ok(sel) = Selector::parse(&branch.css) else {
            // Gracefully degrade unsupported pseudo-selectors instead of panicking.
            continue;
        };
        let matched = apply_filters(doc.select(&sel).collect(), &branch.filters, 0);
        for el in matched {
            if seen.insert(el.id(), ()).is_none() {
                out.push(el);
            }
        }
    }
    out
}

fn select_descendants<'a>(root: ElementRef<'a>, selector: &str) -> Vec<ElementRef<'a>> {
    let Some(branches) = parse_selector_branches_with_depth(selector, 0) else {
        return Vec::new();
    };
    select_descendants_parsed(root, &branches, 0)
}

fn select_descendants_parsed<'a>(
    root: ElementRef<'a>,
    branches: &[ParsedBranch],
    depth: usize,
) -> Vec<ElementRef<'a>> {
    if depth > MAX_HAS_DEPTH {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = HashMap::new();
    for branch in branches {
        let Ok(sel) = Selector::parse(&branch.css) else {
            continue;
        };
        let matched = apply_filters(root.select(&sel).collect(), &branch.filters, depth);
        for el in matched {
            if seen.insert(el.id(), ()).is_none() {
                out.push(el);
            }
        }
    }
    out
}

fn matches_jquery_selector(el: ElementRef<'_>, selector: &str) -> bool {
    let Some(branches) = parse_selector_branches_with_depth(selector, 0) else {
        return false;
    };
    for branch in branches {
        let Ok(sel) = Selector::parse(&branch.css) else {
            continue;
        };
        if !sel.matches(&el) {
            continue;
        }
        let non_positional: Vec<JqFilter> = branch
            .filters
            .into_iter()
            .filter(|f| matches!(f, JqFilter::Contains(_) | JqFilter::Has(_)))
            .collect();
        if !apply_filters(vec![el], &non_positional, 0).is_empty() {
            return true;
        }
    }
    false
}

fn filter_elements<'a>(elements: &[ElementRef<'a>], selector: &str) -> Vec<ElementRef<'a>> {
    let Some(branches) = parse_selector_branches_with_depth(selector, 0) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashMap::new();
    for branch in &branches {
        let Ok(sel) = Selector::parse(&branch.css) else {
            continue;
        };
        let base: Vec<ElementRef<'a>> = elements
            .iter()
            .copied()
            .filter(|el| sel.matches(el))
            .collect();
        for el in apply_filters(base, &branch.filters, 0) {
            if seen.insert(el.id(), ()).is_none() {
                out.push(el);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_cached_documents_matches_ram_tier() {
        assert_eq!(MAX_CACHED_DOCUMENTS, 3);
        assert_eq!(max_cached_documents_for_tier(RamTier::Low), 2);
        assert_eq!(max_cached_documents_for_tier(RamTier::Standard), 3);
        assert_eq!(max_cached_documents_for_tier(RamTier::High), 3);
    }

    #[test]
    fn slab_evicts_oldest_at_tier_cap_and_dispose_clears_both_structures() {
        let mut low = DomSlabState::new(max_cached_documents_for_tier(RamTier::Low));
        let d0 = low.load("<p>0</p>");
        let d1 = low.load("<p>1</p>");
        let d2 = low.load("<p>2</p>");
        assert_eq!(low.docs.len(), 2);
        assert_eq!(low.order.len(), 2);
        assert!(low.call(&d0, DocOp::Select("p")).is_none());
        assert!(low.call(&d1, DocOp::Select("p")).is_some());
        assert!(low.call(&d2, DocOp::Select("p")).is_some());

        assert!(low.dispose(&d1));
        assert!(!low.dispose(&d1));
        assert!(!low.dispose("bogus"));
        assert_eq!(low.docs.len(), 1);
        assert_eq!(low.order.len(), 1);
        let d3 = low.load("<p>3</p>");
        assert!(low.call(&d2, DocOp::Select("p")).is_some());
        assert!(low.call(&d3, DocOp::Select("p")).is_some());

        let mut std_state = DomSlabState::new(max_cached_documents_for_tier(RamTier::Standard));
        let s0 = std_state.load("<p>0</p>");
        let s1 = std_state.load("<p>1</p>");
        let s2 = std_state.load("<p>2</p>");
        assert_eq!(std_state.docs.len(), 3);
        let s3 = std_state.load("<p>3</p>");
        assert_eq!(std_state.docs.len(), 3);
        assert!(std_state.call(&s0, DocOp::Select("p")).is_none());
        assert!(std_state.call(&s1, DocOp::Select("p")).is_some());
        assert!(std_state.call(&s2, DocOp::Select("p")).is_some());
        assert!(std_state.call(&s3, DocOp::Select("p")).is_some());
    }

    fn build_nested_has(depth: usize, leaf: &str) -> String {
        let mut s = leaf.to_owned();
        for i in (0..depth).rev() {
            s = format!(r#"div[data-d="{i}"]:has({s})"#);
        }
        s
    }

    fn build_nested_divs(depth: usize, inner: &str) -> String {
        let mut s = inner.to_owned();
        for i in (0..depth).rev() {
            s = format!("<div data-d=\"{i}\">{s}</div>");
        }
        s
    }

    #[test]
    fn has_depth_limit_allows_max_and_rejects_deeper_without_overflow() {
        let html_8 = build_nested_divs(MAX_HAS_DEPTH + 1, "<span>leaf</span>");
        let doc_8 = Html::parse_document(&html_8);
        let sel_8 = build_nested_has(MAX_HAS_DEPTH, "span");
        assert!(parse_branch(&sel_8).is_some());
        let matches_8 = select_in_doc(&doc_8, &sel_8);
        assert_eq!(matches_8.len(), 1);
        assert_eq!(matches_8[0].attr("data-d"), Some("0"));

        let sel_9 = build_nested_has(MAX_HAS_DEPTH + 1, "span");
        assert!(parse_branch(&sel_9).is_none());
        assert!(select_in_doc(&doc_8, &sel_9).is_empty());

        let html_empty = "";
        let doc_empty = Html::parse_document(html_empty);
        let sel_2000 = build_nested_has(2000, "span");
        assert!(parse_branch(&sel_2000).is_none());
        assert!(select_in_doc(&doc_empty, &sel_2000).is_empty());

        let deep_html = build_nested_divs(64, "<span>leaf</span>");
        let doc_deep = Html::parse_document(&deep_html);
        assert!(select_in_doc(&doc_deep, &sel_2000).is_empty());

        // Defense-in-depth in apply_filters / select_descendants_parsed.
        let dummy = vec![doc_8.select(&Selector::parse("div").unwrap()).next().unwrap()];
        let leaf_branch = vec![ParsedBranch {
            css: "span".to_owned(),
            filters: Vec::new(),
        }];
        let filter = vec![JqFilter::Has(leaf_branch.clone())];
        assert!(apply_filters(dummy, &filter, MAX_HAS_DEPTH).is_empty());
        let root_el = doc_8.select(&Selector::parse("div").unwrap()).next().unwrap();
        assert!(select_descendants_parsed(root_el, &leaf_branch, MAX_HAS_DEPTH + 1).is_empty());
    }

    #[test]
    fn selector_parser_respects_quotes_escapes_brackets_parens_and_double_colons() {
        // split_selector_branches respects quotes, escapes, parens, and brackets.
        assert_eq!(
            split_selector_branches(r#"a[data-k="x,y"], b[data-v=1,2], c:not(.m, .n), d[x="z\\"], #id\,1"#),
            vec![
                r#"a[data-k="x,y"]"#,
                r#"b[data-v=1,2]"#,
                r#"c:not(.m, .n)"#,
                r#"d[x="z\\"]"#,
                r#"#id\,1"#,
            ]
        );

        // Quoted colon, escaped quote, trailing backslash before quote.
        let b_quoted = parse_branch(r#"a[href="x:first"]"#).unwrap();
        assert_eq!(b_quoted.css, r#"a[href="x:first"]"#);
        assert!(b_quoted.filters.is_empty());

        let b_esc_quote = parse_branch(r#"a[data-k="foo\"bar:last"]:first"#).unwrap();
        assert_eq!(b_esc_quote.css, r#"a[data-k="foo\"bar:last"]"#);
        assert_eq!(b_esc_quote.filters.len(), 1);
        assert!(matches!(b_esc_quote.filters[0], JqFilter::First));

        let b_trailing_bs = parse_branch(r#"a[data-k="foo\\"]:last"#).unwrap();
        assert_eq!(b_trailing_bs.css, r#"a[data-k="foo\\"]"#);
        assert_eq!(b_trailing_bs.filters.len(), 1);
        assert!(matches!(b_trailing_bs.filters[0], JqFilter::Last));

        // Attribute bracket with pseudo-like text does not fail or split.
        let b_attr_eq = parse_branch("[data-k=foo:eq(bad)]").unwrap();
        assert_eq!(b_attr_eq.css, "[data-k=foo:eq(bad)]");
        assert!(b_attr_eq.filters.is_empty());

        // Inside :not(...) parens.
        let b_not = parse_branch(":not(.a:first)").unwrap();
        assert_eq!(b_not.css, ":not(.a:first)");
        assert!(b_not.filters.is_empty());

        // Escaped colon in identifier.
        let b_esc_colon = parse_branch(r#"#id\:last"#).unwrap();
        assert_eq!(b_esc_colon.css, r#"#id\:last"#);
        assert!(b_esc_colon.filters.is_empty());

        // Double-colon pseudo-element.
        let b_pseudo_el = parse_branch("p::first").unwrap();
        assert_eq!(b_pseudo_el.css, "p::first");
        assert!(b_pseudo_el.filters.is_empty());

        // parse_pseudo_call respects brackets and trailing backslash before quote.
        let (arg, _) = parse_pseudo_call(r#":has(a[href="x\\"][data-p=a)b]):last"#, ":has(").unwrap();
        assert_eq!(arg, r#"a[href="x\\"][data-p=a)b]"#);

        // Nested :has(a[href="x:first"]):last matches end-to-end.
        let html = r#"<div id="d1"><a href="x:first">1</a></div><div id="d2"><a href="x:first">2</a></div><div id="d3"><a href="other">3</a></div>"#;
        let doc = Html::parse_document(html);
        let found = select_in_doc(&doc, r#"div:has(a[href="x:first"]):last"#);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].attr("id"), Some("d2"));
    }
}
