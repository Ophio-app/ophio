// SPDX-License-Identifier: Apache-2.0
//! What one step of an agent's work is, in a few words a person can read
//! while it happens: "Run the tests", "Read planning.py". An agent names a
//! step by its tool ("Bash"), which says nothing about what it is doing.
//! These are display words only. Never match, grant or count anything by them.
use serde_json::Value;

/// Characters of an agent's own description, a search or a name.
const SAID: usize = 100;

/// The words for a call of an agent's own tool, or nothing for a tool whose
/// name is the best there is.
pub fn step_words(tool: &str, input: &Value) -> Option<String> {
    let field = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| input[*key].as_str().and_then(line))
    };
    let file = || field(&["file_path", "path", "notebook_path"]).and_then(|p| file_name(&p));
    let on_file = |verb: &str| match file() {
        Some(name) => format!("{verb} {name}"),
        None => format!("{verb} a file"),
    };
    Some(match tool {
        "Bash" => field(&["description"])
            .map(|said| first_upper(said.trim_end_matches('.')))
            .unwrap_or_else(|| command_words(input["command"].as_str().unwrap_or_default())),
        "Read" | "NotebookRead" => on_file("Read"),
        "Write" => on_file("Write"),
        "Edit" | "MultiEdit" | "NotebookEdit" => on_file("Edit"),
        "Grep" => "Search the files".into(),
        "Glob" => "Find files".into(),
        "WebSearch" => match field(&["query"]) {
            Some(query) => format!("Search the web for “{query}”"),
            None => "Search the web".into(),
        },
        "WebFetch" => match field(&["url"]).as_deref().and_then(site) {
            Some(site) => format!("Open {site}"),
            None => "Open a web page".into(),
        },
        "Task" | "Agent" => match field(&["description"]) {
            Some(about) => format!("Start a helper: {about}"),
            None => "Start a helper".into(),
        },
        "SendMessage" => "Message a helper".into(),
        "Skill" => match field(&["skill"]) {
            Some(skill) => format!(
                "Use the {} skill",
                skill.rsplit(':').next().unwrap_or(&skill)
            ),
            None => "Use a skill".into(),
        },
        "TodoWrite" | "TaskCreate" | "TaskUpdate" => "Update its list of steps".into(),
        "TaskList" | "TaskGet" => "Check its list of steps".into(),
        "ToolSearch" => "Look for the right tool".into(),
        "BashOutput" | "TaskOutput" => "Check on a command it started".into(),
        "KillShell" | "TaskStop" => "Stop something it started".into(),
        _ => return None,
    })
}

/// The words for one or more changed files.
pub fn file_words<'a>(paths: impl IntoIterator<Item = &'a str>) -> String {
    let mut names: Vec<_> = paths.into_iter().filter_map(file_name).collect();
    names.dedup();
    match names.as_slice() {
        [] => "Edit files".into(),
        [name] => format!("Edit {name}"),
        [first, rest @ ..] => format!("Edit {first} and {} more", rest.len()),
    }
}

/// What a shell command is for. The part that matters most names the whole:
/// `cd app && cargo test | tail -5` runs tests.
pub fn command_words(command: &str) -> String {
    let mut best = (0, "Run a command".to_owned());
    // A document fed to a command is its input, not more commands.
    let command = command.split("<<").next().unwrap_or_default();
    for part in parts(command) {
        if let Some(found) = part_words(&part)
            && found.0 > best.0
        {
            best = found;
        }
    }
    best.1
}

/// The words of each command in a line, split where the shell splits them.
fn parts(command: &str) -> Vec<Vec<String>> {
    let (mut all, mut words, mut word) = (Vec::new(), Vec::new(), String::new());
    let (mut quote, mut chars) = (None, command.chars().peekable());
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.push(c),
            (None, '\'' | '"') => quote = Some(c),
            (None, '\\') => word.extend(chars.next().filter(|c| *c != '\n')),
            // `2>&1` and `&>` redirect; they do not start another command.
            (None, '&') if word.ends_with('>') || chars.peek() == Some(&'>') => word.push(c),
            (None, ' ' | '\t') => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            (None, ';' | '|' | '&' | '\n' | '(' | ')') => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                if !words.is_empty() {
                    all.push(std::mem::take(&mut words));
                }
            }
            (None, c) => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    if !words.is_empty() {
        all.push(words);
    }
    all
}

