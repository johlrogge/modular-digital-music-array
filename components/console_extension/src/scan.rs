//! Static checks on console JS: which imports a module makes, and whether it names an external URL.
//!
//! The console's own assets and every plugin extension go through the same scan, so the house
//! style (double-quoted, static, relative imports) is enforced in one place.

/// The only external-looking URL allowed: the SVG namespace, which is an identifier, not a request.
pub const SVG_NS: &str = "http://www.w3.org/2000/svg";

/// Why a module's imports cannot be followed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ScanError(String);

/// The code of each line, with comments left out (JSDoc type imports among them): a `//` line is
/// not code, and neither is anything inside a `/* ... */` block, whatever its lines start with. A
/// line starting with `*` outside a block is code. Code after a block's closing `*/` on its line is
/// kept. It reads lines, not JavaScript: a `/*` inside a string is not told from a comment.
fn code_lines(js: &str) -> Vec<&str> {
    let mut in_block = false;
    let mut out = Vec::new();
    for line in js.lines().map(str::trim_start) {
        let mut rest = line;
        if in_block {
            match rest.find("*/") {
                Some(end) => {
                    in_block = false;
                    rest = rest[end + 2..].trim_start();
                }
                None => continue,
            }
        }
        if rest.starts_with("/*") {
            match rest.find("*/") {
                Some(end) => rest = rest[end + 2..].trim_start(),
                None => {
                    in_block = true;
                    continue;
                }
            }
        }
        if rest.is_empty() || rest.starts_with("//") {
            continue;
        }
        out.push(rest);
    }
    out
}

/// Whether `line` calls `import` as a function: `import` (not the tail of a longer name), optional
/// whitespace, then `(`.
fn has_dynamic_import(line: &str) -> bool {
    line.match_indices("import").any(|(i, _)| {
        let before = line[..i].chars().next_back();
        let part_of_name =
            before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
        !part_of_name && line[i + "import".len()..].trim_start().starts_with('(')
    })
}

/// Specifiers of the static imports in a JS module (`import ... from "x"`, `import "x"`,
/// and `} from "x"` closing a multi-line import). The house style is double-quoted, static
/// and relative, and the scan fails closed: a form it cannot follow is an error, never skipped.
/// Rejected: dynamic `import(` (also `import (`), single-quoted paths, `export ... from`, an
/// `import` glued to its clause (`import{`, `import"x"`, `import*`), a `from "x"` clause on its own
/// line, and a second statement after a `;` on a line that imports.
///
/// It reads lines, not JavaScript: it cannot see an import built inside a string or a template. The
/// first-party trust model (ADR-049 section 5) covers that, not this scan.
pub fn scan_imports(js: &str) -> Result<Vec<String>, ScanError> {
    /// What kind of statement a multi-line `{ ... }` block belongs to.
    #[derive(PartialEq)]
    enum Open {
        Import,
        Export,
    }
    let mut open: Option<Open> = None;
    let mut out = Vec::new();
    for line in code_lines(js) {
        if line.starts_with("}from") || line.starts_with("export{") || line.starts_with("export*") {
            return Err(ScanError(format!(
                "a keyword glued to its clause is not allowed: {line}"
            )));
        }
        if open == Some(Open::Export) && line.starts_with('}') {
            if line.contains("from \"") || line.contains("from '") {
                return Err(ScanError(format!(
                    "a multi-line re-export is not allowed: {line}"
                )));
            }
            open = None; // a plain multi-line `export { ... };`
            continue;
        }
        if line.starts_with("export {") && line.ends_with('{') {
            open = Some(Open::Export);
            continue;
        }
        if has_dynamic_import(line) {
            return Err(ScanError("dynamic import() is not allowed".into()));
        }
        if line.contains("; import ") || line.contains(";import ") {
            return Err(ScanError(format!(
                "an import after another statement on one line: {line}"
            )));
        }
        if (line.starts_with("export {") || line.starts_with("export *"))
            && (line.contains("from \"") || line.contains("from '"))
        {
            return Err(ScanError(format!("re-export is not allowed: {line}")));
        }
        if line.starts_with("from \"") || line.starts_with("from '") {
            return Err(ScanError(format!(
                "a from clause must follow its import on the same line: {line}"
            )));
        }
        let after_keyword = line.strip_prefix("import");
        if after_keyword.is_some_and(|rest| rest.starts_with(['{', '"', '\'', '*'])) {
            return Err(ScanError(format!(
                "import must be followed by a space: {line}"
            )));
        }
        let is_import = after_keyword.is_some_and(|rest| rest.starts_with(char::is_whitespace));
        if !is_import && !line.starts_with("} from ") {
            continue;
        }
        if is_import && line.ends_with('{') {
            open = Some(Open::Import); // the `} from "x"` line names the path
            continue;
        }
        open = None;
        let spec = line
            .find('"')
            .and_then(|i| line[i + 1..].find('"').map(|j| &line[i + 1..i + 1 + j]));
        match spec {
            Some(s) => out.push(s.to_string()),
            None => {
                return Err(ScanError(format!(
                    "import without a double-quoted path: {line}"
                )))
            }
        }
    }
    Ok(out)
}

