//! Orvyn Worlds: playable generated worlds, streamed to players.
//!
//! A world game on Orvyn names a model and a world (a prompt, a starting image). When someone
//! plays, Orvyn's API checks they may (access, payment, the model's licence where they are) and
//! signs a session token. The player's browser opens a WebSocket here; this server runs the world
//! model (or the built-in dream world), sends frames as the player holds keys, stops at the time
//! the token allows, and reports the seconds used back to Orvyn.

pub mod dream;
pub mod model;
pub mod server;
pub mod token;
