//! argparse-formatted usage and help texts (generated from the v0.5 parser, 80 columns, without `learn`).

pub fn usage(cmd: &str) -> &'static str {
    match cmd {
        "" => {
            r###"usage: torsyn [-h] [--version] [--root ROOT]
              {setup,doctor,init,uninstall,hook,mcp,propose,remember,add-check,list,show,enable,disable,mode,test,recall,review,graph,log,crew,freeze,unfreeze,digest}
              ...
"###
        }
        "setup" => {
            r###"usage: torsyn setup [-h] [--remove] [--only ONLY] [--manual]
"###
        }
        "doctor" => {
            r###"usage: torsyn doctor [-h]
"###
        }
        "init" => {
            r###"usage: torsyn init [-h] [--shared]
"###
        }
        "uninstall" => {
            r###"usage: torsyn uninstall [-h]
"###
        }
        "hook" => {
            r###"usage: torsyn hook [-h] {pre-tool-use,user-prompt-submit,session-start,post-tool-use}
"###
        }
        "mcp" => {
            r###"usage: torsyn mcp [-h]
"###
        }
        "propose" => {
            r###"usage: torsyn propose [-h] [--dry-run] [file]
"###
        }
        "remember" => {
            r###"usage: torsyn remember [-h] [--kind {fact,rule}] [--importance IMPORTANCE]
                       [--tag TAG] [--supersedes SUPERSEDES]
                       [--keyword KEYWORD] [--path PATH] [--command COMMAND]
                       text
"###
        }
        "add-check" => {
            r###"usage: torsyn add-check [-h] file
"###
        }
        "list" => {
            r###"usage: torsyn list [-h] [--all]
"###
        }
        "show" => {
            r###"usage: torsyn show [-h] id
"###
        }
        "enable" => {
            r###"usage: torsyn enable [-h] id
"###
        }
        "disable" => {
            r###"usage: torsyn disable [-h] id
"###
        }
        "mode" => {
            r###"usage: torsyn mode [-h] id {block,warn}
"###
        }
        "test" => {
            r###"usage: torsyn test [-h]
"###
        }
        "recall" => {
            r###"usage: torsyn recall [-h] [-k K] query
"###
        }
        "review" => {
            r###"usage: torsyn review [-h] [--prune]
"###
        }
        "graph" => {
            r###"usage: torsyn graph [-h] [--out OUT] [--no-open]
"###
        }
        "log" => {
            r###"usage: torsyn log [-h] [-n N]
"###
        }
        "crew" => {
            r###"usage: torsyn crew [-h] [name]
"###
        }
        "freeze" => {
            r###"usage: torsyn freeze [-h] dir
"###
        }
        "unfreeze" => {
            r###"usage: torsyn unfreeze [-h]
"###
        }
        "digest" => {
            r###"usage: torsyn digest [-h] [--session SESSION] [--done] [--end END]
"###
        }
        _ => "",
    }
}

