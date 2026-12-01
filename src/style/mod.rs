//! Styling for map features.
//!
//! A subset of MapCSS (JOSM variant); see the `mapcss` submodule for the
//! parser and evaluator.

pub mod custom;
pub mod mapcss;
pub mod syntax;

pub use mapcss::{
    Direction, DirectionStyle, Fill, NodeStyle, ParseError, Stylesheet, TextPosition, TextStyle,
    WayStyle,
};
