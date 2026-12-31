use std::cell::RefCell;

use cuprite_wire_kicad_lib::deferred::ExternalLibrary;

use super::*;
use crate::{
    project::Package,
    test_util::{TempDir, zip},
};

const AMP: &[u8] = b".subckt amp 1 2\n.ends\n";
const AUX: &[u8] = b"* aux\n";
const DIODE: &[u8] = b".model d1 D\n";

/// A crate `parts` whose `Cargo.toml` declares `amp` (two files in an archive) and `page` (with only a
/// page), and whose source declares `amp` again and `d1.lib` in the same archive.
fn project(dir: &TempDir) -> Vec<Package> {
    let hashes = |text: &str| {
        text.replace("AMP", &sha256_hex(AMP))
            .replace("AUX", &sha256_hex(AUX))
            .replace("DIODE", &sha256_hex(DIODE))
    };
    let manifest = hashes(
        r#"
[package.metadata.cuprite_wire.models.amp]
url = "https://example.com/get/models.zip?v=1"
page = "https://example.com/amp"
files = { "amp.lib" = "AMP", "sub/aux.lib" = "AUX" }

[package.metadata.cuprite_wire.models.page]
page = "https://example.com/page"
files = { "page.lib" = "AUX" }
"#,
    );
    let source = hashes(
        r#"
spice_part! { struct Amp { library: external {
    url: "https://example.com/get/models.zip?v=1",
    page: "https://example.com/amp",
    files: { "sub/aux.lib" => "AUX", "amp.lib" => "AMP" },
    entry: "amp.lib",
} } }
spice_part! { struct Diode { library: external {
    url: "https://example.com/get/models.zip?v=1",
    files: { "d1.lib" => "DIODE" },
} } }
spice_part! { struct Bad { library: external { url: URL, files: { "bad.lib" => "AUX" } } } }
"#,
    );
    vec![Package {
        name: "parts".into(),
        version: "1.0.0".into(),
        manifest: dir.write("parts/Cargo.toml", manifest.as_bytes()),
        sources: [(dir.write("parts/src/lib.rs", source.as_bytes()).parent())
            .unwrap()
            .to_path_buf()]
        .into(),
    }]
}

fn store(dir: &TempDir) -> Store {
    let models = dir.path().join("models").to_str().unwrap().to_string();
    Store::with_env(move |name| (name == "CUPRITE_WIRE_MODELS_DIR").then(|| models.clone()))
        .unwrap()
}

/// Runs `run` on the project in `dir`; returns its result and what it printed.
fn with_app(
    dir: &TempDir,
    run: impl FnOnce(&mut App) -> Result<(), String>,
) -> (Result<(), String>, String) {
    let (models, unreadable) = models::collect(&project(dir)).unwrap();
    assert_eq!(unreadable.len(), 1, "{unreadable:?}");
    assert!(
        unreadable[0].starts_with("parts 1.0.0, src/lib.rs:12: `url` cannot be read"),
        "{unreadable:?}"
    );
    let mut out = Vec::new();
    let result = run(&mut App {
        models,
        store: store(dir),
        out: &mut out,
    });
    (result, String::from_utf8(out).unwrap())
}

fn archive() -> Vec<u8> {
    zip(&[
        ("readme.txt", b"hello"),
        ("v1/AMP.LIB", AMP),
        ("v1/aux.lib", AUX),
        ("d1.lib", DIODE),
    ])
}

/// Runs `fetch` with `content` for every URL; returns the URLs too.
fn fetch(
    dir: &TempDir,
    names: &[&str],
    content: &Result<Vec<u8>, String>,
) -> (Result<(), String>, String, Vec<String>) {
    let urls = RefCell::new(Vec::new());
    let names: Vec<String> = names.iter().map(ToString::to_string).collect();
    let (result, out) = with_app(dir, |app| {
        app.fetch(
            &names,
            &|url| {
                urls.borrow_mut().push(url.to_string());
                content.clone()
            },
            &mut |_| Ok(true),
        )
    });
    (result, out, urls.into_inner())
}

