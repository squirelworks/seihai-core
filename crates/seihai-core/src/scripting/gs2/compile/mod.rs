//! The GS1 and GS2 compiler: script source to the GS2 bytecode described in
//! `documentation/gs2-opcodes.md` and `documentation/gs2-grammar.md`.
//!
//! Two front ends build one syntax tree (`ast`), and one code generator
//! (`codegen`) writes the bytecode:
//!
//! - GS2 source goes through `parser`.
//! - GS1 source is parsed with the GS1 engine's grammar and lowered by
//!   `gs1`: event tests become event functions, message codes become
//!   joins, GS1 commands become GS2 calls or statements.
//!
//! # Strict and legacy
//!
//! [`Mode::Strict`], the default, takes the language as written, plus the
//! few loose spellings the engine's own compiler takes with the same
//! meaning ([`Quirk::tolerated`]; strict mode still warns about them).
//! Live scripts from the 2.x and 3.x servers lean on forms the
//! original compilers let through: a missing `;`, `=` used as a comparison,
//! a GS1 command line in a GS2 script, a function defined twice, and more
//! (see [`Quirk`]). [`Mode::Legacy`] reads each of those the way the live
//! servers did and returns a [`Warning`] for it, so old levels still load.
//! A script with no quirks compiles to the same bytes in both modes.
//!
//! Only legacy mode guesses the language of a script that does not say
//! ([`Language::Detect`]).
//!
//! # Mixed GS1 and GS2
//!
//! Many 2.x/3.x-era level NPCs hold a GS1 event test and a GS2 event
//! function for the same event (`if (created) dontblock;` next to
//! `function onCreated() { … }`). Both are event code, and both run, the
//! GS1 part first: each front end folds the GS1 code into the script's own
//! handler, matched without regard to case or `public.`. An unmarked
//! script ([`Language::Detect`]) read as GS2 lifts its top-level GS1 event
//! tests for this ([`Quirk::Gs1EventTest`]); a script marked GS2 keeps
//! them as variable tests, as gs2-parser does. This is Seihai's reading;
//! no original client run has confirmed it yet.
//!
//! GS2-to-GS1 and server-side GS2 are out of scope. A construct the
//! compiler cannot lower is an error in both modes.

mod ast;
mod cache;
mod codegen;
mod gs1;
mod lexer;
mod mixed;
mod parser;
mod tables;

pub use tables::{
    gs1_command_lowering, gs1_commands_without_gs2, gs1_gap_priorities, gs2_event_function,
    Gs1GapPriority, Gs1Lowering,
};

use super::Script;
use crate::scripting::engine::{vocab, Era};
use std::fmt;

/// How strictly to read a script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// The language as written: every [`Quirk`] is an error.
    #[default]
    Strict,
    /// Accept the quirks live scripts rely on, with a warning for each.
    Legacy,
}

/// The language of a script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    /// GS1 of the given client version.
    Gs1(Era),
    Gs2,
    /// Not marked, as a server holding both GS1 and GS2 scripts would see
    /// it (legacy mode only). A script with no `function` that tests a GS1
    /// event (`if (playerenters)`) is GS1; any other is GS2, and falls back
    /// to GS1 when only the GS1 front end takes it. Read as GS2, a
    /// top-level GS1 event test still runs on its event, beside the
    /// script's own handler for it (see "Mixed GS1 and GS2" in the
    /// module docs). This is Seihai's reading: how the live servers chose
    /// is not recorded. The era is the one the GS1 front end reads.
    Detect(Era),
}

/// Which front end compiled a script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Front {
    Gs2,
    Gs1,
}

