//! A computed style shared by everything that shows it.

use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use super::ComputedStyle;

/// A [`ComputedStyle`] that is cheap to clone.
///
/// The styles of a page, its layout boxes and every word of their text
/// hold the same style, and it is some 2 KB. Reading goes through `Deref`;
/// changing one that others hold gives the changer a copy of its own
/// (`DerefMut` is [`Arc::make_mut`]), so it behaves like a value.
#[derive(Debug, Clone, Default)]
pub struct SharedStyle(Arc<ComputedStyle>);

impl SharedStyle {
    /// Whether the two are one style in memory (which equal ones need not
    /// be).
    pub fn ptr_eq(a: &Self, b: &Self) -> bool {
        Arc::ptr_eq(&a.0, &b.0)
    }
}

impl From<ComputedStyle> for SharedStyle {
    fn from(style: ComputedStyle) -> Self {
        Self(Arc::new(style))
    }
}

impl Deref for SharedStyle {
    type Target = ComputedStyle;

    fn deref(&self) -> &ComputedStyle {
        &self.0
    }
}

impl DerefMut for SharedStyle {
    fn deref_mut(&mut self) -> &mut ComputedStyle {
        Arc::make_mut(&mut self.0)
    }
}

impl PartialEq for SharedStyle {
    fn eq(&self, other: &Self) -> bool {
        // (A style with a NaN in it is not equal to itself, but nothing
        // needs doing about one that did not change.)
        Self::ptr_eq(self, other) || self.0 == other.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_one_holder_leaves_the_others() {
        let mut a = SharedStyle::from(ComputedStyle::default());
        let b = a.clone();
        assert!(SharedStyle::ptr_eq(&a, &b));
        a.opacity = 0.5;
        assert_eq!(b.opacity, 1.0);
        assert!(!SharedStyle::ptr_eq(&a, &b));
        assert_ne!(a, b);
        a.opacity = 1.0;
        assert_eq!(a, b);
    }

    #[test]
    fn reading_does_not_unshare() {
        let a = SharedStyle::from(ComputedStyle::default());
        let mut b = a.clone();
        let _ = (a.opacity, b.font_size);
        assert!(SharedStyle::ptr_eq(&a, &b));
        // A sole holder changes it in place.
        drop(a);
        let before: *const ComputedStyle = &*b;
        b.opacity = 0.5;
        assert!(std::ptr::eq(before, &*b));
    }
}
