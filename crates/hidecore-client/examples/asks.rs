//! Stands in the tests for the app, which `ssh` starts to ask something.

fn main() {
    #[cfg(unix)]
    hidecore_client::remote::help();
}
