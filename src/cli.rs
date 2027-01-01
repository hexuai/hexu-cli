use super::*;
use std::collections::{HashMap, VecDeque};
static SPEC: LazyLock<Json> = LazyLock::new(|| {
    let mut raw = Vec::new();
    flate2::read::DeflateDecoder::new(
        include_bytes!(concat!(env!("OUT_DIR"), "/commands.json.deflate")).as_slice(),
    )
    .read_to_end(&mut raw)
    .unwrap();
    serde_json::from_slice(&raw).unwrap()
});
fn commands() -> &'static [Json] {
    SPEC.arr("commands")
}
fn globals() -> &'static [Json] {
    SPEC.arr("global_args")
}
fn name(j: &Json) -> &str {
    j.s("name")
}
fn strings(a: &[Json]) -> Vec<&str> {
    a.iter().filter_map(Json::as_str).collect()
}
fn find(words: &[String]) -> Option<(&'static Json, usize)> {
    (1..=words.len().min(2)).rev().find_map(|n| {
        let q = words[..n].join(" ");
        commands()
            .iter()
            .find(|j| name(j) == q || j.arr("aliases").iter().any(|v| v == &q))
            .map(|j| (j, n))
    })
}
fn find_exact(words: &[String]) -> Option<(&'static Json, usize)> {
    find(words).filter(|&(_, n)| n == words.len())
}
pub fn closest<'a>(word: &str, known: &[&'a str]) -> Option<&'a str> {
    let mut prefix = known
        .iter()
        .copied()
        .filter(|v| word.len() > 1 && v.starts_with(word));
    if let Some(one) = prefix.next()
        && prefix.next().is_none()
    {
        return Some(one);
    }
    known
        .iter()
        .map(|&v| {
            let mut row: Vec<_> = (0..=v.len()).collect();
            for (i, a) in word.bytes().enumerate() {
                let mut diag = i;
                row[0] = i + 1;
                for (j, b) in v.bytes().enumerate() {
                    let prev = row[j + 1];
                    row[j + 1] = (prev.min(row[j]) + 1).min(diag + usize::from(a != b));
                    diag = prev;
                }
            }
            (row[v.len()], v)
        })
        .min_by_key(|x| x.0)
        .filter(|x| x.0 <= (word.len() / 3).max(1))
        .map(|x| x.1)
}
/// The names of a command, its own first.
fn names(c: &Json) -> impl Iterator<Item = &str> {
    std::iter::once(name(c)).chain(c.arr("aliases").iter().filter_map(Json::as_str))
}
/// The commands below `q`, under any of their names.
fn group(q: &str) -> Vec<&'static Json> {
    let q = format!("{q} ");
    commands()
        .iter()
        .filter(|c| names(c).any(|n| n.starts_with(&q)))
        .collect()
}
fn unknown(words: &[String]) -> Error {
    let first = words[0].as_str();
    let below = group(first);
    let shown = words[..words.len().min(2)].join(" ");
    let found = if below.is_empty() {
        let all = commands().iter().flat_map(names).collect::<Vec<_>>();
        closest(&shown, &all)
            .or_else(|| closest(first, &all))
            .map(String::from)
    } else {
        let prefix = format!("{first} ");
        let all = below
            .iter()
            .flat_map(|c| names(c))
            .filter_map(|n| n.strip_prefix(&prefix))
            .collect::<Vec<_>>();
        words
            .get(1)
            .and_then(|w| closest(w, &all))
            .map(|v| format!("{first} {v}"))
    };
    usage(format!("unknown command \"{shown}\"")).hint(match found {
        Some(v) => format!("did you mean: hexu {v}"),
        None if below.is_empty() => "see: hexu help".into(),
        None => format!("see: hexu {first} --help"),
    })
}
/// Splits joined short options: `-fn5` into `-f` and `-n=5`.
fn split_short(arg: &str, lookup: impl Fn(&str) -> Option<&'static Json>) -> Option<Vec<String>> {
    let letters = arg.strip_prefix('-').filter(|s| !s.starts_with('-'))?;
    let mut out = vec![];
    for (i, ch) in letters.char_indices() {
        let key = format!("-{ch}");
        let tail = &letters[i + ch.len_utf8()..];
        if lookup(&key)?.s("type") != "boolean" {
            out.push(if tail.is_empty() {
                key
            } else {
                format!("{key}={}", tail.strip_prefix('=').unwrap_or(tail))
            });
            break;
        }
        if tail.starts_with('=') {
            return None;
        }
        out.push(key);
    }
    Some(out)
}
fn synopsis(c: &Json) -> String {
    let mut out = format!("hexu {}", name(c));
    for a in c.arr("args") {
        if name(a).starts_with('-') {
            continue;
        }
        out += &if a.yes("required") {
            format!(" <{}>", name(a))
        } else {
            format!(" [{}]", name(a))
        };
        if a.s("type").ends_with("[]") {
            out += "..."
        }
    }
    out += " [options]";
    out
}
fn table(rows: impl IntoIterator<Item = (String, String)>) -> String {
    let rows: Vec<_> = rows.into_iter().collect();
    let width = rows.iter().map(|r| r.0.len()).max().unwrap_or(0);
    rows.iter()
        .map(|(a, b)| format!("  {a:width$}  {b}"))
        .collect::<Vec<_>>()
        .join("\n")
}
fn opts(args: &[Json]) -> String {
    table(
        args.iter()
            .filter(|j| name(j).starts_with('-'))
            .chain(globals())
            .map(|j| {
                let short = j["short"]
                    .as_str()
                    .map_or("    ".into(), |v| format!("{v}, "));
                let ty = if j["enum"].is_array() {
                    strings(j.arr("enum")).join("|")
                } else {
                    j.s("type").into()
                };
                let suffix = if ty == "boolean" {
                    String::new()
                } else {
                    format!(" <{ty}>")
                };
                (
                    format!("{short}{}{suffix}", name(j)),
                    j.s("description").to_owned() + &default(j),
                )
            }),
    )
}
fn default(arg: &Json) -> String {
    arg["default"]
        .as_str()
        .map_or(String::new(), |v| format!(" (default: {v})"))
}
fn title(c: &Json) -> &str {
    c.s("description")
        .split_once(". ")
        .map_or_else(|| c.s("description").trim_end_matches('.'), |x| x.0)
}
fn help(words: &[String], p: &Paths) -> Result<String> {
    if words.is_empty() {
        let list = table(commands().iter().map(|j| {
            (
                names(j)
                    .filter(|n| {
                        *n == name(j) || !n.contains(' ') && !name(j).starts_with(&format!("{n} "))
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
                title(j).into(),
            )
        }));
        let examples = table([
            ("hexu install".into(), "install the latest release".into()),
            ("hexu start".into(), "start the daemon".into()),
            (
                "hexu config set memory 16G".into(),
                "limit its memory".into(),
            ),
        ]);
        return Ok(format!(
            "hexu installs and runs hexu-server, its background service. It is experimental.\n\nUSAGE\n  hexu <command> [options]\n\nEXAMPLES\n{examples}\n\nCOMMANDS\n{list}\n\nOPTIONS\n{}\n\nENVIRONMENT\n  HEXU_PREFIX  where to install, now {}\n  HEXU_HOME    settings of hexu, and the daemon home in server/paseo, now {}\n  PASEO_HOME   another daemon home, if HEXU_HOME is not set. The home is now {}\n  HEXU_DEBUG   set to 1 for the stack trace of an error\n\nHelp for a command: hexu help <command>\nDocs: https://github.com/hexuai/hexu#install\nIssues: https://github.com/hexuai/hexu/issues",
            opts(&[]),
            p.prefix.display(),
            paseo_home::hexu_home(&home()).display(),
            p.home.display()
        ));
    }
    let q = words.join(" ");
    let group = group(&q);
    if let Some(first) = group.first() {
        return Ok(format!(
            "COMMANDS\n{}\n\nHelp for one: hexu help {}",
            table(group.iter().map(|c| (synopsis(c), title(c).into()))),
            name(first)
        ));
    }
    let (cmd, _) = find_exact(words).ok_or_else(|| unknown(words))?;
    let mut msg = format!(
        "{}\n\nUSAGE\n  {}\n\nEXAMPLES\n  {}",
        cmd.s("description"),
        synopsis(cmd),
        strings(cmd.arr("examples")).join("\n  ")
    );
    let args = table(
        cmd.arr("args")
            .iter()
            .filter(|j| !name(j).starts_with('-'))
            .map(|j| {
                let mut d = j.s("description").to_owned();
                if j["enum"].is_array() {
                    d += &format!(": {}", strings(j.arr("enum")).join(", "))
                }
                d += &default(j);
                (name(j).into(), d)
            }),
    );
    if !args.is_empty() {
        msg += &format!("\n\nARGUMENTS\n{args}")
    }
    msg += &format!("\n\nOPTIONS\n{}", opts(cmd.arr("args")));
    if cmd["aliases"].is_array() {
        msg += &format!(
            "\n\nALSO\n  hexu {}",
            strings(cmd.arr("aliases")).join(", hexu ")
        )
    }
    Ok(msg)
}
#[derive(Default, Debug)]
pub struct Cli {
    pub command: String,
    args: HashMap<String, String>,
    pub words: Vec<String>,
    pub json: bool,
    pub quiet: bool,
}
impl Cli {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.args.get(key).map(String::as_str)
    }
    pub fn has(&self, key: &str) -> bool {
        self.args.contains_key(key)
    }
    pub fn arg(&self, key: &str) -> &str {
        self.get(key).unwrap_or_default()
    }
    pub fn parse(&mut self, argv: Vec<String>) -> Result {
        let mut known: Vec<_> = globals().iter().collect();
        for arg in commands().iter().flat_map(|c| c.arr("args")) {
            if name(arg).starts_with('-') && !known.iter().any(|a| name(a) == name(arg)) {
                known.push(arg)
            }
        }
        let lookup = |k: &str| -> Option<&'static Json> {
            known
                .iter()
                .copied()
                .find(|a| name(a) == k || a.s("short") == k)
        };
        let auto_json = !io::stdout().is_terminal();
        self.json = auto_json;
        let mut words = vec![];
        // Determine output even when an earlier argument is invalid.
        for scan in [true, false] {
            words.clear();
            let mut it = VecDeque::from(argv.clone());
            while let Some(mut a) = it.pop_front() {
                if a == "--" {
                    words.extend(it);
                    break;
                }
                if a == "-" || !a.starts_with('-') {
                    words.push(a);
                    if words.len() == 3 && words[0] == "term" && words[1] == "run" {
                        words.extend(it);
                        break;
                    }
                    continue;
                }
                if let Some(mut parts) = split_short(&a, lookup) {
                    a = parts.remove(0);
                    for part in parts.into_iter().rev() {
                        it.push_front(part)
                    }
                }
                let (key, mut value) = a
                    .split_once('=')
                    .map_or((a.as_str(), None), |(k, v)| (k, Some(v.to_owned())));
                let Some(opt) = lookup(key) else {
                    if scan {
                        continue;
                    }
                    let options = commands()
                        .iter()
                        .filter(|c| self.command.is_empty() || name(c) == self.command)
                        .flat_map(|c| c.arr("args"))
                        .chain(globals())
                        .map(name)
                        .filter(|n| n.starts_with('-'))
                        .collect::<Vec<_>>();
                    let e = usage(format!("unknown option {key}"));
                    return Err(match closest(key, &options) {
                        Some(v) => e.hint(format!("did you mean: {v}")),
                        None => e,
                    });
                };
                let canonical = name(opt);
                let ty = opt.s("type");
                if ty == "boolean" {
                    if scan {
                        if a == "--json" {
                            self.json = true
                        }
                        continue;
                    }
                    if value.is_some() {
                        return Err(usage(format!("{key} takes no value")));
                    }
                    value = Some("true".into())
                } else {
                    let target = matches!(key, "--home" | "--host");
                    if value.is_none()
                        && it.front().is_some_and(|s| {
                            s == "-" || !s.starts_with('-') || s.parse::<f64>().is_ok()
                        })
                    {
                        value = it.pop_front()
                    }
                    if scan {
                        if canonical == "--output" {
                            match value.as_deref() {
                                Some("auto") => self.json = auto_json,
                                Some("json") => self.json = true,
                                Some("text") => self.json = false,
                                _ => {}
                            }
                        }
                        continue;
                    }
                    let v = value
                        .clone()
                        .filter(|s| !s.is_empty() && (!target || !s.trim().is_empty()))
                        .ok_or_else(|| usage(format!("{key} needs a value")))?;
                    let v = match v.as_str() {
                        // `hexud` is the former name, which older versions of hexu-ui and scripts pass.
                        "hexud" | "server" | "hexu-server" if canonical == "--only" => "daemon",
                        v => v,
                    };
                    if opt["enum"].is_array() && !opt.arr("enum").iter().any(|x| x == v) {
                        return Err(usage(format!(
                            "{key} must be one of {}, not \"{v}\"",
                            strings(opt.arr("enum")).join(", ")
                        )));
                    }
                    if ty == "integer"
                        && (!v.bytes().all(|b| b.is_ascii_digit())
                            || v.parse::<u64>().unwrap_or(u64::MAX) > 9007199254740991)
                    {
                        return Err(usage(format!("{key} needs a nonnegative integer")));
                    }
                    if ty == "number" && !v.parse::<f64>().is_ok_and(|x| x.is_finite() && x > 0.) {
                        return Err(usage(format!("{key} needs a positive number")));
                    }
                    value = Some(v.to_owned())
                }
                self.args.insert(canonical[2..].into(), value.unwrap());
            }
            // Errors about options name the command, which is known only after the scan.
            if scan {
                if words.first().is_some_and(|w| w == "settings") {
                    words[0] = "config".into()
                }
                self.command = find(&words).map_or(String::new(), |(c, _)| name(c).into())
            }
        }
        self.quiet = self.has("quiet");
        if self.has("version") {
            self.command = "version".into();
            return Ok(());
        }
        if words.is_empty() {
            words.push("help".into())
        }
        if words[0] == "settings" {
            words[0] = "config".into()
        }
        let found = find(&words);
        if self.has("help") {
            self.command = "help".into();
            self.words = match found {
                Some((j, _)) if name(j) == "help" => words[1..].to_vec(),
                Some((j, _)) if !j.arr("aliases").iter().any(|v| v == &words.join(" ")) => {
                    name(j).split(' ').map(String::from).collect()
                }
                _ => words,
            };
            return Ok(());
        }
        let (cmd, n) = found.ok_or_else(|| {
            if words.len() == 1 && !group(&words[0]).is_empty() {
                usage(format!("missing subcommand for hexu {}", words[0]))
                    .hint(format!("see: hexu {} --help", words[0]))
            } else {
                unknown(&words)
            }
        })?;
        self.command = name(cmd).into();
        let rest = &words[n..];
        if n == 1 && words[0] == "config" && !rest.is_empty() {
            let k = &rest[0];
            let q = format!("config {k}");
            if settings::definition(k).is_some() {
                return Err(usage(format!("unknown command \"{q}\"")).hint(format!(
                    "did you mean: hexu config {}",
                    rest.get(1)
                        .map_or(format!("get {k}"), |v| format!("set {k} {v}"))
                )));
            }
            return Err(unknown(&words));
        }
        if matches!(name(cmd), "schema" | "help") {
            self.words = rest.to_vec();
            if self.words.first().is_some_and(|w| w == "settings") {
                self.words[0] = "config".into()
            }
            return Ok(());
        }
        let mut positionals = Vec::new();
        let mut tail = rest;
        for a in cmd.arr("args").iter().filter(|a| !name(a).starts_with('-')) {
            if a.yes("required") && tail.is_empty() {
                return Err(usage(format!("missing <{}>", name(a))));
            }
            if a.s("type").ends_with("[]") {
                self.words = tail.to_vec();
                tail = &[];
                break;
            }
            if let Some((v, t)) = tail.split_first() {
                positionals.push((name(a).to_string(), v.clone()));
                tail = t;
            }
        }
        if let Some(extra) = tail.first() {
            return Err(usage(format!("unexpected argument \"{extra}\"")));
        }
        for a in &known[globals().len()..] {
            let k = name(a);
            if self.has(&k[2..]) && !cmd.arr("args").iter().any(|v| name(v) == k) {
                return Err(usage(format!("hexu {} takes no {k}", name(cmd))));
            }
        }
        self.args.extend(positionals);
        if name(cmd) == "pair" && self.has("home") && self.has("host") {
            return Err(usage("choose either --home or --host"));
        }
        for k in ["hexu", "ui", "daemon"] {
            if self.has(&format!("only-{k}")) && self.args.insert("only".into(), k.into()).is_some()
            {
                return Err(usage("choose only one update target"));
            }
        }
        Ok(())
    }
    pub fn describe(&self, p: &Paths) -> Result {
        if self.command == "help" {
            return write_description(help(&self.words, p)?);
        }
        let q = self.words.join(" ");
        let mut d = SPEC.clone();
        d["version"] = json!(VERSION);
        let exact = find_exact(&self.words).map(|(cmd, _)| name(cmd));
        let list = d["commands"].as_array_mut().unwrap();
        list.retain(|j| {
            q.is_empty()
                || name(j) == q
                || names(j).any(|n| n.starts_with(&format!("{q} ")))
                || exact == Some(name(j))
        });
        if list.is_empty() {
            return Err(unknown(&self.words));
        }
        for j in list {
            j.as_object_mut().unwrap().shift_remove("examples");
        }
        write_description(format_args!("{d:#}"))
    }
    pub fn note(&self, msg: impl std::fmt::Display) {
        if !self.quiet {
            eprintln!("{msg}")
        }
    }
    pub fn emit(&self, data: Json, text: impl std::fmt::Display) -> Result {
        self.write_output(data, text)?;
        Ok(())
    }
    pub fn write_output(&self, data: Json, text: impl std::fmt::Display) -> io::Result<()> {
        if self.json {
            writeln!(io::stdout(), "{data}")
        } else {
            writeln!(io::stdout(), "{text}")
        }
    }
    pub fn report(&self, mut e: Error) -> i32 {
        if e.kind == "usage" && e.hint.is_none() {
            e.hint = Some(if self.command.is_empty() {
                "see: hexu --help".into()
            } else {
                format!("see: hexu {} --help", self.command)
            });
        }
        if var("HEXU_DEBUG").is_some() {
            eprintln!("{e:?}\n{}", std::backtrace::Backtrace::force_capture())
        }
        if self.json {
            let mut obj = json!({"kind":e.kind,"message":e.message});
            if let Some(h) = e.hint {
                obj["hint"] = json!(h)
            }
            eprintln!("{}", json!({"error":obj}));
        } else {
            warn(e.message);
            if let Some(h) = e.hint {
                eprintln!("{h}")
            }
        }
        SPEC.arr("errors")
            .iter()
            .find(|j| j["kind"] == e.kind)
            .and_then(|j| j["exit_code"].as_i64())
            .unwrap_or(1) as i32
    }
}

