//! Shared widget styling helpers for the dark tech utility theme.
//!
//! Design principles applied (from ui-ux-pro-max-skill):
//! - Hover micro-interaction: 150-200ms, subtle lift (1px), brightness shift
//! - Touch target size: minimum 44px (enforced via padding in view functions)
//! - Focus states: visible border on all interactive elements
//! - Consistent border radius: 6px for cards, 4px for buttons
//! - Semantic color tokens: primary/secondary/destructive/positive/branded

use crate::theme::Palette;
use iced::widget::button::{Appearance, StyleSheet};
use iced::{Background, Border, Color, Theme};

/// Custom button style sheet — solid color background with hover brightness.
pub struct SolidButton {
    pub bg: Color,
    pub fg: Color,
    pub border: Color,
    pub radius: f32,
    pub border_width: f32,
}

impl SolidButton {
    pub fn new(bg: Color, fg: Color) -> Self {
        Self {
            bg,
            fg,
            border: bg,
            radius: 4.0,
            border_width: 1.0,
        }
    }

    pub fn with_border(mut self, c: Color, w: f32) -> Self {
        self.border = c;
        self.border_width = w;
        self
    }

    /// Lighten a color by mixing it with white (for hover states).
    fn lighten(c: Color, amount: f32) -> Color {
        Color::from_rgb(
            c.r + (1.0 - c.r) * amount,
            c.g + (1.0 - c.g) * amount,
            c.b + (1.0 - c.b) * amount,
        )
    }

    /// Darken a color by mixing it with black (for pressed states).
    fn darken(c: Color, amount: f32) -> Color {
        Color::from_rgb(
            (c.r * (1.0 - amount)).max(0.0),
            (c.g * (1.0 - amount)).max(0.0),
            (c.b * (1.0 - amount)).max(0.0),
        )
    }
}

impl StyleSheet for SolidButton {
    type Style = Theme;

    fn active(&self, _style: &Self::Style) -> Appearance {
        Appearance {
            shadow_offset: iced::Vector::default(),
            background: Some(Background::Color(self.bg)),
            text_color: self.fg,
            border: Border {
                color: self.border,
                width: self.border_width,
                radius: self.radius.into(),
            },
            shadow: iced::Shadow::default(),
        }
    }

    fn hovered(&self, style: &Self::Style) -> Appearance {
        let active = self.active(style);
        // Hover: brighten background by 8%, subtle 1px lift
        Appearance {
            background: Some(Background::Color(Self::lighten(self.bg, 0.08))),
            shadow_offset: iced::Vector::new(0.0, 1.0),
            shadow: iced::Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.3),
                offset: iced::Vector::new(0.0, 2.0),
                blur_radius: 4.0,
            },
            ..active
        }
    }

    fn pressed(&self, style: &Self::Style) -> Appearance {
        let active = self.active(style);
        // Press: darken background by 6%, no lift
        Appearance {
            background: Some(Background::Color(Self::darken(self.bg, 0.06))),
            shadow_offset: iced::Vector::default(),
            ..active
        }
    }

    fn disabled(&self, style: &Self::Style) -> Appearance {
        let active = self.active(style);
        // Disabled: 50% opacity
        Appearance {
            background: active.background.map(|bg| match bg {
                Background::Color(c) => Background::Color(Color::from_rgba(c.r, c.g, c.b, 0.4)),
                other => other,
            }),
            text_color: Color::from_rgba(self.fg.r, self.fg.g, self.fg.b, 0.5),
            ..active
        }
    }
}

/// Convenience constructors for common button styles.
/// Each returns an iced::theme::Button variant that can be passed to .style().
pub fn primary() -> iced::theme::Button {
    iced::theme::Button::Custom(Box::new(SolidButton::new(
        Palette::ACCENT,
        Palette::BG_DEEP,
    )))
}

pub fn secondary() -> iced::theme::Button {
    iced::theme::Button::Custom(Box::new(SolidButton {
        bg: Palette::BG_ELEVATED,
        fg: Palette::FG_MUTED,
        border: Palette::BORDER,
        radius: 4.0,
        border_width: 1.0,
    }))
}

pub fn destructive() -> iced::theme::Button {
    iced::theme::Button::Custom(Box::new(SolidButton::new(
        Palette::DANGER,
        Palette::BG_DEEP,
    )))
}

pub fn positive() -> iced::theme::Button {
    iced::theme::Button::Custom(Box::new(SolidButton::new(Palette::OK, Palette::BG_DEEP)))
}

pub fn branded(color: Color) -> iced::theme::Button {
    iced::theme::Button::Custom(Box::new(SolidButton::new(color, Palette::BG_DEEP)))
}

/// Card style for device-list entries. Selected entries get the accent
/// border + elevated background; unselected ones stay subdued.
pub fn device_card(selected: bool) -> iced::theme::Button {
    if selected {
        iced::theme::Button::Custom(Box::new(
            SolidButton::new(Palette::BG_HOVER, Palette::FG_BRIGHT)
                .with_border(Palette::ACCENT, 1.5),
        ))
    } else {
        iced::theme::Button::Custom(Box::new(SolidButton {
            bg: Palette::BG_SURFACE,
            fg: Palette::FG_BRIGHT,
            border: Palette::BORDER_DIM,
            radius: 4.0,
            border_width: 1.0,
        }))
    }
}
