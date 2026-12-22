//! Go programs: each carries the list of modules it was built from, with
//! their checksums. The license texts come from those very modules, from Go's
//! public proxy.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::Path;

use hidecore_core::licenses::{Part, Program};
use sha2::{Digest, Sha256};

use crate::cache::hex;
use crate::{Gathered, texts};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Module {
    pub path: String,
    pub version: String,
    /// `h1:…`, over all of its files. Empty for the program's own.
    pub sum: String,
}

/// What a Go program says of how it was built.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Built {
    pub go: String,
    /// Its own package, such as `github.com/docker/cli/cmd/docker`.
    pub package: String,
    /// Its own module first.
    pub modules: Vec<Module>,
    pub cgo: bool,
}

const MAGIC: &[u8] = b"\xff Go buildinf:";

/// Reads it from a program, or from each half of one for two processors.
/// Empty for what is no Go program.
pub fn built(program: &[u8]) -> Vec<Built> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = find(&program[from..], MAGIC) {
        let start = from + at;
        from = start + MAGIC.len();
        if let Some(built) = read_built(&program[start..]) {
            found.push(built);
        }
    }
    found
}

pub fn find(text: &[u8], wanted: &[u8]) -> Option<usize> {
    let first = wanted[0];
    let mut from = 0;
    while let Some(at) = text[from..].iter().position(|byte| *byte == first) {
        from += at;
        if text[from..].starts_with(wanted) {
            return Some(from);
        }
        from += 1;
    }
    None
}

/// The format since Go 1.18: a header of 32 bytes whose flags say that two
/// strings follow, each after its length.
fn read_built(at: &[u8]) -> Option<Built> {
    const INLINE: u8 = 2;
    if at.get(MAGIC.len() + 1)? & INLINE == 0 {
        return None;
    }
    let (go, rest) = string(at.get(32..)?)?;
    let (info, _) = string(rest)?;
    if !go.starts_with(b"go") {
        return None;
    }
    // Between two marks of 16 bytes each.
    let info = info.get(16..info.len().checked_sub(16)?)?;
    let mut built = Built {
        go: String::from_utf8_lossy(go).split(' ').next()?.to_owned(),
        ..Built::default()
    };
    for line in String::from_utf8_lossy(info).lines() {
        let words: Vec<_> = line.split('\t').collect();
        let word = |index: usize| words.get(index).copied().unwrap_or_default().to_owned();
        let module = || Module {
            path: word(1),
            version: word(2),
            sum: word(3),
        };
        match words[0] {
            "path" => built.package = word(1),
            "mod" | "dep" => built.modules.push(module()),
            // Takes the place of the one before it.
            "=>" => *built.modules.last_mut()? = module(),
            "build" => built.cgo |= words[1] == "CGO_ENABLED=1",
            _ => {}
        }
    }
    Some(built)
}

fn string(text: &[u8]) -> Option<(&[u8], &[u8])> {
    let (mut len, mut shift, mut at) = (0_usize, 0, 0);
    loop {
        let byte = *text.get(at)?;
        at += 1;
        len |= usize::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift > 28 {
            return None;
        }
    }
    let rest = &text[at..];
    (len <= rest.len()).then(|| rest.split_at(len))
}

/// Capitals are written `!c` where the proxy keeps its files.
fn escaped(text: &str) -> String {
    let mut escaped = String::new();
    for c in text.chars() {
        if c.is_ascii_uppercase() {
            escaped.push('!');
        }
        escaped.push(c.to_ascii_lowercase());
    }
    escaped
}

impl Module {
    fn file(&self) -> String {
        format!("go/{}@{}.zip", escaped(&self.path), escaped(&self.version))
    }

    fn url(&self) -> String {
        let (path, version) = (escaped(&self.path), escaped(&self.version));
        format!("https://proxy.golang.org/{path}/@v/{version}.zip")
    }
}

