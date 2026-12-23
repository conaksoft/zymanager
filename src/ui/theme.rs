//! Colours and fonts. Colours are small tokens resolved when drawing, so they follow light and dark mode.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2_app_kit::{NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSColor, NSFont, NSFontDescriptorSystemDesignRounded};
use objc2_foundation::NSArray;

use crate::core::caches::Ecosystem;
use crate::monitor::system::Pressure;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Tone {
    Label,
    Secondary,
    Tertiary,
    /// Quiet text on the sidebar, whose see-through background swallows the system's own greys.
    Quiet,
    /// Black in light mode, white in dark: for faint fills and lines.
    Primary,
    White,
    /// Text on a selected table row.
    Selected,
    Window,
    // Brand
    Indigo,
    /// The lighter end of the hero card, the same in both modes.
    Dusk,
    Violet,
    Teal,
    Cyan,
    Amber,
    Red,
    // Darker in light mode, where the bright brand colours are hard to read as text.
    TealInk,
    CyanInk,
    AmberInk,
    VioletInk,
    // Tool families
    Android,
    Flutter,
    Node,
    Python,
    Php,
    Rust,
    Homebrew,
    Apps,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Color {
    tone: Tone,
    /// Percent.
    alpha: u8,
}

impl From<Tone> for Color {
    fn from(tone: Tone) -> Color {
        Color { tone, alpha: 100 }
    }
}

impl Tone {
    pub fn alpha(self, alpha: f64) -> Color {
        Color { tone: self, alpha: (alpha * 100.0).round().clamp(0.0, 100.0) as u8 }
    }

    fn base(self) -> Retained<NSColor> {
        let both = |hex| dynamic(hex, hex);
        match self {
            Tone::Label => NSColor::labelColor(),
            Tone::Secondary => NSColor::secondaryLabelColor(),
            Tone::Tertiary => NSColor::tertiaryLabelColor(),
            Tone::Quiet => dynamic(0x6A6A70, 0xA9A9B0),
            Tone::Primary => dynamic(0x000000, 0xFFFFFF),
            Tone::White => both(0xFFFFFF),
            Tone::Selected => NSColor::alternateSelectedControlTextColor(),
            Tone::Window => NSColor::windowBackgroundColor(),
            Tone::Indigo => both(0x0E1330),
            Tone::Dusk => both(0x3B2A8C),
            Tone::Violet => dynamic(0x3B2A8C, 0x6E5BD6),
            Tone::Teal => both(0x2EE6C5),
            Tone::Cyan => both(0x22B8F0),
            Tone::Amber => both(0xFFB547),
            Tone::Red => dynamic(0xD92C41, 0xFF5C6E),
            Tone::TealInk => dynamic(0x0E9E86, 0x2EE6C5),
            Tone::CyanInk => dynamic(0x0B84B8, 0x22B8F0),
            Tone::AmberInk => dynamic(0xC47A00, 0xFFB547),
            Tone::VioletInk => dynamic(0x5B48C8, 0xA99BFF),
            Tone::Android => dynamic(0x3FA85A, 0x7BD88F),
            Tone::Flutter => dynamic(0x3E7FE0, 0x6DA8FF),
            Tone::Node => dynamic(0x6AA812, 0xA3E635),
            Tone::Python => dynamic(0xC99300, 0xFFD166),
            Tone::Php => dynamic(0x7565E6, 0x9B8CFF),
            Tone::Rust => dynamic(0xC2562B, 0xF28C5E),
            Tone::Homebrew => dynamic(0xD9742F, 0xFF9F6B),
            Tone::Apps => dynamic(0xC95AAE, 0xF08BD6),
        }
    }
}

impl Color {
    pub fn with_alpha(self, alpha: f64) -> Color {
        self.tone.alpha(alpha)
    }

    pub fn ns(self) -> Retained<NSColor> {
        thread_local! {
            static CACHE: RefCell<HashMap<Color, Retained<NSColor>>> = RefCell::new(HashMap::new());
        }
        CACHE.with_borrow_mut(|cache| {
            cache
                .entry(self)
                .or_insert_with(|| {
                    let base = self.tone.base();
                    if self.alpha == 100 { base } else { base.colorWithAlphaComponent(self.alpha as f64 / 100.0) }
                })
                .clone()
        })
    }
}

fn srgb(hex: u32) -> Retained<NSColor> {
    let part = |shift: u32| (hex >> shift & 0xFF) as f64 / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(part(16), part(8), part(0), 1.0)
}

fn dynamic(light: u32, dark: u32) -> Retained<NSColor> {
    let (light, dark) = (srgb(light), srgb(dark));
    let provider = RcBlock::new(move |appearance: NonNull<NSAppearance>| {
        // SAFETY: AppKit passes a valid appearance. The returned colour outlives the call: the block owns it.
        let color = if is_dark(unsafe { appearance.as_ref() }) { &dark } else { &light };
        NonNull::from(&**color)
    });
    // SAFETY: the provider returns a valid colour, as required.
    unsafe { NSColor::colorWithName_dynamicProvider(None, &provider) }
}

pub fn is_dark(appearance: &NSAppearance) -> bool {
    // SAFETY: constants of AppKit.
    let (light, dark) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
    let best = appearance.bestMatchFromAppearancesWithNames(&NSArray::from_slice(&[light, dark]));
    best.is_some_and(|name| &*name == dark)
}

impl Ecosystem {
    pub fn tint(self) -> Tone {
        match self {
            Ecosystem::Xcode => Tone::CyanInk,
            Ecosystem::Android => Tone::Android,
            Ecosystem::Flutter => Tone::Flutter,
            Ecosystem::Node => Tone::Node,
            Ecosystem::Python => Tone::Python,
            Ecosystem::Php => Tone::Php,
            Ecosystem::Rust => Tone::Rust,
            Ecosystem::Homebrew => Tone::Homebrew,
            Ecosystem::Apps => Tone::Apps,
        }
    }
}

impl Pressure {
    pub fn tint(self) -> Tone {
        match self {
            Pressure::Normal => Tone::TealInk,
            Pressure::Warning => Tone::AmberInk,
            Pressure::Critical => Tone::Red,
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Pressure::Normal => "checkmark.circle.fill",
            Pressure::Warning => "exclamationmark.triangle.fill",
            Pressure::Critical => "exclamationmark.octagon.fill",
        }
    }
}

// Fonts

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
    Bold,
}