/// A form live scripts use that the language does not have. Legacy mode
/// accepts each one with a [`Warning`]; strict mode refuses it unless it is
/// [`tolerated`](Quirk::tolerated), and then warns as well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Quirk {
    /// A statement ends at a line break, `}` or the end of the file
    /// instead of `;`.
    MissingSemicolon,
    /// Statements joined by `,` (`a.x = 1, a.y = 2;`).
    CommaStatements,
    /// A lone `;`.
    EmptyStatement,
    /// A block still open at the end of the file.
    UnclosedBlock,
    /// A string still open at the end of the file.
    UnterminatedString,
    /// A `/*` comment still open at the end of the file.
    UnterminatedComment,
    /// `/* /* */ */`: comments nested, ending where the nesting closes.
    NestedComment,
    /// `=` used as a comparison in an `if` or `while` condition.
    AssignInCondition,
    /// `elseif` for `else if`.
    ElseIf,
    /// `<>`, `=<`, `=>` or `:=` for `!=`, `<=`, `>=` or `=`.
    OldOperator(&'static str),
    /// A function body that is one statement without braces.
    BracelessFunctionBody,
    /// A function with no body.
    MissingFunctionBody,
    /// `function f();` with the body after the `;`.
    DeclarationBeforeBody,
    /// A function or parameter name written as a string.
    StringName,
    /// A function written inside a block; it becomes a function of the
    /// script.
    NestedFunction,
    /// A function defined again; the later one wins.
    DuplicateFunction(String),
    /// A GS1 command line in a GS2 script (`setimgpart a.png,0,0,8,8;`),
    /// read as GS1.
    Gs1Command(String),
    /// A GS1 message code (`#a`, `#v(x)`) used as a GS2 value.
    Gs1MessageCode,
    /// A top-level GS1 event test (`if (created) …`) in an unmarked script
    /// read as GS2, taken as code for that event (see "Mixed GS1 and GS2"
    /// in the module docs). Holds
    /// the event. A script marked GS2 keeps it as a variable test.
    Gs1EventTest(String),
    /// GS1's `in <a, b>` for `in |a, b|`.
    Gs1Range,
    /// `global enum`.
    GlobalEnum,
    /// An `enum` member given a text value.
    EnumText,
    /// A value used as a statement that is not a call, an assignment or a
    /// step (`x;`, `a == b;`).
    BareExpression,
    /// `(@"a" @ n) = v`, read as `makevar(@"a" @ n) = v`.
    RuntimeNameAssign,
    /// `f(x)()`: the result of a call called by name.
    CallOfCallResult,
    /// An unquoted `/word` argument, read as the text `"/word"`.
    SlashWord(String),
    /// The script did not say which language it is in; it was read as this
    /// one.
    GuessedLanguage(Front),
    /// A GS1 script for this version that uses later GS1 (`with`, `in`
    /// with a variable or `<a, b>`, `{…}` lists, newer commands); it was
    /// compiled as GS1 2.1.
    LaterGs1(Era),
}

impl Quirk {
    /// Whether strict mode accepts the quirk too. These are the spellings
    /// both open reference GS2 compilers (run as black boxes on one-quirk
    /// probes; see Graal_analysis
    /// `npc-library/gs2-strict-probes-2026-11-13.md`) accept and compile to
    /// the same bytes as the clean spelling: the engine itself tolerates
    /// them. Strict mode still reports each one as a warning.
    pub fn tolerated(&self) -> bool {
        matches!(
            self,
            Quirk::EmptyStatement
                | Quirk::UnterminatedComment
                | Quirk::ElseIf
                | Quirk::OldOperator(_)
                | Quirk::BracelessFunctionBody
                | Quirk::MissingFunctionBody
                | Quirk::CallOfCallResult
        )
    }
}

impl fmt::Display for Quirk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Quirk::MissingSemicolon => write!(f, "missing `;`"),
            Quirk::CommaStatements => write!(f, "statements joined by `,` instead of `;`"),
            Quirk::EmptyStatement => write!(f, "stray `;`"),
            Quirk::UnclosedBlock => write!(f, "block not closed before the end of the file"),
            Quirk::UnterminatedString => write!(f, "string not closed before the end of the file"),
            Quirk::UnterminatedComment => {
                write!(f, "comment not closed before the end of the file")
            }
            Quirk::NestedComment => write!(f, "nested `/* */` comment"),
            Quirk::AssignInCondition => write!(f, "`=` used as a comparison; write `==`"),
            Quirk::ElseIf => write!(f, "`elseif`; write `else if`"),
            Quirk::OldOperator(op) => {
                let new = match *op {
                    "<>" => "!=",
                    "=<" => "<=",
                    "=>" => ">=",
                    _ => "=",
                };
                write!(f, "`{op}`; write `{new}`")
            }
            Quirk::BracelessFunctionBody => write!(f, "function body without braces"),
            Quirk::MissingFunctionBody => write!(f, "function without a body"),
            Quirk::DeclarationBeforeBody => write!(f, "`;` between a function and its body"),
            Quirk::StringName => write!(f, "function or parameter name written as a string"),
            Quirk::NestedFunction => write!(f, "function written inside a block"),
            Quirk::DuplicateFunction(name) => {
                write!(f, "function `{name}` defined again; the later one is used")
            }
            Quirk::Gs1Command(name) => write!(f, "GS1 command line `{name}` in a GS2 script"),
            Quirk::Gs1MessageCode => write!(f, "GS1 message code used as a GS2 value"),
            Quirk::Gs1EventTest(event) => write!(
                f,
                "GS1 event test `if ({event})` in a script read as GS2; run as `{}`",
                gs2_event_function(event)
            ),
            Quirk::Gs1Range => write!(f, "GS1 range `in <a, b>`; write `in |a, b|`"),
            Quirk::GlobalEnum => write!(f, "`global enum`"),
            Quirk::EnumText => write!(f, "`enum` member with a text value"),
            Quirk::BareExpression => write!(f, "value used as a statement"),
            Quirk::RuntimeNameAssign => {
                write!(f, "assignment to a joined name; write `makevar(…) = …`")
            }
            Quirk::CallOfCallResult => write!(f, "call of a call's result"),
            Quirk::SlashWord(word) => write!(f, "unquoted argument `{word}`"),
            Quirk::GuessedLanguage(Front::Gs1) => write!(f, "language not given; read as GS1"),
            Quirk::GuessedLanguage(Front::Gs2) => write!(f, "language not given; read as GS2"),
            Quirk::LaterGs1(era) => {
                write!(
                    f,
                    "GS1 newer than the script's version ({era:?}); read as GS1 2.1"
                )
            }
        }
    }
}