/// Why a module's imports are not acceptable.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ImportProblem(String);

/// The one import check, shared by the console's own assets and by extensions: the module `name`
/// (a path relative to the root) must pass [`scan_imports`], every import must be relative, and
/// each must resolve, inside the root, to something for which `exists` says yes. Returns how many
/// imports were checked.
pub fn check_imports(
    name: &str,
    js: &str,
    exists: impl Fn(&str) -> bool,
) -> Result<usize, ImportProblem> {
    let specs = scan_imports(js).map_err(|e| ImportProblem(e.to_string()))?;
    for spec in &specs {
        if !(spec.starts_with("./") || spec.starts_with("../")) {
            return Err(ImportProblem(format!("import {spec} must be relative")));
        }
        match resolve(name, spec) {
            Some(target) if exists(&target) => {}
            Some(target) => {
                return Err(ImportProblem(format!(
                    "import {spec} resolves to {target}, which does not exist"
                )))
            }
            None => {
                return Err(ImportProblem(format!(
                    "import {spec} leaves the root it is relative to"
                )))
            }
        }
    }
    Ok(specs.len())
}

/// Resolve a relative import against the importing file's path. `None` when the specifier
/// climbs above the root the paths are relative to.
pub fn resolve(from: &str, spec: &str) -> Option<String> {
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for seg in spec.split('/') {
        match seg {
            "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

/// Whether `body` names an external URL. Matching is case-insensitive and flags `http://`,
/// `https://`, `ws://`, `wss://`, the escaped `:\/\/`, and a protocol-relative string literal (a
/// quote or backtick directly followed by `//` and a letter or digit; `//` comments are not
/// matched). The SVG namespace never counts, and neither does any text in `allowed` (verbatim
/// prefixes that are printed or linked, not fetched); both are scrubbed case-insensitively.
///
/// This is a text check, not a sandbox. It cannot see a URL put together at run time
/// (concatenation, template building, `atob`, `String.fromCharCode`) or a location assignment.
/// The CSP (ADR-049, E5) is the backstop for fetches and loads; top-level navigation is covered
/// only by the first-party trust model.
pub fn has_external_url(body: &str, allowed: &[&str]) -> bool {
    let mut text = body.to_ascii_lowercase();
    for scrub in std::iter::once(&SVG_NS).chain(allowed) {
        text = text.replace(&scrub.to_ascii_lowercase(), "");
    }
    const SCHEMES: [&str; 5] = ["http://", "https://", "ws://", "wss://", ":\\/\\/"];
    SCHEMES.iter().any(|s| text.contains(s)) || has_protocol_relative_literal(&text)
}

fn has_protocol_relative_literal(text: &str) -> bool {
    text.as_bytes().windows(4).any(|w| {
        matches!(w[0], b'"' | b'\'' | b'`')
            && w[1] == b'/'
            && w[2] == b'/'
            && w[3].is_ascii_alphanumeric()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_scan_rejects_forms_it_cannot_follow() {
        assert_eq!(
            scan_imports("import { a } from \"./a.js\";\nimport \"./b.js\";").unwrap(),
            ["./a.js", "./b.js"]
        );
        assert_eq!(
            scan_imports("import {\n  a,\n} from \"./a.js\";").unwrap(),
            ["./a.js"]
        );
        assert!(scan_imports("import { a } from './a.js';").is_err());
        assert!(scan_imports("export { a } from \"./a.js\";").is_err());
        assert!(scan_imports("export * from \"./a.js\";").is_err());
        assert!(scan_imports("export * from \"./a.js\"").is_err());
        assert!(scan_imports("export { a } from \"./a.js\"").is_err());
        assert!(scan_imports("const m = await import(\"./a.js\");").is_err());
        assert!(
            scan_imports("x = 1; // import(\"./a.js\")\nconst m = import(\"./a.js\");").is_err()
        );
    }

    /// The shapes esbuild prints (`--format=esm`, no bundling): double quotes, an import clause kept on
    /// one line or split one name per line without a trailing comma, a block `export { ... };` at the end,
    /// and a kept JSDoc comment between members (ADR-068 section 1: the scan runs on the emitted JS).
    #[test]
    fn import_scan_follows_what_esbuild_prints() {
        let emitted = "import { a, b } from \"./a.js\";\nimport {\n  watch,\n  decide\n} from \"./listen.js\";\nimport \"./side.js\";\nimport * as ns from \"./ns.js\";\nimport d, { e } from \"./d.js\";\nfunction f() {\n  return \"from \\\"x\\\"\";\n}\nconst o = {\n  /** @param {string} v */\n  write: (v) => v\n};\nexport {\n  f,\n  o\n};\n";
        assert_eq!(
            scan_imports(emitted).unwrap(),
            ["./a.js", "./listen.js", "./side.js", "./ns.js", "./d.js"]
        );
        // A closing line that esbuild never prints must still not slip through unseen.
        assert!(scan_imports("import {\n  a\n}\nfrom \"./a.js\";").is_err());
        assert!(scan_imports("import {\n  a\n} from './a.js';").is_err());
    }

    #[test]
    fn import_scan_ignores_type_imports_in_comments() {
        let js = "/** @typedef {import(\"../../types/api.d.ts\").ApiTrack} Track */\n/**\n * @param {import(\"./x.js\").T} t\n */\n// import(\"./y.js\")\nimport { a } from \"./a.js\";";
        assert_eq!(scan_imports(js).unwrap(), ["./a.js"]);
    }

    #[test]
    fn a_line_starting_with_a_star_is_a_comment_only_inside_a_block_comment() {
        // Outside a block comment it is code: a dynamic import must not hide behind a `*`.
        assert!(scan_imports("* import(\"./a.js\")").is_err());
        assert!(scan_imports("x = 1\n*import(\"./a.js\")").is_err());
        assert!(scan_imports("/* done */\n* import(\"./a.js\")").is_err());
        assert!(scan_imports("/** one line */ import(\"./a.js\");").is_err());
        // Inside one it is text, however the block is laid out.
        assert_eq!(
            scan_imports("/*\n * import(\"./a.js\")\n* import(\"./b.js\")\n*/\nimport \"./c.js\";")
                .unwrap(),
            ["./c.js"]
        );
        assert_eq!(
            scan_imports("/* a\nimport(\"./a.js\")\n*/ import \"./c.js\";").unwrap(),
            ["./c.js"]
        );
        // A block that ends is over: the next star line is code again.
        assert!(scan_imports("/**\n * x\n */\n* import(\"./a.js\")").is_err());
    }

    #[test]
    fn import_scan_allows_exports_whose_text_says_from() {
        assert!(scan_imports("export const x = () => \"a from b\";")
            .unwrap()
            .is_empty());
        assert!(
            scan_imports("export function f() {\n  return \"sent from \" + who;\n}")
                .unwrap()
                .is_empty()
        );
        assert!(scan_imports("export { plural };").unwrap().is_empty());
    }

    #[test]
    fn check_imports_follows_relative_imports_that_exist() {
        let exists = |t: &str| t == "a.js" || t == "js/b.js";
        assert_eq!(
            check_imports("main.js", "import \"./a.js\";", exists),
            Ok(1)
        );
        assert_eq!(
            check_imports("js/m.js", "import \"./b.js\";\nimport \"../a.js\";", exists),
            Ok(2)
        );
        assert_eq!(check_imports("main.js", "x = 1;", exists), Ok(0));
        for js in [
            "import \"./missing.js\";",
            "import \"../a.js\";",
            "import \"/a.js\";",
            "import \"a.js\";",
            "import(\"./a.js\");",
        ] {
            assert!(check_imports("main.js", js, exists).is_err(), "{js}");
        }
    }

    #[test]
    fn resolve_follows_relative_specifiers_and_refuses_to_leave_the_root() {
        assert_eq!(resolve("js/app.js", "./a.js").as_deref(), Some("js/a.js"));
        assert_eq!(resolve("js/app.js", "../x.js").as_deref(), Some("x.js"));
        assert_eq!(resolve("main.js", "./a.js").as_deref(), Some("a.js"));
        assert_eq!(resolve("main.js", "../a.js"), None);
        assert_eq!(resolve("js/app.js", "../../a.js"), None);
    }

    #[test]
    fn the_url_check_is_case_insensitive_and_scrubs_case_insensitively() {
        assert!(has_external_url("fetch(\"HTTPS://Example.com\")", &[]));
        assert!(has_external_url("fetch(\"Http://example.com\")", &[]));
        assert!(!has_external_url(
            "xmlns=\"HTTP://WWW.W3.ORG/2000/SVG\"",
            &[]
        ));
        assert!(!has_external_url(
            "HTTPS://GITHUB.COM/${REPO}/x",
            &["https://github.com/${REPO}/"]
        ));
    }

    #[test]
    fn the_url_check_flags_websocket_schemes() {
        assert!(has_external_url("new WebSocket(\"ws://example.com\")", &[]));
        assert!(has_external_url(
            "new WebSocket(\"wss://example.com\")",
            &[]
        ));
    }

    #[test]
    fn the_url_check_flags_escaped_slashes() {
        assert!(has_external_url(r#"x = "http:\/\/example.com""#, &[]));
        assert!(has_external_url(r#"x = "https:\/\/example.com""#, &[]));
    }

    #[test]
    fn the_url_check_flags_protocol_relative_string_literals_but_not_comments() {
        assert!(has_external_url("x = \"//example.com/a.js\";", &[]));
        assert!(has_external_url("x = '//example.com/a.js';", &[]));
        assert!(has_external_url("x = `//example.com/a.js`;", &[]));
        assert!(!has_external_url("x = 1; // a comment\n// another", &[]));
        assert!(!has_external_url("const re = \"a//\";", &[]));
        assert!(!has_external_url("x = `//${host}`;", &[]));
    }

    #[test]
    fn imports_with_no_space_after_the_keyword_are_rejected() {
        for js in [
            "import{ a } from \"./a.js\";",
            "import\"./a.js\";",
            "import'./a.js';",
            "import*as a from \"./a.js\";",
        ] {
            assert!(scan_imports(js).is_err(), "{js}");
        }
    }

    #[test]
    fn glued_closing_and_export_forms_are_rejected() {
        for js in [
            "import {\n  a,\n}from \"./a.js\";",
            "export{ a } from \"./a.js\";",
            "export{ plural };",
            "export*from \"./a.js\";",
            "export* from \"./a.js\";",
        ] {
            assert!(scan_imports(js).is_err(), "{js}");
        }
    }

    #[test]
    fn a_multi_line_re_export_is_rejected_but_a_multi_line_export_and_import_are_not() {
        assert!(scan_imports("export {\n  a,\n} from \"./a.js\";").is_err());
        assert!(scan_imports("export {\n  a,\n} from './a.js';").is_err());
        assert!(scan_imports("export {\n  a,\n  b,\n};").unwrap().is_empty());
        assert_eq!(
            scan_imports("export {\n  a,\n};\nimport {\n  b,\n} from \"./b.js\";").unwrap(),
            ["./b.js"]
        );
        // The export block was closed, so a later closing `} from` is an import's.
        assert_eq!(
            scan_imports(
                "export {\n  a,\n};\nimport {\n  b,\n} from \"./b.js\";\nexport const c = 1;"
            )
            .unwrap(),
            ["./b.js"]
        );
    }

    #[test]
    fn a_from_clause_on_its_own_line_is_rejected() {
        assert!(scan_imports("import { a }\nfrom \"./a.js\";").is_err());
        assert!(scan_imports("import { a }\n  from './a.js';").is_err());
    }

    #[test]
    fn several_statements_on_one_line_are_rejected() {
        assert!(scan_imports("x = 1; import \"./a.js\";").is_err());
        assert!(scan_imports("x = 1;import \"./a.js\";").is_err());
    }

    #[test]
    fn dynamic_import_is_found_with_whitespace_before_the_paren() {
        assert!(scan_imports("const m = await import (\"./a.js\");").is_err());
        assert!(scan_imports("const m = await import\t(url);").is_err());
        assert!(scan_imports("const m = await import(url);").is_err());
    }

    #[test]
    fn single_quoted_re_exports_are_rejected() {
        assert!(scan_imports("export * from './a.js';").is_err());
        assert!(scan_imports("export { a } from './a.js';").is_err());
    }

    #[test]
    fn external_urls_are_found_except_the_svg_namespace_and_allowed_text() {
        assert!(!has_external_url(
            "xmlns=\"http://www.w3.org/2000/svg\"",
            &[]
        ));
        assert!(has_external_url("fetch(\"http://example.com\")", &[]));
        assert!(has_external_url("a = 'https://example.com'", &[]));
        assert!(!has_external_url(
            "https://github.com/${REPO}/x",
            &["https://github.com/${REPO}/"]
        ));
        assert!(has_external_url(
            "https://github.com/${REPO}/x https://evil.example",
            &["https://github.com/${REPO}/"]
        ));
    }
}
