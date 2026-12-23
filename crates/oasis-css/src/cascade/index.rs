//! Selector index for efficient rule lookup.
//!
//! Buckets rules by the rightmost (subject) simple selector
//! (ID > class > tag > universal) so that only a small subset of
//! rules is tested against each element.

use rustc_hash::FxHashMap;

use super::super::parser::{Rule, Selector, SimpleSelector, Stylesheet};
use super::ancestor_filter::{AncestorMask, selector_mask};

/// An indexed reference to a specific rule in a specific stylesheet.
#[derive(Debug, Clone, Copy)]
pub(super) struct IndexedRule {
    /// Index into the `stylesheets` slice.
    pub(super) sheet_idx: usize,
    /// Index into the stylesheet's `rules` Vec.
    pub(super) rule_idx: usize,
    /// Global source order counter for cascade ordering.
    pub(super) source_order_base: usize,
}

/// Pre-built index that buckets rules by the rightmost (subject)
/// selector's most specific part. This avoids testing every rule
/// against every element -- only rules whose subject could possibly
/// match are considered.
pub struct SelectorIndex {
    by_id: FxHashMap<String, Vec<IndexedRule>>,
    by_class: FxHashMap<String, Vec<IndexedRule>>,
    by_tag: FxHashMap<String, Vec<IndexedRule>>,
    universal: Vec<IndexedRule>,
    /// The rules with at least one pseudo-element selector (`p::before`),
    /// bucketed the same way. `::before` / `::after` resolution runs for
    /// every element; without this it tested every rule of every sheet
    /// (most of the cascade time on Wikipedia).
    pseudo_element: Option<Box<SelectorIndex>>,
    /// See [`Self::declaration_count`].
    declaration_count: usize,
    /// `[sheet][rule]`: each selector's [`selector_mask`], or an empty
    /// slice when no selector of the rule has one.
    selector_masks: Vec<Vec<Box<[Option<AncestorMask>]>>>,
    uses_hover: bool,
}

/// Whether `:hover` of something other than a link matters to `selector`.
fn uses_hover(selector: &Selector) -> bool {
    let is_link = |p: &SimpleSelector| matches!(p, SimpleSelector::Type(t) if t == "a");
    selector.parts.iter().any(|(compound, _)| {
        compound.parts.iter().any(|part| match part {
            SimpleSelector::PseudoClass(name) => {
                name == "hover" && !compound.parts.iter().any(is_link)
            },
            SimpleSelector::Not(list) | SimpleSelector::Is(list) | SimpleSelector::Where(list) => {
                list.iter().any(uses_hover)
            },
            _ => false,
        })
    })
}

/// Push `entry` unless it is already the bucket's last entry (a rule
/// whose selector list keys the same bucket twice, `.a, .a:hover`).
fn push_once(bucket: &mut Vec<IndexedRule>, entry: IndexedRule) {
    let same =
        |last: &IndexedRule| last.rule_idx == entry.rule_idx && last.sheet_idx == entry.sheet_idx;
    if !bucket.last().is_some_and(same) {
        bucket.push(entry);
    }
}

impl SelectorIndex {
    fn empty() -> Self {
        SelectorIndex {
            by_id: FxHashMap::default(),
            by_class: FxHashMap::default(),
            by_tag: FxHashMap::default(),
            universal: Vec::new(),
            pseudo_element: None,
            declaration_count: 0,
            selector_masks: Vec::new(),
            uses_hover: false,
        }
    }

    /// Whether hovering an element other than a link can change styles.
    pub fn uses_hover(&self) -> bool {
        self.uses_hover
    }

    /// Build a selector index from a list of stylesheets.
    ///
    /// For each rule, inspects the *rightmost* compound selector (the
    /// subject) and files the rule under the most specific bucket
    /// found: ID > class > tag > universal.
    pub fn build(stylesheets: &[&Stylesheet]) -> Self {
        let mut index = Self::empty();
        let mut pseudo = Self::empty();

        let mut source_order: usize = 0;
        for (sheet_idx, sheet) in stylesheets.iter().enumerate() {
            index.selector_masks.push(
                sheet
                    .rules
                    .iter()
                    .map(|rule| {
                        let masks: Box<[_]> =
                            rule.selectors.selectors.iter().map(selector_mask).collect();
                        if masks.iter().all(Option::is_none) {
                            Box::default()
                        } else {
                            masks
                        }
                    })
                    .collect(),
            );
            for (rule_idx, rule) in sheet.rules.iter().enumerate() {
                let entry = IndexedRule {
                    sheet_idx,
                    rule_idx,
                    source_order_base: source_order,
                };
                // Count declarations for source_order advancement.
                source_order += rule.declarations.len();

                index.file(entry, rule);
                index.uses_hover |= rule.selectors.selectors.iter().any(uses_hover);
                if rule
                    .selectors
                    .selectors
                    .iter()
                    .any(|s| super::matching::selector_pseudo_element(s).is_some())
                {
                    pseudo.file(entry, rule);
                }
            }
        }

        index.pseudo_element = Some(Box::new(pseudo));
        index.declaration_count = source_order;
        index
    }

