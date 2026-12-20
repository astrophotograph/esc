// Library exports for the telescope control application

pub mod catalog;
pub mod commands;
pub mod core;
pub mod database;
pub mod events;
pub mod guard;
pub mod imaging;
pub mod planning;
pub mod state;
pub mod streaming;
pub mod stretch;
pub mod settings;
pub mod telescope;
pub mod view;
pub mod web;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_greet_command() {
        let result = commands::greet("Test");
        assert!(result.contains("Hello"));
        assert!(result.contains("Test"));
        assert!(result.contains("EESC"));
    }
}