/// One command's words, and how much they say about the whole line.
fn part_words(words: &[String]) -> Option<(u8, String)> {
    let mut words = words.iter().map(String::as_str).peekable();
    // What only sets up or wraps the command that follows.
    while let Some(word) = words.peek() {
        let assigns = word
            .split_once('=')
            .is_some_and(|(name, _)| !name.is_empty() && name.chars().all(is_name));
        if assigns
            || matches!(
                *word,
                "do" | "then"
                    | "else"
                    | "if"
                    | "while"
                    | "until"
                    | "!"
                    | "{"
                    | "sudo"
                    | "env"
                    | "time"
                    | "nohup"
                    | "exec"
                    | "nice"
            )
        {
            words.next();
        } else if *word == "timeout" {
            words.next();
            words.next_if(|w| w.starts_with(|c: char| c.is_ascii_digit()));
        } else {
            break;
        }
    }
    let program = words.next()?;
    let program = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let args: Vec<&str> = words.collect();
    let first = args.iter().copied().find(|a| !a.starts_with('-'));
    let has = |words: &[&str]| args.iter().any(|a| words.contains(a));
    let said = |weight, words: &str| Some((weight, words.to_owned()));
    let tests = || said(9, "Run the tests");
    match program {
        "bash" | "sh" | "zsh" | "fish" | "pwsh" | "powershell" => {
            let inner = args
                .iter()
                .position(|a| a.starts_with('-') && a.ends_with('c'))
                .and_then(|at| args.get(at + 1));
            match inner {
                Some(inner) => Some((4, command_words(inner))),
                None => said(4, "Run a script"),
            }
        }
        "pytest" | "vitest" | "jest" | "ctest" | "nextest" => tests(),
        "cargo" | "npm" | "pnpm" | "yarn" | "bun" | "go" | "dotnet" | "make" | "gradle"
        | "gradlew" | "mvn" | "npx" | "uv" | "uvx" | "swift" | "deno" => {
            let word = |is: &dyn Fn(&str) -> bool| {
                (args.iter())
                    .flat_map(|a| a.split(|c: char| !c.is_ascii_alphanumeric()))
                    .any(is)
            };
            let any = |part: &str| word(&|w| w.starts_with(part) || w.ends_with(part));
            // "latest" ends like a test and isn't one.
            let test = word(&|w| {
                w.starts_with("test")
                    || w.ends_with("Test")
                    || matches!(w, "vitest" | "jest" | "nextest" | "pytest" | "ctest")
            });
            let install = ["install", "i", "ci", "add", "sync"];
            if program != "make" && first.is_some_and(|a| install.contains(&a)) {
                said(6, "Install packages")
            } else if test {
                tests()
            } else if has(&install) && program != "make" {
                said(6, "Install packages")
            } else if any("lint") || has(&["clippy", "fmt", "check", "vet", "eslint", "tsc"]) {
                said(5, "Check the code")
            } else if any("build") || matches!(program, "make" | "gradle" | "gradlew" | "mvn") {
                said(6, "Build the project")
            } else {
                None
            }
        }
        "tsc" | "eslint" | "ruff" | "mypy" | "shellcheck" | "prettier" | "rustfmt" => {
            said(5, "Check the code")
        }
        "pip" | "pip3" | "apt" | "apt-get" | "brew" | "pacman" if has(&["install", "-S"]) => {
            said(6, "Install packages")
        }
        "git" => match first {
            Some("push") => said(8, "Push to Git"),
            Some("commit") => said(7, "Save its changes in Git"),
            Some("pull" | "fetch" | "clone") => said(5, "Get the latest from Git"),
            Some("merge" | "rebase" | "cherry-pick") => said(6, "Combine changes in Git"),
            Some("diff" | "status" | "show") => said(3, "Look at what changed"),
            Some("log" | "blame") => said(3, "Look at the project’s history"),
            _ => said(1, "Use Git"),
        },
        "gh" => said(3, "Use GitHub"),
        "python" | "python3" | "node" | "ruby" | "perl" | "tsx" => {
            if has(&["pytest", "unittest"]) {
                tests()
            } else {
                match first.and_then(file_name).filter(|n| n.contains('.')) {
                    Some(name) => Some((4, format!("Run {name}"))),
                    None => said(4, "Run a script"),
                }
            }
        }
        "curl" | "wget" => said(3, "Open a web address"),
        "rm" | "trash" => said(3, "Delete files"),
        "cp" | "mv" | "rsync" => said(3, "Copy or move files"),
        "sed" if args.iter().any(|a| a.starts_with("-i")) => Some((
            4,
            match args.last().and_then(|a| file_name(a)) {
                Some(name) if args.len() > 2 => format!("Edit {name}"),
                _ => "Edit a file".into(),
            },
        )),
        "grep" | "rg" | "ugrep" | "find" | "fd" | "awk" => said(2, "Search the files"),
        "cat" | "sed" | "head" | "tail" | "less" | "bat" | "nl" => {
            // A filter on another command's output reads no file itself.
            match args.last().and_then(|a| file_name(a)) {
                Some(name) if name.contains('.') && name.chars().all(is_file) => {
                    Some((2, format!("Read {name}")))
                }
                _ => said(1, "Look through the files"),
            }
        }
        "ls" | "tree" | "wc" | "du" | "stat" | "file" | "diff" => said(1, "Look through the files"),
        _ if program.ends_with(".sh") || program.ends_with(".py") => {
            Some((4, format!("Run {program}")))
        }
        _ => None,
    }
}

