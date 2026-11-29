//! The walk over a parsed command that finds its path words (docs/permissions.md).
//!
//! Every command the shell could run is read: simple commands in pipelines and
//! `&&`/`||` lists, the bodies of `for`, `while`, `until`, `if`, `case`, brace groups
//! and subshells, a `for`'s word list, a function's body (read where it is defined,
//! as though it ran there), the file operands of `[[ … ]]`, and the commands inside
//! `$(…)`, backquotes, `<(…)`/`>(…)` and an unquoted here-doc's body. What stays
//! unread marks the list incomplete: a command or a substitution that does not
//! parse, and a substitution held inside a parameter or arithmetic expansion
//! (`${x:-$(…)}`, `$(( $(…) ))`), whose text the parser keeps unparsed.
//!
//! A `cd` moves where later words resolve. Inside a subshell or a substitution it
//! moves nothing after it, since those run in a child shell; inside code that may run
//! zero or several times (a branch, a loop, a function body) a `cd` leaves what
//! follows in an unknown directory, and a loop body is read once, in the directory
//! its first pass starts in.

use brush_parser::ast::{
    AndOr, Command, CommandPrefixOrSuffixItem, CompoundCommand, CompoundList, ExtendedTestExpr,
    IoFileRedirectKind as Kind, IoFileRedirectTarget, IoRedirect, Pipeline, RedirectList,
    SimpleCommand, SubshellCommand, UnaryPredicate, Word,
};
use brush_parser::word::{WordPiece, WordPieceWithSource};

use super::*;

impl Walk {
    /// Parse `command` as a whole program and walk it; a parse failure leaves the
    /// list incomplete.
    pub(super) fn program(&mut self, command: &str) {
        let mut parser = brush_parser::Parser::new(command.as_bytes(), &parser_options());
        match parser.parse_program() {
            Ok(program) => {
                for list in &program.complete_commands {
                    self.compound_list(list);
                }
            }
            Err(_) => self.found.complete = false,
        }
    }

    fn compound_list(&mut self, list: &CompoundList) {
        for item in &list.0 {
            self.pipeline(&item.0.first);
            for next in &item.0.additional {
                let (AndOr::And(pipeline) | AndOr::Or(pipeline)) = next;
                self.pipeline(pipeline);
            }
        }
    }

    fn pipeline(&mut self, pipeline: &Pipeline) {
        for command in &pipeline.seq {
            self.command(command);
        }
    }

    fn command(&mut self, command: &Command) {
        match command {
            Command::Simple(simple) => self.simple(simple),
            // A compound command's redirections are opened before its body runs, in the
            // directory it starts in.
            Command::Compound(compound, redirects) => {
                self.redirect_list(redirects.as_ref());
                self.compound(compound);
            }
            Command::Function(function) => {
                let brush_parser::ast::FunctionBody(body, redirects) = &function.body;
                self.repeatable(|walk| {
                    walk.redirect_list(redirects.as_ref());
                    walk.compound(body);
                });
            }
            Command::ExtendedTest(test, redirects) => {
                self.redirect_list(redirects.as_ref());
                self.test(&test.expr);
            }
        }
    }

    fn compound(&mut self, compound: &CompoundCommand) {
        match compound {
            CompoundCommand::BraceGroup(group) => self.compound_list(&group.list),
            CompoundCommand::Subshell(subshell) => self.subshell(subshell),
            CompoundCommand::ForClause(clause) => {
                for word in clause.values.iter().flatten() {
                    self.argument(word);
                }
                self.repeatable(|walk| walk.compound_list(&clause.body.list));
            }
            CompoundCommand::ArithmeticForClause(clause) => {
                for expr in [&clause.initializer, &clause.condition, &clause.updater]
                    .into_iter()
                    .flatten()
                {
                    self.arithmetic(&expr.value);
                }
                self.repeatable(|walk| walk.compound_list(&clause.body.list));
            }
            CompoundCommand::WhileClause(clause) | CompoundCommand::UntilClause(clause) => {
                self.repeatable(|walk| {
                    walk.compound_list(&clause.0);
                    walk.compound_list(&clause.1.list);
                });
            }
            CompoundCommand::IfClause(clause) => self.repeatable(|walk| {
                walk.compound_list(&clause.condition);
                walk.compound_list(&clause.then);
                for branch in clause.elses.iter().flatten() {
                    if let Some(condition) = &branch.condition {
                        walk.compound_list(condition);
                    }
                    walk.compound_list(&branch.body);
                }
            }),
            CompoundCommand::CaseClause(clause) => {
                self.substitutions(&clause.value);
                self.repeatable(|walk| {
                    for item in &clause.cases {
                        for pattern in &item.patterns {
                            walk.substitutions(pattern);
                        }
                        if let Some(list) = &item.cmd {
                            walk.compound_list(list);
                        }
                    }
                });
            }
            CompoundCommand::Arithmetic(arithmetic) => self.arithmetic(&arithmetic.expr.value),
            CompoundCommand::Coprocess(coprocess) => {
                self.in_child_shell(|walk| walk.command(&coprocess.body));
            }
        }
    }