    /// File `entry` (for `rule`) under the buckets of its selectors'
    /// subjects.
    fn file(&mut self, entry: IndexedRule, rule: &Rule) {
        // Examine each selector individually. If a selector's
        // subject has an id/class/tag key, file the rule in
        // that bucket. If any selector has NO such key (e.g.
        // `*:hover`), the rule must also go into `universal`
        // so non-keyed elements can still match it.
        //
        // A selector is filed under ONE key of its subject, the most
        // selective (id > class > tag): an element it matches has every
        // key of the subject, so it still finds the rule there, while
        // e.g. `#nav p.lead` no longer lands on every `<p>`.
        let mut needs_universal = false;
        for selector in &rule.selectors.selectors {
            let subject = selector.parts.last().map_or(&[][..], |s| &s.0.parts[..]);
            let key = |pick: fn(&SimpleSelector) -> Option<&String>| subject.iter().find_map(pick);
            if let Some(id) = key(|s| match s {
                SimpleSelector::Id(id) => Some(id),
                _ => None,
            }) {
                let bucket = self.by_id.entry(id.to_ascii_lowercase()).or_default();
                push_once(bucket, entry);
            } else if let Some(cls) = key(|s| match s {
                SimpleSelector::Class(cls) => Some(cls),
                _ => None,
            }) {
                push_once(self.by_class.entry(cls.clone()).or_default(), entry);
            } else if let Some(tag) = key(|s| match s {
                SimpleSelector::Type(tag) => Some(tag),
                _ => None,
            }) {
                let bucket = self.by_tag.entry(tag.to_ascii_lowercase()).or_default();
                push_once(bucket, entry);
            } else {
                needs_universal = true;
            }
        }
        // If any selector had no id/class/tag key (e.g. `*`,
        // `:hover`, `:not(...)` only), put it in universal.
        if needs_universal {
            self.universal.push(entry);
        }
    }

    /// Total declarations across the indexed sheets: the `source_order`
    /// that follows every stylesheet declaration (inline styles come
    /// after it).
    pub(super) fn declaration_count(&self) -> usize {
        self.declaration_count
    }

    /// The ancestor masks of the selectors of rule `rule_idx` of sheet
    /// `sheet_idx`, in selector order (empty: none to filter on).
    pub(super) fn selector_masks(
        &self,
        sheet_idx: usize,
        rule_idx: usize,
    ) -> &[Option<AncestorMask>] {
        self.selector_masks
            .get(sheet_idx)
            .and_then(|rules| rules.get(rule_idx))
            .map_or(&[], |m| &m[..])
    }

    /// Candidate rules with a pseudo-element selector that might apply
    /// to an element with the given tag, id and classes, in source order.
    pub(super) fn pseudo_element_candidates(
        &self,
        tag: &str,
        tag_lower: &str,
        id: Option<&str>,
        classes: &[&str],
    ) -> Vec<IndexedRule> {
        self.pseudo_element.as_ref().map_or_else(Vec::new, |p| {
            p.candidates_with_lower(tag, tag_lower, id, classes)
        })
    }

    /// Collect candidate rules that might match an element with the
    /// given tag, id, and classes.
    ///
    /// Lowercases the tag name internally. For hot paths with many
    /// elements, prefer [`candidates_with_lower`] to avoid repeated
    /// lowercasing allocations.
    #[cfg(test)]
    pub(super) fn candidates(
        &self,
        tag: &str,
        id: Option<&str>,
        classes: &[&str],
    ) -> Vec<IndexedRule> {
        let tag_lower = tag.to_ascii_lowercase();
        self.candidates_with_lower(tag, &tag_lower, id, classes)
    }

    /// Collect candidate rules using a pre-lowercased tag name.
    ///
    /// Avoids repeated `to_ascii_lowercase()` allocations when the
    /// caller caches lowercased tag names across elements.
    pub(super) fn candidates_with_lower(
        &self,
        _tag: &str,
        tag_lower: &str,
        id: Option<&str>,
        classes: &[&str],
    ) -> Vec<IndexedRule> {
        let mut result = Vec::new();

        // Always include universal rules.
        result.extend_from_slice(&self.universal);

        // Tag bucket.
        if let Some(rules) = self.by_tag.get(tag_lower) {
            result.extend_from_slice(rules);
        }

        // ID bucket.
        if let Some(id) = id {
            let id_lower = id.to_ascii_lowercase();
            if let Some(rules) = self.by_id.get(&id_lower) {
                result.extend_from_slice(rules);
            }
        }

        // Class buckets.
        for cls in classes {
            if let Some(rules) = self.by_class.get(*cls) {
                result.extend_from_slice(rules);
            }
        }

        // Deduplicate by (sheet_idx, rule_idx) since a rule can appear
        // in multiple buckets if its selector has both class and tag.
        result.sort_by_key(|r| (r.sheet_idx, r.rule_idx, r.source_order_base));
        result.dedup_by_key(|r| (r.sheet_idx, r.rule_idx));

        result
    }
}