/// A module's files that matter here.
struct Content {
    /// At its top.
    main: Vec<String>,
    /// Of what it has copied from others.
    inner: Vec<String>,
    /// The list of a program that is not a module: `vendor.mod`, `vendor.sum`.
    vendored: Option<(String, String)>,
}

fn open(module: &Module, file: &Path) -> io::Result<Content> {
    let mut zip = zip::ZipArchive::new(fs::File::open(file)?).map_err(io::Error::other)?;
    let top = format!("{}@{}/", module.path, module.version);
    let mut sums = BTreeMap::new();
    let mut content = Content {
        main: Vec::new(),
        inner: Vec::new(),
        vendored: None,
    };
    let (mut list, mut list_sums) = (None, None);
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).map_err(io::Error::other)?;
        let name = file.name().map_err(io::Error::other)?.into_owned();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        sums.insert(name.clone(), hex(&Sha256::digest(&bytes)));
        let inside = name.strip_prefix(&top).unwrap_or(&name);
        match inside {
            "vendor.mod" => list = Some(texts::clean(&bytes)),
            "vendor.sum" => list_sums = Some(texts::clean(&bytes)),
            _ => {}
        }
        if !texts::is_license(inside) || inside.contains("testdata/") {
            continue;
        }
        let text = texts::clean(&bytes);
        let to = if inside.contains('/') {
            &mut content.inner
        } else {
            &mut content.main
        };
        if !text.is_empty() && !to.contains(&text) {
            to.push(text);
        }
    }
    content.vendored = list.zip(list_sums);
    if !module.sum.is_empty() {
        // Go's own checksum: over the checksums, in the order of the names.
        let lines: String = sums
            .iter()
            .map(|(name, sum)| format!("{sum}  {name}\n"))
            .collect();
        let found = format!("h1:{}", base64(&Sha256::digest(lines)));
        if found != module.sum {
            fs::remove_file(file)?;
            return Err(io::Error::other(format!(
                "{} {}: its checksum is {found}, not {}",
                module.path, module.version, module.sum
            )));
        }
    }
    Ok(content)
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for chunk in bytes.chunks(3) {
        let number = chunk
            .iter()
            .fold(0_u32, |number, byte| number << 8 | u32::from(*byte));
        let number = number << (8 * (3 - chunk.len()));
        for index in 0..4 {
            if index <= chunk.len() {
                let letter = number >> (18 - 6 * index) & 63;
                text.push(char::from(LETTERS[letter as usize]));
            } else {
                text.push('=');
            }
        }
    }
    text
}

/// Finds the checksums a program does not have, its own and those of a build
/// with its modules beside it, in Go's public list.
fn look_up(gathered: &Gathered, modules: &mut [Module]) -> io::Result<()> {
    let wanted = |module: &Module| {
        let (path, version) = (escaped(&module.path), escaped(&module.version));
        let url = format!("https://sum.golang.org/lookup/{path}@{version}");
        (url, format!("sum/{path}@{version}"))
    };
    let without = |module: &&mut Module| module.sum.is_empty();
    let lookups: Vec<_> = modules
        .iter_mut()
        .filter(without)
        .map(|module| wanted(module))
        .collect();
    gathered.cache.get_all(&lookups)?;
    for module in modules.iter_mut().filter(without) {
        let answer = fs::read_to_string(gathered.cache.path(&wanted(module).1))?;
        let start = format!("{} {} h1:", module.path, module.version);
        let line = answer.lines().find(|line| line.starts_with(&start));
        let line = line.ok_or_else(|| {
            io::Error::other(format!("no checksum of {} {}", module.path, module.version))
        })?;
        module.sum = line.rsplit(' ').next().unwrap_or_default().to_owned();
    }
    Ok(())
}