impl Weight {
    pub fn value(self) -> f64 {
        // NSFontWeightRegular, …Medium, …Semibold, …Bold
        match self {
            Weight::Regular => 0.0,
            Weight::Medium => 0.23,
            Weight::Semibold => 0.3,
            Weight::Bold => 0.4,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Family {
    /// System font with digits of equal width, so changing numbers don't wobble.
    System,
    Rounded,
    Mono,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Font {
    /// In tenths of a point.
    size: u16,
    weight: Weight,
    family: Family,
}

pub const fn font(size: u16, weight: Weight) -> Font {
    Font { size: size * 10, weight, family: Family::System }
}

pub const fn rounded(size: u16, weight: Weight) -> Font {
    Font { size: size * 10, weight, family: Family::Rounded }
}

pub const fn mono(size: u16) -> Font {
    Font { size: size * 10, weight: Weight::Regular, family: Family::Mono }
}

impl Font {
    pub fn ns(self) -> Retained<NSFont> {
        thread_local! {
            static CACHE: RefCell<HashMap<Font, Retained<NSFont>>> = RefCell::new(HashMap::new());
        }
        let make = || {
            let (size, weight) = (self.size as f64 / 10.0, self.weight.value());
            match self.family {
                Family::Mono => NSFont::monospacedSystemFontOfSize_weight(size, weight),
                Family::System => NSFont::monospacedDigitSystemFontOfSize_weight(size, weight),
                Family::Rounded => {
                    let base = NSFont::monospacedDigitSystemFontOfSize_weight(size, weight);
                    // SAFETY: a constant of AppKit.
                    let design = base.fontDescriptor().fontDescriptorWithDesign(unsafe { NSFontDescriptorSystemDesignRounded });
                    design.and_then(|d| NSFont::fontWithDescriptor_size(&d, size)).unwrap_or(base)
                }
            }
        };
        CACHE.with_borrow_mut(|cache| cache.entry(self).or_insert_with(make).clone())
    }
}

pub const HEADLINE: Font = font(13, Weight::Semibold);
pub const BODY: Font = font(13, Weight::Regular);
pub const BODY_MEDIUM: Font = font(13, Weight::Medium);
pub const CALLOUT: Font = font(12, Weight::Regular);
pub const CALLOUT_MEDIUM: Font = font(12, Weight::Medium);
pub const CALLOUT_BOLD: Font = font(12, Weight::Semibold);
pub const CAPTION: Font = font(11, Weight::Regular);
pub const CAPTION_MEDIUM: Font = font(11, Weight::Medium);
pub const SMALL_BOLD: Font = font(10, Weight::Semibold);