pub fn help(cmd: &str) -> &'static str {
    match cmd {
        "" => {
            r###"usage: torsyn [-h] [--version] [--root ROOT]
              {setup,doctor,init,uninstall,hook,mcp,propose,remember,add-check,list,show,enable,disable,mode,test,recall,review,graph,log,crew,freeze,unfreeze,digest}
              ...

Immune system + memory for AI coding agents.

positional arguments:
  {setup,doctor,init,uninstall,hook,mcp,propose,remember,add-check,list,show,enable,disable,mode,test,recall,review,graph,log,crew,freeze,unfreeze,digest}
    setup               turn Torsyn on for every project in every coding tool
                        found on this computer
    doctor              check that Torsyn is installed and switched on, in
                        plain words
    init                set up Torsyn for one project only (setup does all
                        projects)
    uninstall           remove the Torsyn hooks and MCP server registration
    hook                run a hook (called by Claude Code)
    mcp                 run the MCP server the chat agent uses (started by
                        Claude Code)
    propose             fallback without MCP: save a rule written by the agent
                        (JSON file or stdin)
    remember            store a fact or lesson as memory (no check)
    add-check           add an enforced rule from a JSON file
    list                list live rules
    show                show one rule as JSON
    enable              enforce a rule
    disable             turn a rule off (kept for audit)
    mode                set a rule to block or warn
    test                re-run all stored cases (use in CI)
    recall              search memory
    review              lessons that ended, facts that may be out of date,
                        checks that never fired
    graph               open a visual map of your lessons in the browser
    log                 recent blocks and warnings
    crew                show the engineering crew's playbooks and personas
                        (or one, by name)
    freeze              block the agent's edits outside one folder
    unfreeze            lift the freeze
    digest              condense a session into an episode for the librarian

options:
  -h, --help            show this help message and exit
  --version             show program's version number and exit
  --root ROOT           project root (default: nearest dir with .torsyn)
"###
        }
        "setup" => {
            r###"usage: torsyn setup [-h] [--remove] [--only ONLY] [--manual]

options:
  -h, --help   show this help message and exit
  --remove     take out everything setup added
  --only ONLY  comma-separated: claude,codex,opencode,cursor,gemini
  --manual     print the steps to set up any other tool by hand
"###
        }
        "doctor" => {
            r###"usage: torsyn doctor [-h]

options:
  -h, --help  show this help message and exit
"###
        }
        "init" => {
            r###"usage: torsyn init [-h] [--shared]

options:
  -h, --help  show this help message and exit
  --shared    write portable hooks to .claude/settings.json
"###
        }
        "uninstall" => {
            r###"usage: torsyn uninstall [-h]

options:
  -h, --help  show this help message and exit
"###
        }
        "hook" => {
            r###"usage: torsyn hook [-h] {pre-tool-use,user-prompt-submit,session-start,post-tool-use}

positional arguments:
  {pre-tool-use,user-prompt-submit,session-start,post-tool-use}

options:
  -h, --help            show this help message and exit
"###
        }
        "mcp" => {
            r###"usage: torsyn mcp [-h]

options:
  -h, --help  show this help message and exit
"###
        }
        "propose" => {
            r###"usage: torsyn propose [-h] [--dry-run] [file]

positional arguments:
  file

options:
  -h, --help  show this help message and exit
  --dry-run   validate and show the checks; save nothing
"###
        }
        "remember" => {
            r###"usage: torsyn remember [-h] [--kind {fact,rule}] [--importance IMPORTANCE]
                       [--tag TAG] [--supersedes SUPERSEDES]
                       [--keyword KEYWORD] [--path PATH] [--command COMMAND]
                       text

positional arguments:
  text

options:
  -h, --help            show this help message and exit
  --kind {fact,rule}
  --importance IMPORTANCE
  --tag TAG
  --supersedes SUPERSEDES
                        rule id this replaces
  --keyword KEYWORD     retrieval hint (repeatable)
  --path PATH           file glob where this matters (repeatable)
  --command COMMAND     command word where this matters (repeatable)
"###
        }
        "add-check" => {
            r###"usage: torsyn add-check [-h] file

positional arguments:
  file

options:
  -h, --help  show this help message and exit
"###
        }
        "list" => {
            r###"usage: torsyn list [-h] [--all]

options:
  -h, --help  show this help message and exit
  --all       include superseded/inactive
"###
        }
        "show" => {
            r###"usage: torsyn show [-h] id

positional arguments:
  id

options:
  -h, --help  show this help message and exit
"###
        }
        "enable" => {
            r###"usage: torsyn enable [-h] id

positional arguments:
  id

options:
  -h, --help  show this help message and exit
"###
        }
        "disable" => {
            r###"usage: torsyn disable [-h] id

positional arguments:
  id

options:
  -h, --help  show this help message and exit
"###
        }
        "mode" => {
            r###"usage: torsyn mode [-h] id {block,warn}

positional arguments:
  id
  {block,warn}

options:
  -h, --help    show this help message and exit
"###
        }
        "test" => {
            r###"usage: torsyn test [-h]

options:
  -h, --help  show this help message and exit
"###
        }
        "recall" => {
            r###"usage: torsyn recall [-h] [-k K] query

positional arguments:
  query

options:
  -h, --help  show this help message and exit
  -k K
"###
        }
        "review" => {
            r###"usage: torsyn review [-h] [--prune]

options:
  -h, --help  show this help message and exit
  --prune     retire the lessons that ended (kept in the history)
"###
        }
        "graph" => {
            r###"usage: torsyn graph [-h] [--out OUT] [--no-open]

options:
  -h, --help  show this help message and exit
  --out OUT   where to write the page (default: next to the lessons)
  --no-open   write the page without opening it
"###
        }
        "log" => {
            r###"usage: torsyn log [-h] [-n N]

options:
  -h, --help  show this help message and exit
  -n N
"###
        }
        "crew" => {
            r###"usage: torsyn crew [-h] [name]

positional arguments:
  name        a playbook (think, plan, build, review, ...) or persona
              (skeptic, security, ...); none lists them all

options:
  -h, --help  show this help message and exit
"###
        }
        "freeze" => {
            r###"usage: torsyn freeze [-h] dir

positional arguments:
  dir         the folder the agent may still edit

options:
  -h, --help  show this help message and exit
"###
        }
        "unfreeze" => {
            r###"usage: torsyn unfreeze [-h]

options:
  -h, --help  show this help message and exit
"###
        }
        "digest" => {
            r###"usage: torsyn digest [-h] [--session SESSION] [--done] [--end END]

options:
  -h, --help         show this help message and exit
  --session SESSION
  --done
  --end END
"###
        }
        _ => "",
    }
}
