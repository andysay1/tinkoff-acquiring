//! Типы запросов и ответов, по разделам API.

pub mod customers;
pub mod deals;
pub mod payments;
pub mod payouts;
pub mod sbp;
pub mod three_ds;
pub mod wallets;

pub use customers::*;
pub use deals::*;
pub use payments::*;
pub use payouts::*;
pub use sbp::*;
pub use three_ds::*;
pub use wallets::*;
