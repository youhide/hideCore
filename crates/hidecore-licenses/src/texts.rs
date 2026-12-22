//! Licenses: what an expression means for us, and which one a text is.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;

use spdx::detection::scan::{ScanMode, Scanner};
use spdx::detection::{Store, TextData};
use spdx::expression::ExprNode;
use spdx::{Expression, ParseMode};

/// What may be linked into our own programs, which are MIT or Apache-2.0. MPL
/// asks for the sources of its own files and of nothing else.
const IN_OUR_PROGRAMS: [&str; 14] = [
    "0BSD",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "BSL-1.0",
    "CC0-1.0",
    "ISC",
    "MIT",
    "MIT-0",
    "MPL-2.0",
    "Unicode-3.0",
    "Unlicense",
    "Zlib",
    "OpenSSL",
];

/// What we expect of a text that a program reads. Anything else is for a person
/// to look at, once: see `known.toml`.
const USUAL: [&str; 7] = [
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "MIT",
    "MPL-2.0",
    "Unlicense",
];

/// Whether what a text was taken for can be right.
pub fn is_usual(names: &str) -> bool {
    names.split(" AND ").all(|name| USUAL.contains(&name))
}

/// Reads an expression, in the looser ways people write them too.
pub fn parse(text: &str) -> Result<Expression, String> {
    if text.trim().is_empty() {
        return Err("no license".to_owned());
    }
    Expression::parse_mode(text, ParseMode::LAX)
        .map_err(|error| format!("a license we do not know, {text}: {}", error.reason))
}

/// Whether every way to use it asks for its sources.
pub fn asks_for_sources(license: &Expression) -> bool {
    !license.evaluate(|one| one.license.id().is_some_and(|id| !id.is_copyleft()))
}

/// Whether it can be linked into our own programs.
pub fn fits_ours(license: &Expression) -> bool {
    license.evaluate(|one| {
        let id = one.license.id();
        id.is_some_and(|id| IN_OUR_PROGRAMS.contains(&id.name))
    })
}

/// The texts of the licenses in an expression, for a program without its own.
pub fn canonical(license: &Expression) -> Vec<String> {
    let mut texts = Vec::new();
    for node in license.iter() {
        if let ExprNode::Req(one) = node
            && let Some(id) = one.req.license.id()
        {
            let text = clean(id.text().as_bytes());
            if !texts.contains(&text) {
                texts.push(text);
            }
            if let Some(exception) = one.req.addition.as_ref().and_then(|one| one.id()) {
                let text = clean(exception.text().as_bytes());
                if !texts.contains(&text) {
                    texts.push(text);
                }
            }
        }
    }
    texts
}

/// Whether a file with this name says how the program may be used.
pub fn is_license(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    // Sources that deal with licenses, and what covers only the manual.
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    let source = [
        "go", "rs", "c", "h", "py", "js", "ts", "sh", "json", "yml", "yaml", "toml", "docs",
        "tmpl", "html", "in", "am", "hcl", "spdx", "pl", "css", "png",
    ];
    if source.contains(&extension) || name.contains("-docs") {
        return false;
    }
    [
        "license",
        "licence",
        "copying",
        "copyright",
        "notice",
        "unlicense",
        "patents",
    ]
    .iter()
    .any(|start| name.starts_with(start))
        || name.ends_with("-license")
        || name.ends_with(".license")
}

/// A text as it is shown: valid, with the line ends of Unix.
pub fn clean(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(text).replace("\r\n", "\n");
    let lines: Vec<_> = text.lines().map(str::trim_end).collect();
    lines.join("\n").trim_matches('\n').to_owned()
}

/// Tells which license a text is.
pub struct Texts {
    store: Store,
    seen: RefCell<HashMap<String, Option<String>>>,
}

impl Texts {
    pub fn load() -> io::Result<Self> {
        Ok(Self {
            store: Store::load_inline().map_err(|error| io::Error::other(format!("{error:?}")))?,
            seen: RefCell::default(),
        })
    }