/// The modules of a `vendor.mod` that the program really has: their names are
/// in it, with every function.
fn vendored(list: &str, sums: &str, program: &[u8]) -> Vec<Module> {
    let mut modules = Vec::new();
    for line in list.lines() {
        let line = line.trim().trim_start_matches("require ");
        let mut words = line.split_whitespace();
        let (Some(path), Some(version)) = (words.next(), words.next()) else {
            continue;
        };
        if !path.contains('.') || !version.starts_with('v') {
            continue;
        }
        let start = format!("{path} {version} h1:");
        let sum = sums.lines().find(|line| line.starts_with(&start));
        let within = [format!("{path}."), format!("{path}/")];
        if !within
            .iter()
            .any(|name| find(program, name.as_bytes()).is_some())
        {
            continue;
        }
        modules.push(Module {
            path: path.to_owned(),
            version: version.to_owned(),
            sum: sum
                .and_then(|line| line.rsplit(' ').next())
                .unwrap_or_default()
                .to_owned(),
        });
    }
    modules
}

/// Lists a Go program and its modules. `whole`: its license texts are not
/// enough, and all of its sources go along, as for one that has a library in
/// it that its reader may replace (LGPL).
///
/// Returns `None` for what is no Go program, and otherwise whether C code may
/// be in it.
pub fn gather(gathered: &mut Gathered, file: &Path, whole: bool) -> io::Result<Option<bool>> {
    let program = fs::read(file)?;
    let halves = built(&program);
    if halves.is_empty() {
        return Ok(None);
    }
    let mut cgo = false;
    for mut built in halves {
        cgo |= built.cgo;
        go_itself(gathered, &built.go)?;
        if built.modules.is_empty() {
            // Docker's command line is not built as a module.
            let Some(path) = built.package.strip_suffix("/cmd/docker") else {
                gathered.problem(format!("{}: it does not say what is in it", file.display()));
                continue;
            };
            let mut own = Module {
                path: path.to_owned(),
                version: format!("v{}+incompatible", gathered.known.docker),
                sum: String::new(),
            };
            look_up(gathered, std::slice::from_mut(&mut own))?;
            let zip = gathered.cache.get(&own.url(), &own.file())?;
            let Some((list, sums)) = open(&own, &zip)?.vendored else {
                gathered.problem(format!("{path}: no vendor.mod"));
                continue;
            };
            // The version we ask for is the one that is there.
            if find(&program, gathered.known.docker.as_bytes()).is_none() {
                let docker = gathered.known.docker.clone();
                gathered.problem(format!("{}: not of Docker {docker}", file.display()));
            }
            built.modules.push(own);
            built.modules.extend(vendored(&list, &sums, &program));
        }
        look_up(gathered, &mut built.modules)?;
        let wanted: Vec<_> = built
            .modules
            .iter()
            .map(|one| (one.url(), one.file()))
            .collect();
        gathered.cache.get_all(&wanted)?;
        for module in &built.modules {
            one(gathered, module, whole)?;
        }
    }
    Ok(Some(cgo))
}

fn one(gathered: &mut Gathered, module: &Module, whole: bool) -> io::Result<()> {
    let zip = gathered.cache.path(&module.file());
    let (path, version) = (&module.path, &module.version);
    if module.sum.is_empty() {
        gathered.problem(format!("{path} {version}: no checksum"));
    }
    let content = open(module, &zip)?;
    let license = match gathered.known.go.get(path) {
        Some(license) => license.clone(),
        None => {
            let mut names = Vec::new();
            for text in &content.main {
                match gathered.texts.identify(text) {
                    Some(name) if !texts::is_usual(&name) => gathered.problem(format!(
                        "{path} {version}: its text looks like {name}. Read it, and say in \
                         known.toml what it is"
                    )),
                    Some(name) => {
                        for name in name.split(" AND ") {
                            if !names.iter().any(|one| one == name) {
                                names.push(name.to_owned());
                            }
                        }
                    }
                    // Words about a license are not one: a NOTICE, a list of
                    // authors. That a license is there is seen below.
                    None => {}
                }
            }
            names.join(" AND ")
        }
    };
    let sources = texts::parse(&license).is_ok_and(|license| texts::asks_for_sources(&license));
    if whole || sources {
        let file = format!("{}@{version}.zip", path.replace('/', "-"));
        gathered.source(&zip, "go", &file)?;
    }
    let mut texts = content.main;
    for text in content.inner {
        if !texts.contains(&text) {
            texts.push(text);
        }
    }
    let program = Program {
        part: Part::Docker,
        name: path.clone(),
        version: version.clone(),
        license,
        from: format!("https://pkg.go.dev/{path}@{version}"),
        sources: false,
        texts: Vec::new(),
    };
    gathered.add(program, texts);
    Ok(())
}