/// A quirk legacy mode accepted. `line` is 0 when it has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    pub line: u32,
    pub quirk: Quirk,
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            write!(f, "{}", self.quirk)
        } else {
            write!(f, "line {}: {}", self.line, self.quirk)
        }
    }
}

/// One problem found while compiling. `line` is 0 when it has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileError {
    pub line: u32,
    pub message: String,
}

/// Every problem from one compile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileErrors {
    pub errors: Vec<CompileError>,
}

impl fmt::Display for CompileErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, e) in self.errors.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            if e.line == 0 {
                write!(f, "{}", e.message)?;
            } else {
                write!(f, "line {}: {}", e.line, e.message)?;
            }
        }
        Ok(())
    }
}

impl std::error::Error for CompileErrors {}

impl From<CompileError> for CompileErrors {
    fn from(e: CompileError) -> Self {
        CompileErrors { errors: vec![e] }
    }
}

/// A compiled script.
#[derive(Debug, Clone)]
pub struct Compiled {
    pub script: Script,
    pub front: Front,
    /// The quirks accepted, in source order. In strict mode, only
    /// [tolerated](Quirk::tolerated) ones.
    pub warnings: Vec<Warning>,
}

/// How to compile, beyond the language.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    pub mode: Mode,
    /// The number the server gives this compile, for the names of
    /// `function () { … }` values: `function_<id>_<n>`, as official bodies
    /// write them. The official server takes it from a running count of
    /// its compiles, so only the server knows it. With none, Seihai uses
    /// the line the value ends on.
    pub lambda_id: Option<u32>,
    /// Leave out the per-function variable cache (opcodes 45 to 47). Only
    /// a 6.x loader folds the cache's `makeprop`, `setreg` pair into 242,
    /// which keeps a cached name a name; a 4.x or 5.x client runs
    /// `makeprop`, so a call through a cached name (a command used five
    /// times or in a loop) finds nothing there (Graal_analysis
    /// `client-internals/gs2-vm-quirks-by-version.md`). A server compiling
    /// for a client before 6.x sets this.
    pub no_var_cache: bool,
}

/// Compile a script.
pub fn compile(src: &str, language: Language, mode: Mode) -> Result<Compiled, CompileErrors> {
    compile_with(
        src,
        language,
        Options {
            mode,
            ..Options::default()
        },
    )
}

/// Compile a script with [`Options`].
pub fn compile_with(
    src: &str,
    language: Language,
    options: Options,
) -> Result<Compiled, CompileErrors> {
    let Options {
        mode,
        lambda_id,
        no_var_cache,
    } = options;
    let cache = !no_var_cache;
    match language {
        Language::Gs1(era) => gs1_script(src, era, mode, cache),
        Language::Gs2 => gs2_script(src, mode, false, lambda_id, cache),
        Language::Detect(era) => detect(src, era, mode, lambda_id, cache),
    }
}

/// Compile strict GS1.
pub fn compile_gs1(src: &str, era: Era) -> Result<Script, CompileErrors> {
    compile(src, Language::Gs1(era), Mode::Strict).map(|c| c.script)
}

/// Compile strict GS2.
pub fn compile_gs2(src: &str) -> Result<Script, CompileErrors> {
    compile(src, Language::Gs2, Mode::Strict).map(|c| c.script)
}

/// Compile GS2 in legacy mode.
pub fn compile_gs2_legacy(src: &str) -> Result<Compiled, CompileErrors> {
    compile(src, Language::Gs2, Mode::Legacy)
}

