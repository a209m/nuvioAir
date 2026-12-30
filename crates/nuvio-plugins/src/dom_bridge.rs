use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use nuvio_core::RamTier;
use rquickjs::function::Func;
use rquickjs::{Ctx, Result as JsResult};
use scraper::{ElementRef, Html, Selector};

pub const MAX_CACHED_DOCUMENTS: usize = 3;
pub const MAX_HTML_BYTES: usize = 4 * 1024 * 1024;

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
    Has(String),
    First,
    Last,
    Eq(isize),
}

#[derive(Debug, Clone)]
struct ParsedBranch {
    css: String,
    filters: Vec<JqFilter>,
}

/// Splits a comma-separated selector list respecting parentheses and quotes.
fn split_selector_branches(selector: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut paren_depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for (i, ch) in selector.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            ',' if paren_depth == 0 => {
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

/// Extracts jQuery-only pseudo selectors (`:contains(...)`, `:has(...)`, `:first`, `:last`, `:eq(n)`)
/// while degrading unsupported pseudo-selectors gracefully instead of panicking.
fn parse_branch(raw: &str) -> Option<ParsedBranch> {
    let mut css = String::with_capacity(raw.len());
    let mut filters = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b':' {
            let rest = &raw[i..];
            if let Some((arg, consumed)) = parse_pseudo_call(rest, ":contains(") {
                filters.push(JqFilter::Contains(unquote(&arg)));
                i += consumed;
                continue;
            }
            if let Some((arg, consumed)) = parse_pseudo_call(rest, ":has(") {
                filters.push(JqFilter::Has(arg.trim().to_owned()));
                i += consumed;
                continue;
            }
            if let Some((arg, consumed)) = parse_pseudo_call(rest, ":eq(") {
                let n = arg.trim().parse::<isize>().ok()?;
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
        let ch = raw[i..].chars().next()?;
        css.push(ch);
        i += ch.len_utf8();
    }

    let trimmed = css.trim();
    let base_css = if trimmed.is_empty() { "*" } else { trimmed };
    Some(ParsedBranch {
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
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (offset, ch) in after.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => depth += 1,
            ')' => {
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

fn apply_filters<'a>(mut items: Vec<ElementRef<'a>>, filters: &[JqFilter]) -> Vec<ElementRef<'a>> {
    for f in filters {
        match f {
            JqFilter::Contains(needle) => {
                items.retain(|el| {
                    let text: String = el.text().collect();
                    text.contains(needle.as_str())
                });
            }
            JqFilter::Has(inner_sel) => {
                items.retain(|el| !select_descendants(*el, inner_sel).is_empty());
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
    let mut out = Vec::new();
    let mut seen = HashMap::new();
    for raw_branch in split_selector_branches(selector) {
        let Some(branch) = parse_branch(raw_branch) else {
            continue;
        };
        let Ok(sel) = Selector::parse(&branch.css) else {
            // Gracefully degrade unsupported pseudo-selectors instead of panicking.
            continue;
        };
        let matched = apply_filters(doc.select(&sel).collect(), &branch.filters);
        for el in matched {
            if seen.insert(el.id(), ()).is_none() {
                out.push(el);
            }
        }
    }
    out
}

fn select_descendants<'a>(root: ElementRef<'a>, selector: &str) -> Vec<ElementRef<'a>> {
    let mut out = Vec::new();
    let mut seen = HashMap::new();
    for raw_branch in split_selector_branches(selector) {
        let Some(branch) = parse_branch(raw_branch) else {
            continue;
        };
        let Ok(sel) = Selector::parse(&branch.css) else {
            continue;
        };
        let matched = apply_filters(root.select(&sel).collect(), &branch.filters);
        for el in matched {
            if seen.insert(el.id(), ()).is_none() {
                out.push(el);
            }
        }
    }
    out
}

fn matches_jquery_selector(el: ElementRef<'_>, selector: &str) -> bool {
    for raw_branch in split_selector_branches(selector) {
        let Some(branch) = parse_branch(raw_branch) else {
            continue;
        };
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
        if !apply_filters(vec![el], &non_positional).is_empty() {
            return true;
        }
    }
    false
}

fn filter_elements<'a>(elements: &[ElementRef<'a>], selector: &str) -> Vec<ElementRef<'a>> {
    let mut out = Vec::new();
    let mut seen = HashMap::new();
    for raw_branch in split_selector_branches(selector) {
        let Some(branch) = parse_branch(raw_branch) else {
            continue;
        };
        let Ok(sel) = Selector::parse(&branch.css) else {
            continue;
        };
        let base: Vec<ElementRef<'a>> = elements
            .iter()
            .copied()
            .filter(|el| sel.matches(el))
            .collect();
        for el in apply_filters(base, &branch.filters) {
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
}
