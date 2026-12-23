//! The Content Security Policy of the loaded page: the policy from its
//! response headers plus those of `<meta http-equiv>` elements, which
//! apply only to what follows them.

use crate::html::dom::{Document, NodeId, NodeKind, TagName};
use crate::loader::csp::{CspPolicy, InlineKind, parse_meta_csp};

/// Policies of one page by document position.
///
/// Built once from the parsed document: metas that scripts insert later
/// are not enforced, and removing one lifts nothing.
#[derive(Default)]
pub(crate) struct PageCsp {
    /// From the response headers: in force from the start.
    header: Option<CspPolicy>,
    /// `(meta element, header and metas up to and including it)`, in
    /// document order.
    metas: Vec<(NodeId, CspPolicy)>,
}

impl PageCsp {
    /// `doc` must be fresh from the parser, whose node ids ascend in
    /// document order.
    pub(crate) fn new(header: Option<CspPolicy>, doc: &Document) -> Self {
        let mut metas: Vec<(NodeId, CspPolicy)> = Vec::new();
        // Only children of <head> count (HTML §4.2.5.3).
        let head = doc.head().map(|h| doc.nodes[h].children.as_slice());
        for &id in head.unwrap_or_default() {
            let NodeKind::Element(elem) = &doc.nodes[id].kind else {
                continue;
            };
            let is_csp = elem.tag == TagName::Meta
                && elem
                    .get_attribute("http-equiv")
                    .is_some_and(|v| v.eq_ignore_ascii_case("content-security-policy"));
            if is_csp && let Some(policy) = elem.get_attribute("content").and_then(parse_meta_csp) {
                let before = metas.last().map(|(_, p)| p).or(header.as_ref());
                let policy = match before {
                    Some(before) => before.clone().and(policy),
                    None => policy,
                };
                metas.push((id, policy));
            }
        }
        Self { header, metas }
    }

    /// The policy for element `id` of the page's document: without the
    /// metas after it, if the parser created it before them.
    pub(crate) fn at(&self, doc: &Document, id: NodeId) -> Option<&CspPolicy> {
        if doc.is_slot_reused(id) {
            // Inserted by a script, whatever its id.
            return self.full();
        }
        let before = self.metas.partition_point(|(meta, _)| *meta < id);
        match before.checked_sub(1) {
            Some(last) => Some(&self.metas[last].1),
            None => self.header.as_ref(),
        }
    }

    /// The policy once the whole page is parsed.
    pub(crate) fn full(&self) -> Option<&CspPolicy> {
        self.metas.last().map(|(_, p)| p).or(self.header.as_ref())
    }
}

/// Mark the elements of `doc` whose `style` attribute the policy that
/// `policy_at` returns for them (`style-src-attr` / `style-src`) refuses:
/// the attribute stays readable but declares nothing.
pub(crate) fn refuse_style_attributes<'a>(
    doc: &mut Document,
    policy_at: impl Fn(&Document, NodeId) -> Option<&'a CspPolicy>,
) {
    let refused: Vec<NodeId> = (0..doc.nodes.len())
        .filter(|&id| {
            let style = doc.element(id).and_then(|e| e.get_attribute("style"));
            style.is_some_and(|css| style_attribute_refused(policy_at(doc, id), css))
        })
        .collect();
    for id in refused {
        doc.set_style_refused(id, true);
    }
}

/// Whether `policy` refuses the `style` attribute text `css`.
pub(crate) fn style_attribute_refused(policy: Option<&CspPolicy>, css: &str) -> bool {
    let refused = policy.is_some_and(|p| !p.allows_inline(InlineKind::StyleAttribute, None, css));
    if refused {
        log::warn!("CSP style-src blocked an inline style=\"\" attribute");
    }
    refused
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::tokenizer::Tokenizer;
    use crate::html::tree_builder::TreeBuilder;
    use crate::loader::csp::parse_csp;

    fn parse(html: &str) -> Document {
        TreeBuilder::build(Tokenizer::new(html).tokenize())
    }

    fn by_id(doc: &Document, id: &str) -> NodeId {
        doc.get_element_by_id(id).unwrap()
    }

    #[test]
    fn metas_apply_to_what_follows_and_add_up() {
        let mut doc = parse(
            "<html><head><style id=a></style>\
             <meta http-equiv='CONTENT-security-policy' content=\"script-src 'none'\">\
             <style id=b></style>\
             <meta http-equiv=Content-Security-Policy content=\"style-src 'none'\">\
             <meta http-equiv=Content-Security-Policy content='sandbox'>\
             <style id=c></style></head><body><p id=d>x</p></body></html>",
        );
        let csp = PageCsp::new(Some(parse_csp("img-src 'none'")), &doc);
        let count = |doc: &Document, id| {
            csp.at(doc, by_id(doc, id))
                .map_or(0, |p| p.policies().len())
        };
        assert_eq!(["a", "b", "c", "d"].map(|id| count(&doc, id)), [1, 2, 3, 3]);
        assert_eq!(csp.full().unwrap().policies().len(), 3);

        // A script-made element in the slot of an early one does not
        // inherit its exemption.
        let a = by_id(&doc, "a");
        doc.remove_child(a);
        doc.free_subtree(a);
        let kind = doc.nodes[by_id(&doc, "b")].kind.clone();
        assert_eq!(doc.add_node(kind), a);
        assert_eq!(csp.at(&doc, a).unwrap().policies().len(), 3);
    }

    #[test]
    fn metas_outside_head_are_ignored() {
        let doc = parse(
            "<html><head><title>t</title></head><body><p id=p>x</p><div>\
             <meta http-equiv=Content-Security-Policy content=\"script-src 'none'\">\
             </div></body></html>",
        );
        assert!(PageCsp::new(None, &doc).full().is_none());
    }
}