    fn subshell(&mut self, subshell: &SubshellCommand) {
        self.in_child_shell(|walk| walk.compound_list(&subshell.list));
    }

    /// Walk code that runs in a child shell: a `cd` inside it moves nothing after it.
    fn in_child_shell(&mut self, walk: impl FnOnce(&mut Self)) {
        let dir = self.dir.clone();
        walk(self);
        self.dir = dir;
    }

    /// Walk code that may run zero or several times: a `cd` inside it leaves the
    /// directory after it unknown.
    fn repeatable(&mut self, walk: impl FnOnce(&mut Self)) {
        let dir = self.dir.clone();
        walk(self);
        if self.dir != dir {
            self.dir = None;
        }
    }

    fn simple(&mut self, simple: &SimpleCommand) {
        let items = simple
            .prefix
            .iter()
            .flat_map(|prefix| &prefix.0)
            .chain(simple.suffix.iter().flat_map(|suffix| &suffix.0));
        if let Some(name) = &simple.word_or_name {
            self.substitutions(name);
        }
        if simple
            .word_or_name
            .as_ref()
            .and_then(literal_word)
            .as_deref()
            == Some("cd")
        {
            self.cd(items);
            return;
        }
        for item in items {
            match item {
                CommandPrefixOrSuffixItem::IoRedirect(redirect) => self.redirect(redirect),
                CommandPrefixOrSuffixItem::Word(word) => self.argument(word),
                CommandPrefixOrSuffixItem::AssignmentWord(assignment, _) => {
                    self.assignment(assignment);
                }
                CommandPrefixOrSuffixItem::ProcessSubstitution(_, subshell) => {
                    self.subshell(subshell);
                }
            }
        }
    }

    /// An argument: the commands it substitutes, then the word itself when it reads
    /// as a path.
    fn argument(&mut self, word: &Word) {
        self.substitutions(word);
        let word = spelled(word);
        if looks_like_path(word.text()) {
            self.push(word, false);
        }
    }

    /// An assignment's value is not listed as a path, but the commands it
    /// substitutes run.
    fn assignment(&mut self, assignment: &brush_parser::ast::Assignment) {
        use brush_parser::ast::AssignmentValue;
        match &assignment.value {
            AssignmentValue::Scalar(word) => self.substitutions(word),
            AssignmentValue::Array(items) => {
                for (key, value) in items {
                    if let Some(key) = key {
                        self.substitutions(key);
                    }
                    self.substitutions(value);
                }
            }
        }
    }

