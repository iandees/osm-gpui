//! Styling for map features.
//!
//! Currently exposes a minimal subset of MapCSS (JOSM variant) — enough
//! to color ways/nodes and set line weight and node size per tag
//! pattern. See `mapcss` submodule for the parser and evaluator.

pub mod custom;
pub mod mapcss;
pub mod syntax;

pub use mapcss::{
    Direction, DirectionStyle, Fill, NodeStyle, ParseError, Stylesheet, TextPosition, TextStyle,
    WayStyle,
};