/// The GS1 grammar is the GS1 engine's, and a script it reports a problem
/// in is refused in both modes. The one GS1 quirk is a script that uses
/// GS1 newer than its version: legacy mode reads it as GS1 2.1.
fn gs1_script(src: &str, era: Era, mode: Mode, cache: bool) -> Result<Compiled, CompileErrors> {
    let compiled = |era| -> Result<Compiled, CompileErrors> {
        let program = gs1::program(src, era)?;
        Ok(Compiled {
            script: codegen::generate(&program, cache)?,
            front: Front::Gs1,
            warnings: Vec::new(),
        })
    };
    match compiled(era) {
        Err(e) if mode == Mode::Legacy && era < Era::V217 => {
            let mut c = compiled(Era::V217).map_err(|_| e)?;
            c.warnings.push(Warning {
                line: 0,
                quirk: Quirk::LaterGs1(era),
            });
            Ok(c)
        }
        r => r,
    }
}

/// `lift_events`: read top-level GS1 event tests as event code (only for
/// an unmarked script, see [`mixed`]). A script marked GS2 keeps them as
/// variable tests, as gs2-parser does (issue 32).
fn gs2_script(
    src: &str,
    mode: Mode,
    lift_events: bool,
    lambda_id: Option<u32>,
    cache: bool,
) -> Result<Compiled, CompileErrors> {
    let parser::Parsed {
        mut program,
        mut quirks,
    } = parser::parse(src, lambda_id)?;
    if lift_events {
        let (lifted, lift_warnings) = mixed::lift_event_tests(&mut program);
        mixed::merge_event_functions(&mut program, &lifted);
        quirks.extend(lift_warnings.into_iter().map(|w| (w.line, w.quirk)));
    }
    quirks.extend(
        codegen::replaced_functions(&program)
            .into_iter()
            .map(|name| (0, Quirk::DuplicateFunction(name))),
    );
    let warnings: Vec<Warning> = quirks
        .into_iter()
        .map(|(line, quirk)| Warning { line, quirk })
        .collect();
    if mode == Mode::Strict {
        if warnings.iter().any(|w| !w.quirk.tolerated()) {
            return Err(CompileErrors {
                errors: warnings
                    .into_iter()
                    .filter(|w| !w.quirk.tolerated())
                    .map(|w| CompileError {
                        line: w.line,
                        message: format!("{} (accepted only in legacy mode)", w.quirk),
                    })
                    .collect(),
            });
        }
        program.later_wins = false;
    }
    Ok(Compiled {
        script: codegen::generate(&program, cache)?,
        front: Front::Gs2,
        warnings,
    })
}

fn detect(
    src: &str,
    era: Era,
    mode: Mode,
    lambda_id: Option<u32>,
    cache: bool,
) -> Result<Compiled, CompileErrors> {
    if mode == Mode::Strict {
        return Err(CompileError {
            line: 0,
            message: "strict mode needs the script's language (GS1 or GS2)".into(),
        }
        .into());
    }
    let guessed = |mut c: Compiled| {
        c.warnings.insert(
            0,
            Warning {
                line: 0,
                quirk: Quirk::GuessedLanguage(c.front),
            },
        );
        c
    };
    // A script that looks like GS1 stays GS1, read as a later GS1 if it
    // needs to be: as GS2 its event tests would be variable tests.
    if looks_gs1(src) {
        if let Ok(c) = gs1_script(src, era, mode, cache) {
            return Ok(guessed(c));
        }
    }
    match gs2_script(src, Mode::Legacy, true, lambda_id, cache) {
        Ok(c) => Ok(guessed(c)),
        Err(gs2) => gs1_script(src, era, mode, cache)
            .map(guessed)
            .map_err(|gs1| {
                // Both fronts failed: report both, the likelier one first.
                let (first, second) = if looks_gs1(src) {
                    (tagged("GS1", gs1), tagged("GS2", gs2))
                } else {
                    (tagged("GS2", gs2), tagged("GS1", gs1))
                };
                CompileErrors {
                    errors: first.into_iter().chain(second).collect(),
                }
            }),
    }
}

/// The errors, each marked with the front that gave it.
fn tagged(front: &str, e: CompileErrors) -> Vec<CompileError> {
    e.errors
        .into_iter()
        .map(|mut e| {
            e.message = format!("as {front}: {}", e.message);
            e
        })
        .collect()
}

/// No `function` keyword, and an `if (` whose condition starts with a GS1
/// event name.
fn looks_gs1(src: &str) -> bool {
    let lower = src.to_ascii_lowercase();
    let has_function = lower
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|w| w == "function");
    if has_function {
        return false;
    }
    lower.match_indices("if").any(|(i, _)| {
        let rest = lower[i + 2..].trim_start();
        let Some(rest) = rest.strip_prefix('(') else {
            return false;
        };
        let word: String = rest
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        vocab::EVENTS.iter().any(|(e, _)| *e == word)
    })
}