#[test]
fn test_fetch() {
    let dir = TempDir::new();
    let (result, out, urls) = fetch(&dir, &["amp", "d1.lib"], &Ok(archive()));
    result.unwrap();
    assert_eq!(
        urls,
        ["https://example.com/get/models.zip?v=1"],
        "one download"
    );
    assert!(
        out.contains(
            "get it from https://example.com/get/models.zip?v=1 (see https://example.com/amp)"
        ),
        "{out}"
    );
    assert!(
        out.contains("amp (amp.lib, sub/aux.lib): put into"),
        "{out}"
    );
    let (result, out) = with_app(&dir, |app| {
        let amp = app.store.dir_of(&app.models[0]);
        assert_eq!(std::fs::read(amp.join("sub/aux.lib")).unwrap(), AUX);
        assert_eq!(std::fs::read_dir(&amp).unwrap().count(), 2, "nothing else");
        app.list()
    });
    result.unwrap();
    for expected in [
        "\namp (amp.lib, sub/aux.lib): there\n",
        "\n  used by parts 1.0.0 (amp in Cargo.toml, src/lib.rs:2)\n",
        "\npage (page.lib): missing\n  get it from the page https://example.com/page\n",
        "\nd1.lib: there\n",
    ] {
        assert!(out.contains(expected), "{expected:?} in {out}");
    }
    // Nothing is downloaded again; what has only a page has to be downloaded by hand.
    let (result, _, urls) = fetch(&dir, &[], &Ok(archive()));
    let message = result.unwrap_err();
    assert!(urls.is_empty());
    assert!(
        message.starts_with("1 model still missing\npage (page.lib):"),
        "{message}"
    );
    assert!(message.contains("from https://example.com/page, then run `cargo cuprite add <file>`"));
    let (result, out, _) = fetch(&dir, &["amp"], &Ok(archive()));
    result.unwrap();
    assert_eq!(out, "all the models are there\n");
}

#[test]
fn test_fetch_failures() {
    let dir = TempDir::new();
    let failed = |names: &[&str], content| fetch(&dir, names, &content).0.unwrap_err();
    // A new version of a file: the hashes are shown.
    let content = zip(&[("v2/amp.lib", b"new"), ("aux.lib", AUX)]);
    let message = failed(&["amp"], Ok(content));
    let (old, new) = (sha256_hex(AMP), sha256_hex(b"new"));
    let expected = format!("amp.lib with the SHA-256 {old} is not there (v2/amp.lib has {new})");
    assert!(message.contains(&expected), "{message}");
    assert!(!message.contains("aux.lib with"), "{message}");
    let message = failed(
        &["amp"],
        Ok(b"\n<!DOCTYPE html><title>Log in</title>".to_vec()),
    );
    assert!(message.contains("gave a web page"), "{message}");
    let message = failed(&["parts"], Err("no network".into()));
    assert!(message.starts_with("3 models still missing"), "{message}");
    assert!(message.contains("no network"), "{message}");
    let message = failed(&["opa"], Ok(Vec::new()));
    assert!(message.contains("is called \"opa\""), "{message}");
    // Not confirmed.
    let (result, _) = with_app(&dir, |app| {
        app.fetch(&[], &|_| panic!("downloaded"), &mut |question| {
            assert!(question.contains("Download 2 models into "), "{question}");
            Ok(false)
        })
    });
    assert_eq!(result.unwrap_err(), "nothing was downloaded");
}

#[test]
fn test_add() {
    let dir = TempDir::new();
    let add = |path: PathBuf| with_app(&dir, |app| app.add(&[path]));
    // One of the two files of `amp`.
    let (result, _) = add(dir.write("downloads/my.lib", AMP));
    let message = result.unwrap_err();
    assert!(
        message.starts_with("1 model still not complete\namp (amp.lib, sub/aux.lib): sub/aux.lib"),
        "{message}"
    );
    // The other, which is `page.lib` too, in a directory.
    dir.write("downloads/sub/aux.lib", AUX);
    let (result, out) = add(dir.path().join("downloads"));
    result.unwrap();
    assert_eq!(out.lines().count(), 3, "{out}");
    let (result, _) = add(dir.write("models.zip", &archive()));
    result.unwrap();
    with_app(&dir, |app| {
        for model in &app.models {
            app.store.check(model).unwrap();
        }
        Ok(())
    })
    .0
    .unwrap();
    let (result, _) = add(dir.write("other.lib", b"other"));
    assert!(result.unwrap_err().starts_with("no file is one"));
}