    /// The expression for a text, which may hold more than one license.
    pub fn identify(&self, text: &str) -> Option<String> {
        if let Some(found) = self.seen.borrow().get(text) {
            return found.clone();
        }
        let found = self.look(text);
        self.seen
            .borrow_mut()
            .insert(text.to_owned(), found.clone());
        found
    }

    fn look(&self, text: &str) -> Option<String> {
        let found = self.look_in_store(text)?;
        // Pixar's is Apache's with a few words changed, and what is nearest to
        // a copy that leaves out Apache's appendix.
        let names = found.split(" AND ").map(|name| match name {
            "Pixar" if !text.contains("Pixar") => "Apache-2.0",
            name => name,
        });
        let mut names: Vec<_> = names.collect();
        names.dedup();
        Some(names.join(" AND "))
    }

    fn look_in_store(&self, text: &str) -> Option<String> {
        const SURE: f32 = 0.9;
        let data = TextData::new(text);
        let whole = self.store.analyze(&data);
        if whole.score >= SURE {
            return Some(whole.name.to_owned());
        }
        // One with words around it.
        let optimized = Scanner::new(&self.store).confidence_threshold(SURE);
        if let Some(found) = optimized.optimize(true).scan(&data).license {
            return Some(found.name.to_owned());
        }
        let scanner = Scanner::with_scan_mode(&self.store, ScanMode::top_down());
        let scanner = scanner.confidence_threshold(SURE);
        let several = scanner.scan(&data);
        let mut names: Vec<_> = several
            .containing
            .iter()
            .map(|one| one.license.name)
            .collect();
        names.sort_unstable();
        names.dedup();
        (!names.is_empty()).then(|| names.join(" AND "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_asks_for_sources() {
        let asks = |text| asks_for_sources(&parse(text).unwrap());
        assert!(asks("GPL-2.0-only"));
        assert!(asks(
            "GPL-3.0-or-later AND ( GPL-2.0-or-later OR LGPL-3.0-or-later )"
        ));
        assert!(asks("MPL-2.0 AND MIT"));
        assert!(!asks("BSD-3-Clause OR GPL-2.0-only"));
        assert!(!asks("MIT/Apache-2.0"));
        assert!(!asks("Apache-2.0 WITH LLVM-exception"));
        assert!(parse("Our own").is_err());
        assert!(parse("").is_err());
    }

    #[test]
    fn what_fits_our_programs() {
        let fits = |text| fits_ours(&parse(text).unwrap());
        assert!(fits("MIT OR GPL-3.0-only"));
        assert!(fits("Apache-2.0 AND ISC"));
        assert!(!fits("GPL-3.0-or-later"));
        assert!(!fits("MIT AND LGPL-2.1-only"));
    }

    #[test]
    fn names_of_license_files() {
        for name in [
            "LICENSE",
            "a/LICENSE-MIT",
            "COPYING.LIB",
            "NOTICE.txt",
            "LICENCE.md",
        ] {
            assert!(is_license(name), "{name}");
        }
        for name in [
            "license.go",
            "README",
            "LICENSE.docs",
            "licenses/index.html",
        ] {
            assert!(!is_license(name), "{name}");
        }
    }

    #[test]
    fn texts_are_known_again() {
        let texts = Texts::load().unwrap();
        let mit = spdx::license_id("MIT").unwrap().text();
        assert_eq!(texts.identify(mit).as_deref(), Some("MIT"));
        assert_eq!(texts.identify("Do as you please."), None);
        let apache = spdx::license_id("Apache-2.0").unwrap().text();
        let short = apache.split("END OF TERMS").next().unwrap();
        assert_eq!(texts.identify(short).as_deref(), Some("Apache-2.0"));
        assert!(is_usual("MIT AND Apache-2.0") && !is_usual("GPL-2.0+"));
        // Two in one file.
        let apache = spdx::license_id("Apache-2.0").unwrap().text();
        let both = texts.identify(&format!("{apache}\n\n{mit}")).unwrap();
        assert!(both.contains("Apache-2.0"), "{both}");
    }
}