/// Go's own library is in every program.
fn go_itself(gathered: &mut Gathered, version: &str) -> io::Result<()> {
    let text = gathered
        .cache
        .get("https://go.dev/LICENSE?m=text", "go/LICENSE")?;
    let text = texts::clean(&fs::read(text)?);
    if gathered.texts.identify(&text).as_deref() != Some("BSD-3-Clause") {
        gathered.problem("Go: its license is not what it was");
    }
    let program = Program {
        part: Part::Docker,
        name: "Go".to_owned(),
        version: version.trim_start_matches("go").to_owned(),
        license: "BSD-3-Clause".to_owned(),
        from: "https://go.dev".to_owned(),
        sources: false,
        texts: Vec::new(),
    };
    gathered.add(program, vec![text]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(info: &str) -> Vec<u8> {
        let mut bytes = b"\x7fELF and more".to_vec();
        bytes.extend(MAGIC);
        bytes.extend([8, 2]);
        bytes.resize(12 + 32 + 1, 0);
        let mut add = |text: &[u8]| {
            let (low, high) = (text.len() & 0x7f, text.len() >> 7);
            bytes.extend([low as u8 | 0x80, high as u8]);
            bytes.extend(text);
        };
        add(b"go1.27.5 X:none");
        let mark = [b'#'; 16];
        add(&[&mark, info.as_bytes(), &mark].concat());
        bytes
    }

    #[test]
    fn a_program_says_what_is_in_it() {
        let info = "path\texample.com/a/cmd\n\
                    mod\texample.com/a\tv1.0.0\t\n\
                    dep\tgithub.com/B/b\tv2.0.0\th1:b\n\
                    dep\texample.com/c\tv1.0.0\n\
                    =>\texample.com/d\tv0.1.0\th1:d\n\
                    build\tCGO_ENABLED=1\n";
        let mut two = program(info);
        two.extend(program(info));
        let found = built(&two);
        assert_eq!(found.len(), 2);
        let built = &found[0];
        assert_eq!((&*built.go, built.cgo), ("go1.27.5", true));
        let names: Vec<_> = built.modules.iter().map(|one| &*one.path).collect();
        assert_eq!(names, ["example.com/a", "github.com/B/b", "example.com/d"]);
        assert_eq!(built.modules[2].sum, "h1:d");
        let url = built.modules[1].url();
        assert_eq!(
            url,
            "https://proxy.golang.org/github.com/!b/b/@v/v2.0.0.zip"
        );
        assert!(super::built(b"\xff Go buildinf: no").is_empty());
    }

    #[test]
    fn only_what_a_program_uses() {
        let list = "module github.com/docker/cli\n\nrequire (\n\
                    \texample.com/a v1.0.0\n\texample.com/b v1.0.0 // indirect\n)\n";
        let sums = "example.com/b v1.0.0 h1:x=\nexample.com/b v1.0.0/go.mod h1:y=\n";
        let found = vendored(
            list,
            sums,
            b"..example.com/b/inner.(*T).Do..example.com/ab.F",
        );
        assert_eq!(found.len(), 1);
        assert_eq!(
            (&*found[0].path, &*found[0].sum),
            ("example.com/b", "h1:x=")
        );
    }

    #[test]
    fn as_go_writes_checksums() {
        assert_eq!(base64(b"any carnal pleas"), "YW55IGNhcm5hbCBwbGVhcw==");
        assert_eq!(base64(b"any carnal pleasu"), "YW55IGNhcm5hbCBwbGVhc3U=");
    }
}