/// An archive that unpacks to too much does not keep the others from being read.
#[test]
fn test_huge_archive() {
    let dir = TempDir::new();
    let zeros = vec![0; archive::MAX_UNPACKED as usize + 1];
    let huge = zip(&[("zeros.bin", &zeros), ("d1.lib", DIODE)]);
    let limit = "unpacks to more than 1 MiB";

    let path = dir.write("downloads/a.zip", &huge);
    let (result, _) = with_app(&dir, |app| app.add(std::slice::from_ref(&path)));
    assert!(result.unwrap_err().starts_with("no file is one"));
    // It is read before the other one.
    let other = dir.write("downloads/b.zip", &archive());
    let (result, out) = with_app(&dir, |app| app.add(&[path.clone(), other]));
    result.unwrap();
    assert!(out.contains("d1.lib"), "{out}");

    let message = hash(&[path], false, &mut Vec::new()).unwrap_err();
    assert!(message.contains(limit), "{message}");

    // All the models that fail are reported, with the reason.
    let dir = TempDir::new();
    let message = fetch(&dir, &["parts"], &Ok(huge)).0.unwrap_err();
    assert!(message.starts_with("3 models still missing"), "{message}");
    assert!(message.contains(limit), "{message}");
}

#[test]
fn test_changed_file() {
    let dir = TempDir::new();
    let path = with_path(&dir);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"something else").unwrap();
    let (_, out) = with_app(&dir, |app| app.list());
    assert!(out.contains("\nd1.lib: not usable\n"), "{out}");
    fetch(&dir, &["d1.lib"], &Ok(DIODE.to_vec())).0.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), DIODE);
}

/// The path of `d1.lib`.
fn with_path(dir: &TempDir) -> PathBuf {
    let (models, _) = models::collect(&project(dir)).unwrap();
    let model = models.iter().find(|model| model.title() == "d1.lib");
    store(dir).dir_of(model.unwrap()).join("d1.lib")
}

/// The models and the warnings of a crate with `source`, whose `Cargo.toml` declares `amp` (two files),
/// and which is after a crate that declares `other.lib`.
fn collected(source: &str) -> (Vec<Model>, Vec<String>) {
    let dir = TempDir::new();
    let hashes = |text: &str| {
        text.replace("AMP", &sha256_hex(AMP))
            .replace("AUX", &sha256_hex(AUX))
    };
    let package = |name: &str, manifest: &str, source: &str| {
        let source = dir.write(&format!("{name}/src/lib.rs"), hashes(source).as_bytes());
        Package {
            name: name.into(),
            version: "1.0.0".into(),
            manifest: dir.write(&format!("{name}/Cargo.toml"), hashes(manifest).as_bytes()),
            sources: [source.parent().unwrap().to_path_buf()].into(),
        }
    };
    let other = r#"
[package.metadata.cuprite_wire.models.other]
page = "https://example.com/other"
files = { "other.lib" = "AMP" }
"#;
    let amp = r#"
[package.metadata.cuprite_wire.models.amp]
page = "https://example.com/amp"
files = { "amp.lib" = "AMP", "aux.lib" = "AUX" }
"#;
    models::collect(&[package("other", other, ""), package("parts", amp, source)]).unwrap()
}

