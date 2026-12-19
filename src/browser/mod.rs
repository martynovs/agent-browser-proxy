//! Browser backends: desktop Google Chrome / Chromium, Firefox, and `terminal-browser`.

mod chrome;
mod firefox;
mod terminal;

#[cfg(test)]
mod tests;

pub use chrome::{build_chrome_args, build_ssh_chrome_args, find_chrome_bin, find_chrome_in_paths};
pub use firefox::{
    build_firefox_args, find_firefox_bin, find_firefox_in_paths, render_firefox_user_js,
    write_firefox_user_js,
};
pub use terminal::{
    build_ssh_tb_args, build_tb_args, parse_browsers_json, parse_page_targets, BrowserInfo,
    BrowserPane,
};
