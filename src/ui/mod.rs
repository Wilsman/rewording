use rune::Icon;

pub mod bubble;
pub mod model_stats;
pub mod pill;
pub mod playground;
pub mod settings;
pub mod tour;

/// The dice that marks a reroll.
pub static DICE: Icon = Icon {
    name: "rewording-dice",
    view: 16.0,
    body: r#"<rect x="2.5" y="2.5" width="11" height="11" rx="2.5" stroke="currentColor" fill="none"/><circle cx="5.6" cy="5.6" r="1.1" fill="currentColor"/><circle cx="8" cy="8" r="1.1" fill="currentColor"/><circle cx="10.4" cy="10.4" r="1.1" fill="currentColor"/>"#,
};
