mod core {
    pub use dbadmin;
}

#[path = "mod.rs"]
mod share;
pub use share::*;