fn is_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_file(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '_' | '-')
}

/// The last part of a path on either kind of computer.
fn file_name(path: &str) -> Option<String> {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .and_then(line)
}

/// A page's site, without what comes after it: an address can carry a key.
fn site(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = host.rsplit('@').next().unwrap_or(host);
    line(host.strip_prefix("www.").unwrap_or(host))
}

/// One short line, cut between words. A long word is dropped whole rather than
/// in half: half a key could no longer be recognised and hidden.
fn line(text: &str) -> Option<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let Some((cut, _)) = text.char_indices().nth(SAID) else {
        return (!text.is_empty()).then_some(text);
    };
    text[..cut]
        .rfind(' ')
        .map(|at| format!("{}…", text[..at].trim_end()))
}

fn first_upper(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_agents_own_words_come_first_then_what_it_works_on() {
        let say = |tool: &str, input: Value| step_words(tool, &input).unwrap();
        assert_eq!(
            say(
                "Bash",
                json!({"command": "x", "description": "check the port is free."})
            ),
            "Check the port is free"
        );
        assert_eq!(
            say("Read", json!({"file_path": "/home/you/app/planning.py"})),
            "Read planning.py"
        );
        assert_eq!(
            say("Edit", json!({"file_path": "C:\\Users\\you\\app\\main.rs"})),
            "Edit main.rs"
        );
        assert_eq!(say("Read", json!({})), "Read a file");
        assert_eq!(
            say(
                "WebFetch",
                json!({"url": "https://you:pw@www.example.com/a?key=secret"})
            ),
            "Open example.com"
        );
        assert_eq!(
            say("Agent", json!({"description": "Check the menus"})),
            "Start a helper: Check the menus"
        );
        assert_eq!(
            say("Skill", json!({"skill": "design:colors"})),
            "Use the colors skill"
        );
        // A tool from elsewhere keeps its own name, which the phone words.
        assert_eq!(step_words("mcp__github__create_issue", &json!({})), None);
        assert_eq!(
            say("WebSearch", json!({"query": "k".repeat(200)})),
            "Search the web"
        );
        assert_eq!(file_words(["src/a.rs"]), "Edit a.rs");
        assert_eq!(
            file_words(["src/a.rs", "b.rs", "c.rs"]),
            "Edit a.rs and 2 more"
        );
        assert_eq!(file_words([]), "Edit files");
        let long = say(
            "Bash",
            json!({"command": "x", "description": "word ".repeat(60)}),
        );
        assert!(
            long.chars().count() <= SAID + 1 && long.ends_with("word…"),
            "{long}"
        );
    }

    #[test]
    fn a_command_is_named_by_the_part_that_matters_most() {
        for (command, words) in [
            ("", "Run a command"),
            ("some-tool --flag", "Run a command"),
            (
                "cd app && cargo test -p ports 2>&1 | tail -5",
                "Run the tests",
            ),
            ("CI=1 timeout 60 npm run test:unit", "Run the tests"),
            ("python3 -m pytest -q", "Run the tests"),
            (
                "/usr/bin/bash -lc 'npm run build | tail -3'",
                "Build the project",
            ),
            ("npm ci", "Install packages"),
            ("npm install example@latest", "Install packages"),
            ("npm i -D vitest", "Install packages"),
            ("npx example@latest init", "Run a command"),
            ("npx vitest run", "Run the tests"),
            ("cargo clippy --workspace", "Check the code"),
            (
                "git add -A && git commit -m \"Fix; then git push\"",
                "Save its changes in Git",
            ),
            (
                "git status --short; git diff | head -40",
                "Look at what changed",
            ),
            ("sed -n 1,40p src/planning.py", "Read planning.py"),
            ("sed -i 's/a/b/' src/planning.py", "Edit planning.py"),
            ("cat notes.md | head -20", "Read notes.md"),
            ("grep -rn \"cargo test|npm test\" docs", "Search the files"),
            ("python3 tools/budget.py 5", "Run budget.py"),
            ("python3 - <<'PY'\ncargo test\nPY", "Run a script"),
            ("for f in *.md; do wc -l $f; done", "Look through the files"),
            ("ls -la", "Look through the files"),
            ("echo 'unclosed", "Run a command"),
        ] {
            assert_eq!(command_words(command), words, "{command}");
        }
    }
}