/// What can be read of a declaration in a source is a declaration, as one in a macro.
#[test]
fn test_read_from_code() {
    let (models, warnings) = collected(
        r#"
fn a() -> ExternalLibrary {
    spice::ExternalLibrary::new([("a.lib", "AMP"), ("b.lib", "AUX"),])
        .with_url("https://example.com/a.zip")
        .with_page("https://example.com/a")
        .with_entry("b.lib")
        .clone()
}
"#,
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    let model = models.iter().find(|model| model.title() == "a.lib, b.lib");
    let expected = ExternalLibrary::new([("a.lib", sha256_hex(AMP)), ("b.lib", sha256_hex(AUX))])
        .with_url("https://example.com/a.zip")
        .with_page("https://example.com/a")
        .with_entry("b.lib");
    assert_eq!(model.unwrap().library(), &expected);
}

/// A declaration that cannot be read is no warning if the `Cargo.toml` of the crate has it.
#[test]
fn test_declared_as_well() {
    for source in [
        // The files can be read.
        r#"ExternalLibrary::new([("aux.lib", "AUX"), ("amp.lib", "AMP")]).with_url(URL)"#,
        r#"let a = ExternalLibrary::new([("amp.lib", "AMP"), ("aux.lib", "AUX")]); a.with_url("https://a.b")"#,
        r#"m! { library: external { url: $url, entry: "amp.lib", files: { "amp.lib" => "AMP", "aux.lib" => "AUX" } } }"#,
        r#"m! { library: external { files: { "amp.lib" => "AMP", "aux.lib" => "AUX" }, $($rest)* } }"#,
        // Only their names, or some of the hashes.
        r#"ExternalLibrary::new([("amp.lib", HASH), ("aux.lib", hashes::OTHER)]).with_page("https://a.b")"#,
        r#"ExternalLibrary::new([("amp.lib", "AMP"), ("aux.lib", HASH)])"#,
        r#"m! { library: external { url: $url, entry: $entry, files: { "amp.lib" => $a, "aux.lib" => $b } } }"#,
    ] {
        let (models, warnings) = collected(source);
        assert!(warnings.is_empty(), "{source}: {warnings:?}");
        assert_eq!(models.len(), 2, "{source}");
    }
}

#[test]
fn test_not_declared_as_well() {
    let unread = "cannot be read without compiling the crate";
    for (source, expected) in [
        // Another hash than that in Cargo.toml, other files, or those of another crate.
        (
            r#"ExternalLibrary::new([("amp.lib", "AUX"), ("aux.lib", "AUX")]).with_url(URL)"#,
            unread,
        ),
        (
            r#"ExternalLibrary::new([("amp.lib", "AUX"), ("aux.lib", HASH)]).with_url(URL)"#,
            unread,
        ),
        (
            r#"m! { library: external { url: $url, entry: "amp.lib", files: { "amp.lib" => "AUX", "aux.lib" => $b } } }"#,
            unread,
        ),
        (
            r#"ExternalLibrary::new([("amp.lib", HASH)]).with_page("https://a.b")"#,
            unread,
        ),
        (
            r#"ExternalLibrary::new([("other.lib", "AMP")]).with_url(URL)"#,
            unread,
        ),
        (
            r#"m! { library: external { url: $url, files: { "other.lib" => "AMP" } } }"#,
            unread,
        ),
        // The names of the files cannot be read.
        ("ExternalLibrary::new(files)", unread),
        ("files.map(ExternalLibrary::new)", unread),
        (
            r#"ExternalLibrary::new([("amp.lib", "AMP"), (AUX_LIB, "AUX")])"#,
            unread,
        ),
        (
            r#"m! { library: external { url: $url, files: { "amp.lib" => $a, "aux.lib" => $b $(, $n => $h)* } } }"#,
            unread,
        ),
        // What can be read is wrong.
        (
            r#"ExternalLibrary::new([("amp.lib", HASH), ("aux.lib", "12")])"#,
            "is not a SHA-256",
        ),
        (
            r#"ExternalLibrary::new([("amp.lib", "AMP"), ("aux.lib", "AUX")]).with_url("ftp://a.b")"#,
            "is not an https:// URL",
        ),
        (
            r#"m! { library: external { url: $url, entry: "amp.lib", files: { "amp.lib" => "AMP", "aux.lib" => "AUX" }, uri: "" } }"#,
            "unknown key `uri`",
        ),
        (
            r#"m! { library: external { url: $url, files: { "amp.lib" => "AMP", "aux.lib" => "AUX" } } }"#,
            "the library has several files",
        ),
    ] {
        let (_, warnings) = collected(source);
        assert_eq!(warnings.len(), 1, "{source}");
        assert!(warnings[0].contains(expected), "{source}: {warnings:?}");
    }
}

#[test]
fn test_hash() {
    let dir = TempDir::new();
    let files = [
        dir.write("a.lib", AMP),
        dir.write("b.zip", &zip(&[("sub/b.lib", AUX)])),
    ];
    let hashed = |toml| {
        let mut out = Vec::new();
        hash(&files, toml, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    };
    let (amp, aux) = (sha256_hex(AMP), sha256_hex(AUX));
    assert_eq!(
        hashed(false),
        format!("\"a.lib\" => \"{amp}\",\n\"sub/b.lib\" => \"{aux}\",\n")
    );
    assert_eq!(
        hashed(true),
        format!("\"a.lib\" = \"{amp}\"\n\"sub/b.lib\" = \"{aux}\"\n")
    );
}

/// The lines are read back as they were written, with characters that Rust and TOML escape differently.
#[test]
fn test_hash_toml_names() {
    let names = [
        "a\u{3000}b.lib",
        "\u{e9}\u{301}\u{200b}.lib",
        "a\"b\\c.lib",
        "a\tb\u{1}\u{7f}.lib",
    ];
    let files = names.map(|name| (name, AMP));
    let dir = TempDir::new();
    let mut out = Vec::new();
    hash(&[dir.write("a.zip", &zip(&files))], true, &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    let table = toml::de::DeTable::parse(&out).unwrap_or_else(|e| panic!("{e}\n{out}"));
    let mut read: Vec<String> = (table.get_ref().keys())
        .map(|name| name.get_ref().to_string())
        .collect();
    // An archive may have `\` between the directories.
    let mut expected = names.map(|name| name.replace('\\', "/"));
    read.sort();
    expected.sort();
    assert_eq!(read, expected);
}

#[test]
fn test_args() {
    let parse = |text: &str| Args::parse(text.split_whitespace().map(str::to_string));
    let action = |text: &str| parse(text).unwrap().action;
    assert_eq!(action("cuprite models"), Action::Models);
    assert_eq!(action("models"), Action::Models);
    assert_eq!(action(""), Action::Help);
    assert_eq!(action("cuprite fetch --help"), Action::Help);
    assert_eq!(action("-V"), Action::Version);
    // Whatever else is given.
    assert_eq!(action("fetch --yes --help"), Action::Help);
    assert_eq!(action("hash --toml -V"), Action::Version);
    assert_eq!(action("hash --manifest-path a --help"), Action::Help);
    let fetch = parse("cuprite fetch --yes a --manifest-path=b/Cargo.toml").unwrap();
    assert_eq!(fetch.manifest, Some("b/Cargo.toml".into()));
    assert_eq!(
        fetch.action,
        Action::Fetch {
            names: vec!["a".into()],
            yes: true
        }
    );
    assert_eq!(action("add -- -a.zip"), Action::Add(vec!["-a.zip".into()]));
    for (text, expected) in [
        ("cuprite get", "unknown command get"),
        ("cuprite add", "add needs a file"),
        ("cuprite models --yes", "--yes is for fetch"),
        ("cuprite fetch --toml", "--toml is for hash"),
        ("cuprite models a", "models takes no names"),
        ("cuprite fetch --all", "unknown option --all"),
        ("cuprite fetch --manifest-path", "--manifest-path needs"),
        (
            "hash --manifest-path none a.lib",
            "--manifest-path is for models, fetch, add and footprints",
        ),
        (
            "check-footprints --manifest-path=none a.net",
            "--manifest-path is for",
        ),
        (
            "check-board --manifest-path=none a.net b.kicad_pcb",
            "--manifest-path is for",
        ),
    ] {
        let message = parse(text).unwrap_err();
        assert!(message.starts_with(expected), "{message}");
    }
}

#[test]
fn test_footprints_args() {
    let parse = |text: &str| Args::parse(text.split_whitespace().map(str::to_string));
    let action = |text: &str| parse(text).unwrap().action;
    let to = PathBuf::from("board/libs");
    assert_eq!(
        action("cuprite footprints board/libs"),
        Action::Footprints {
            to: to.clone(),
            check: false
        }
    );
    assert_eq!(
        action("footprints --check board/libs"),
        Action::Footprints { to, check: true }
    );
    let one = "footprints needs one directory to copy them into";
    assert_eq!(parse("footprints").unwrap_err(), one);
    assert_eq!(parse("footprints a b").unwrap_err(), one);
    assert_eq!(
        parse("models --check").unwrap_err(),
        "--check is for footprints"
    );
}

#[test]
fn test_footprints() {
    let dir = TempDir::new();
    let file = dir.write(
        "parts/libs/parts.pretty/R.kicad_mod",
        b"(footprint \"R\")\n",
    );
    let declaration = |package: &str, footprints| footprints::Declaration {
        package: package.into(),
        root: dir.path().join("parts"),
        footprints,
    };
    let parts = declaration("parts 1.0.0", serde_json::json!(["libs/parts.pretty"]));
    let old = declaration("cuprite_wire 0.8.0", serde_json::Value::Null);
    let to = dir.path().join("board/libs");
    let copy = to.join("parts.pretty").join("R.kicad_mod");
    let run = |declarations: &[footprints::Declaration], check: bool| {
        let mut out = Vec::new();
        let (warnings, result) = copy_footprints(declarations, &to, check, &mut out);
        (warnings, result, String::from_utf8(out).unwrap())
    };
    let parts = [parts];

    // Nothing is written by a check.
    let (_, result, _) = run(&parts, true);
    let missing = format!("\n  missing: {}", copy.display());
    assert!(result.unwrap_err().ends_with(&missing));
    assert!(!to.exists());

    let (warnings, result, out) = run(&parts, false);
    assert_eq!((warnings, result), (vec![], Ok(())));
    assert!(
        out.starts_with(&format!("added: {}\n", copy.display())),
        "{out}"
    );
    assert!(out.contains("(lib (name \"parts\")"), "{out}");
    let up_to_date = "the copies are up to date: parts.pretty\n";
    assert_eq!(run(&parts, true), (vec![], Ok(()), up_to_date.into()));

    // A new version of the crate, without one of the footprints.
    std::fs::write(&file, b"(footprint \"R\" new)\n").unwrap();
    let extra = copy.with_file_name("old.kicad_mod");
    std::fs::write(&extra, b"").unwrap();
    let has_extra = |warnings: &[String]| {
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        let extra = extra.display().to_string();
        assert!(warnings[0].starts_with(&extra), "{warnings:?}");
    };
    let (warnings, result, _) = run(&parts, true);
    let different = format!("\n  different: {}", copy.display());
    assert!(result.unwrap_err().ends_with(&different));
    has_extra(&warnings);
    let (warnings, result, out) = run(&parts, false);
    assert_eq!(result, Ok(()));
    has_extra(&warnings);
    assert!(
        out.starts_with(&format!("replaced: {}\n", copy.display())),
        "{out}"
    );

    // A version of cuprite_wire that does not declare its footprints.
    let [parts] = parts;
    let undeclared = "cuprite_wire 0.8.0 declares no footprint";
    let (warnings, result, _) = run(&[old.clone(), parts], true);
    assert_eq!(result, Ok(()));
    assert!(warnings[0].starts_with(undeclared), "{warnings:?}");
    let (warnings, result, _) = run(&[old], false);
    let expected = "no crate from outside the project declares footprint libraries";
    assert_eq!(result.unwrap_err(), expected);
    assert!(warnings[0].starts_with(undeclared), "{warnings:?}");
}

#[test]
fn test_skin_args() {
    let parse = |text: &str| Args::parse(text.split_whitespace().map(str::to_string));
    let (from, to) = ("lib/analog.svg".into(), "analog.svg".into());
    assert_eq!(
        parse("cuprite skin lib/analog.svg analog.svg")
            .unwrap()
            .action,
        Action::Skin { from, to }
    );
    let files = "skin needs the skin of the renderer and a file to write";
    assert_eq!(parse("skin analog.svg").unwrap_err(), files);
}

#[test]
fn test_check_footprints_args() {
    let parse = |text: &str| Args::parse(text.split_whitespace().map(str::to_string));
    assert_eq!(
        parse("cuprite check-footprints --footprints libs a.net --footprints=b/libs b.net")
            .unwrap()
            .action,
        Action::CheckFootprints {
            netlists: vec!["a.net".into(), "b.net".into()],
            libraries: vec!["libs".into(), "b/libs".into()],
            deny_warnings: false,
        }
    );
    assert_eq!(
        parse("check-footprints --deny-warnings a.net")
            .unwrap()
            .action,
        Action::CheckFootprints {
            netlists: vec!["a.net".into()],
            libraries: vec![],
            deny_warnings: true,
        }
    );
    for (text, expected) in [
        ("check-footprints", "check-footprints needs a file"),
        (
            "check-footprints a.net --footprints",
            "--footprints needs a directory",
        ),
        (
            "footprints libs --footprints libs",
            "--footprints is for check-footprints",
        ),
        (
            "footprints libs --deny-warnings",
            "--deny-warnings is for check-footprints and check-board",
        ),
    ] {
        assert_eq!(parse(text).unwrap_err(), expected);
    }
}

/// The netlists `tests/golden/<name>.net` of `cuprite_wire` and their warnings and errors, with the
/// libraries in its `libs/footprints` and those of KiCad in `kicad`, or where they are installed.
fn check_goldens(names: &[&str], kicad: Option<&'static str>) -> (Vec<String>, Result<(), String>) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let paths: Vec<PathBuf> = (names.iter())
        .map(|name| root.join(format!("tests/golden/{name}.net")))
        .collect();
    let libraries = Libraries::new(&[root.join("libs/footprints")], move |name| match kicad {
        Some(kicad) => (name == "KICAD10_FOOTPRINT_DIR").then(|| kicad.to_string()),
        None => std::env::var(name).ok(),
    });
    check_footprints(&paths, &libraries.unwrap(), &mut Vec::new())
}

#[test]
fn test_check_footprints() {
    let without_kicad = |names: &[&str]| check_goldens(names, Some("/nowhere"));
    assert_eq!(without_kicad(&["basic_parts"]), (vec![], Ok(())));

    // What is wrong with one file does not hide the others.
    let (warnings, result) = without_kicad(&["nowhere", "basic_parts", "kicad_pair"]);
    assert_eq!(warnings, [""; 0]);
    let error = result.unwrap_err();
    let errors: Vec<&str> = error.split("\nerror: ").collect();
    assert_eq!(errors.len(), 2, "{error}");
    assert!(errors[0].starts_with("cannot read "), "{error}");
    assert!(
        errors[1].contains("kicad_pair.net: the footprint libraries of KiCad are not in /nowhere"),
        "{error}"
    );
}

#[test]
#[ignore = "needs the KiCad libraries in /usr/share/kicad"]
fn test_check_footprints_of_kicad() {
    let names = [
        "hierarchy",
        "kicad_libraries",
        "kicad_libraries_duplicate_pins",
        "kicad_libraries_ep",
        "multi_pin_ic",
        "nested_hierarchy",
        "net_order",
        "rc_filter",
    ];
    let (warnings, result) = check_goldens(&names, None);
    assert_eq!(result, Ok(()), "{warnings:?}");
    let (_, result) = check_goldens(&["kicad_pair"], None);
    let error = result.unwrap_err();
    assert!(
        error.contains("J1: there is no footprint library Custom in "),
        "{error}"
    );
}

#[test]
fn test_deny_warnings() {
    let (one, two) = (["a".to_string()], ["a".to_string(), "b".to_string()]);
    let error = || Err("different".to_string());
    for denied in [false, true] {
        assert_eq!(deny(denied, &[], Ok(())), Ok(()));
        // The errors come first.
        assert_eq!(deny(denied, &[], error()), error());
        assert_eq!(deny(denied, &one, error()), error());
    }
    assert_eq!(deny(false, &two, Ok(())), Ok(()));
    let denied = |warnings: &[String]| deny(true, warnings, Ok(())).unwrap_err();
    assert_eq!(denied(&one), "1 warning (--deny-warnings)");
    assert_eq!(denied(&two), "2 warnings (--deny-warnings)");
}

#[test]
fn test_check_board_args() {
    let parse = |text: &str| Args::parse(text.split_whitespace().map(str::to_string));
    for (text, deny_warnings) in [
        ("check-board a.net b.kicad_pcb", false),
        ("check-board a.net b.kicad_pcb --deny-warnings", true),
    ] {
        assert_eq!(
            parse(text).unwrap().action,
            Action::CheckBoard {
                netlist: "a.net".into(),
                board: "b.kicad_pcb".into(),
                deny_warnings,
            }
        );
    }
    let error = parse("check-board a.net").unwrap_err();
    assert_eq!(error, "check-board needs a netlist and a board");
}