    /// Where later words resolve: a literal target moves the directory, and anything
    /// else (`cd`, `cd -`, `cd $X`) leaves it unknown.
    fn cd<'a>(&mut self, items: impl Iterator<Item = &'a CommandPrefixOrSuffixItem>) {
        let mut arguments = Vec::new();
        for item in items {
            match item {
                CommandPrefixOrSuffixItem::Word(word) => {
                    self.substitutions(word);
                    arguments.push(spelled(word));
                }
                CommandPrefixOrSuffixItem::IoRedirect(redirect) => self.redirect(redirect),
                CommandPrefixOrSuffixItem::AssignmentWord(assignment, _) => {
                    self.assignment(assignment);
                }
                CommandPrefixOrSuffixItem::ProcessSubstitution(_, subshell) => {
                    self.subshell(subshell);
                }
            }
        }
        let target = match arguments.as_slice() {
            [Spelled::Literal(target)] if target != "-" => Some(target.clone()),
            _ => None,
        };
        if let [argument] = arguments.as_slice() {
            self.push(argument.clone(), false);
        }
        self.dir = target
            .zip(self.dir.as_deref())
            .map(|(target, dir)| lexical_normalize(&absolutize(&target, dir)));
    }

    fn redirect_list(&mut self, redirects: Option<&RedirectList>) {
        for redirect in redirects.iter().flat_map(|list| &list.0) {
            self.redirect(redirect);
        }
    }

    fn redirect(&mut self, redirect: &IoRedirect) {
        let (word, written) = match redirect {
            IoRedirect::File(_, kind, IoFileRedirectTarget::Filename(word)) => match kind {
                Kind::Read => (word, false),
                Kind::Write | Kind::Append | Kind::Clobber | Kind::ReadAndWrite => (word, true),
                Kind::DuplicateInput | Kind::DuplicateOutput => return,
            },
            // `>& file` writes both streams to `file`, as `&>` does; `>&2` and `>&-`
            // name descriptors.
            IoRedirect::File(_, Kind::DuplicateOutput, IoFileRedirectTarget::Duplicate(word))
                if !names_descriptor(&word.value) =>
            {
                (word, true)
            }
            IoRedirect::File(_, _, IoFileRedirectTarget::ProcessSubstitution(_, subshell)) => {
                self.subshell(subshell);
                return;
            }
            IoRedirect::File(..) => return,
            IoRedirect::OutputAndError(word, _) => (word, true),
            // A here-doc or here-string is data, and its body is not paths; an
            // unquoted here-doc and a here-string still run their substitutions.
            IoRedirect::HereDocument(_, doc) => {
                if doc.requires_expansion {
                    self.substitutions_in(&doc.doc.value, true);
                }
                return;
            }
            IoRedirect::HereString(_, word) => {
                self.substitutions(word);
                return;
            }
        };
        self.substitutions(word);
        self.push(spelled(word), written);
    }

    /// The file operands of `[[ … ]]` are paths: the operand of a file test (`-f`,
    /// `-d`, …) and both of `-nt`, `-ot` and `-ef`. A string or a pattern compared
    /// with `==` is not a path, but the commands it substitutes run.
    fn test(&mut self, expr: &ExtendedTestExpr) {
        use brush_parser::ast::BinaryPredicate as B;
        match expr {
            ExtendedTestExpr::And(left, right) | ExtendedTestExpr::Or(left, right) => {
                self.test(left);
                self.test(right);
            }
            ExtendedTestExpr::Not(inner) | ExtendedTestExpr::Parenthesized(inner) => {
                self.test(inner);
            }
            ExtendedTestExpr::UnaryTest(predicate, word) => {
                if names_file(predicate) {
                    self.argument(word);
                } else {
                    self.substitutions(word);
                }
            }
            ExtendedTestExpr::BinaryTest(predicate, left, right) => {
                let files = matches!(
                    predicate,
                    B::FilesReferToSameDeviceAndInodeNumbers
                        | B::LeftFileIsNewerOrExistsWhenRightDoesNot
                        | B::LeftFileIsOlderOrDoesNotExistWhenRightDoes
                );
                for word in [left, right] {
                    if files {
                        self.argument(word);
                    } else {
                        self.substitutions(word);
                    }
                }
            }
        }
    }

    /// An arithmetic expression holds no paths; one holding a substitution is
    /// kept as unparsed text, so the list is incomplete.
    fn arithmetic(&mut self, text: &str) {
        if text.contains("$(") || text.contains('`') {
            self.found.complete = false;
        }
    }

    /// Walk the commands `word` substitutes: `$(…)` and backquotes, at any depth of
    /// double quoting.
    fn substitutions(&mut self, word: &Word) {
        self.substitutions_in(&word.value, false);
    }

    /// [`Walk::substitutions`] over raw text; `heredoc` parses it as a here-doc
    /// body, where quotes are literal characters.
    fn substitutions_in(&mut self, text: &str, heredoc: bool) {
        if !text.contains(['$', '`']) {
            return;
        }
        let parsed = if heredoc {
            brush_parser::word::parse_heredoc(text, &parser_options())
        } else {
            brush_parser::word::parse(text, &parser_options())
        };
        match parsed {
            Ok(pieces) => self.pieces(text, &pieces),
            Err(_) => self.found.complete = false,
        }
    }

    fn pieces(&mut self, source: &str, pieces: &[WordPieceWithSource]) {
        for piece in pieces {
            match &piece.piece {
                WordPiece::DoubleQuotedSequence(inner)
                | WordPiece::GettextDoubleQuotedSequence(inner) => self.pieces(source, inner),
                WordPiece::CommandSubstitution(command)
                | WordPiece::BackquotedCommandSubstitution(command) => {
                    self.in_child_shell(|walk| walk.program(command));
                }
                // The parser keeps an expansion's operands (`${x:-$(…)}`) as text,
                // unparsed.
                WordPiece::ParameterExpansion(_) => {
                    let text = source.get(piece.start_index..piece.end_index);
                    if text.is_none_or(|text| text.contains("$(") || text.contains('`')) {
                        self.found.complete = false;
                    }
                }
                WordPiece::ArithmeticExpression(expr) => self.arithmetic(&expr.value),
                WordPiece::Text(_)
                | WordPiece::SingleQuotedText(_)
                | WordPiece::AnsiCQuotedText(_)
                | WordPiece::TildeExpansion(_)
                | WordPiece::EscapeSequence(_) => {}
            }
        }
    }
}

/// Whether a `[[ … ]]` unary test's operand is a file. Listed by exception, so a
/// predicate added to the parser reads as a file test.
fn names_file(predicate: &UnaryPredicate) -> bool {
    !matches!(
        predicate,
        UnaryPredicate::FdIsOpenTerminal
            | UnaryPredicate::ShellOptionEnabled
            | UnaryPredicate::ShellVariableIsSetAndAssigned
            | UnaryPredicate::ShellVariableIsSetAndNameRef
            | UnaryPredicate::StringHasZeroLength
            | UnaryPredicate::StringHasNonZeroLength
    )
}

/// Whether a `>&` operand is a descriptor (`2`, `-`, `3-`, `$fd`) rather than a file.
fn names_descriptor(word: &str) -> bool {
    let digits = word.strip_suffix('-').unwrap_or(word);
    digits.chars().all(|c| c.is_ascii_digit()) || word.starts_with('$')
}