pub fn write_description(text: impl std::fmt::Display) -> Result {
    match writeln!(io::stdout(), "{text}") {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(args: &[&str]) -> Result<Cli> {
        let mut cli = Cli::default();
        cli.parse(args.iter().map(|v| v.to_string()).collect())?;
        Ok(cli)
    }
    #[test]
    fn parses_live_plugin_actions_and_repository_aliases() {
        for action in ["reload", "enable", "disable"] {
            let cli = parse(&["plugin", action, "community-plugin", "--host", "localhost:6768"])
                .unwrap();
            assert_eq!(cli.command, format!("plugin {action}"));
            assert_eq!(cli.arg("id"), "community-plugin");
            assert_eq!(cli.get("host"), Some("localhost:6768"));
            assert!(parse(&["plugin", action]).is_err());
        }
        assert_eq!(parse(&["plugin", "install", "."]).unwrap().command, "plugin add");
        assert_eq!(parse(&["plugin", "ls"]).unwrap().command, "plugin list");
    }

    #[test]
    fn forwarded_command_owns_all_trailing_options() {
        for start in [
            ["term", "run", "--label", "build"],
            ["term", "run", "--json", "--"],
        ] {
            let mut input = start.to_vec();
            input.extend(["sh", "-c", "--host", "--help", "--", "--quiet"]);
            let c = parse(&input).unwrap();
            assert_eq!(c.words, &input[4..]);
            assert_eq!(c.command, "term run");
            assert!(!c.quiet);
        }
    }
    #[test]
    fn component_selection() {
        for target in ["hexu", "ui", "daemon", "hexu-ui"] {
            let c = parse(&["upgrade", "--only", target, "--check"]).unwrap();
            assert_eq!(c.command, "update");
            assert_eq!(c.arg("only"), target);
            assert!(c.has("check"));
        }
        for command in ["update", "rollback"] {
            for name in ["hexud", "server", "hexu-server"] {
                assert_eq!(parse(&[command, "--only", name]).unwrap().arg("only"), "daemon");
            }
        }
        assert!(parse(&["update", "--only", "other"]).is_err());
        for key in ["hexu", "ui", "daemon"] {
            let flag = format!("--only-{key}");
            assert_eq!(parse(&["update", &flag]).unwrap().arg("only"), key);
            assert!(parse(&["update", &flag, "--only", key]).is_err());
        }
    }
    #[test]
    fn output_selection_and_positionals() {
        assert!(!parse(&["-o=text", "pair"]).unwrap().json);
        assert!(
            parse(&["--output", "text", "--json", "status"])
                .unwrap()
                .json
        );
        assert_eq!(
            parse(&["term", "send", "id", "--literal", "--", "-x"])
                .unwrap()
                .words,
            ["-x"]
        );
        assert_eq!(parse(&["ssh", "host"]).unwrap().arg("host"), "host");
        assert!(parse(&["ssh", "host", "--host", "second"]).is_err());
        assert!(parse(&["pair", "--home", "   "]).is_err());
        assert!(parse(&["logs", "--lines", "9007199254740992"]).is_err());
    }
    #[test]
    fn joined_short_options() {
        for args in [
            &["logs", "-fn5"][..],
            &["logs", "-fn", "5"],
            &["logs", "-fn=5"],
            &["logs", "-f", "-n5"],
        ] {
            let c = parse(args).unwrap();
            assert!(c.has("follow"), "{args:?}");
            assert_eq!(c.arg("lines"), "5", "{args:?}");
        }
        assert!(parse(&["status", "-qojson"]).unwrap().json);
        for args in [["logs", "-fx"], ["logs", "-q=1"]] {
            assert!(parse(&args).is_err(), "{args:?}");
        }
    }
    #[test]
    fn hints_fit_the_command() {
        for (args, hint) in [
            (
                &["skills", "instal"][..],
                "did you mean: hexu skills install",
            ),
            (&["skill", "list"], "did you mean: hexu skills list"),
            (&["statsu", "x"], "did you mean: hexu status"),
            (&["config", "foo"], "see: hexu config --help"),
            (&["nothing", "close"], "see: hexu help"),
            (&["logs", "--folow"], "did you mean: --follow"),
            (&["--jsno", "status"], "did you mean: --json"),
            (&["-help"], "did you mean: --help"),
        ] {
            assert_eq!(
                parse(args).unwrap_err().hint.as_deref(),
                Some(hint),
                "{args:?}"
            );
        }
        // `report` completes errors without a hint from the command.
        let mut cli = Cli::default();
        let args = ["settings", "set", "--home"].map(String::from);
        let e = cli.parse(args.into()).unwrap_err();
        assert!(e.hint.is_none());
        assert_eq!(cli.command, "config set");
    }
    #[test]
    fn negative_numbers_are_values() {
        let e = parse(&["term", "wait", "x", "--timeout", "-1"]).unwrap_err();
        assert_eq!(e.message, "--timeout needs a positive number");
    }
    #[test]
    fn exit_codes_are_unique_and_contiguous() {
        assert_eq!(SPEC.arr("errors").len(), 13);
        for (i, kind) in [
            "internal",
            "usage",
            "not_found",
            "conflict",
            "unavailable",
            "timeout",
            "checksum",
            "parse",
            "io",
            "unsupported",
            "daemon",
            "locked",
            "permission",
        ]
        .into_iter()
        .enumerate()
        {
            assert!(
                SPEC.arr("errors")
                    .iter()
                    .any(|e| e["kind"] == kind && e["exit_code"] == i + 1)
            )
        }
    }
}
